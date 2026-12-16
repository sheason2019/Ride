//! Bus execution engine for the three orthogonal primitives (`call`, `gather`,
//! `publish`), including FIFO per-key observer lanes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::{BoxFuture, join_all};
use tokio::sync::{Notify, mpsc};

use super::host::wasm_executor;
use super::network::{
    ATTR_BYTES, ContributionData, FrameMeta, FrameStep, GatherContributor, MAX_CHAIN_DEPTH,
    ModuleStep,
};
use super::topology::ModuleKey;
use super::{Bus, BusModule, KernelError, ListenerInvocation};

/// Host options for `Bus::call*` matching `ride:kernel/bus@0.3.0.call-options`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallOptions {
    pub allow_draining: bool,
    pub optional: bool,
    pub target: Option<ModuleKey>,
    pub timeout_ms: Option<u64>,
}

/// Host options for `Bus::gather*` matching `ride:kernel/bus@0.3.0.gather-options`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GatherOptions {
    pub timeout_ms: Option<u64>,
}

/// Snapshot of a `call` chain outcome for host callers.
#[derive(Debug, Clone, Default)]
pub struct ChainOutcome {
    pub response: Option<Vec<u8>>,
    pub attrs: HashMap<String, Vec<u8>>,
}

type ObserverLaneKey = (ModuleKey, String, Option<String>);

struct ObserverJob {
    bus: Bus,
    key: ModuleKey,
    module: Arc<dyn BusModule>,
    channel: String,
    subscription: String,
    caller: ModuleKey,
    peer: Option<String>,
    ordering_key: Option<String>,
    payload: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct ObserverHub {
    lanes: Arc<Mutex<HashMap<ObserverLaneKey, mpsc::UnboundedSender<ObserverJob>>>>,
    in_flight: Arc<AtomicUsize>,
    drained: Arc<Notify>,
}

impl ObserverHub {
    fn enqueue(&self, job: ObserverJob) {
        let lane_key = (
            job.key.clone(),
            job.channel.clone(),
            job.ordering_key.clone(),
        );
        self.in_flight.fetch_add(1, Ordering::AcqRel);

        let mut guard = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
        let job = if let Some(tx) = guard.get(&lane_key) {
            match tx.send(job) {
                Ok(()) => return,
                Err(mpsc::error::SendError(returned)) => returned,
            }
        } else {
            job
        };

        let (tx, mut rx) = mpsc::unbounded_channel();
        let _ = tx.send(job);
        guard.insert(lane_key.clone(), tx);
        drop(guard);

        let lanes = Arc::clone(&self.lanes);
        let in_flight = Arc::clone(&self.in_flight);
        let drained = Arc::clone(&self.drained);
        wasm_executor().spawn(async move {
            loop {
                let next_job = match rx.try_recv() {
                    Ok(job) => Some(job),
                    Err(mpsc::error::TryRecvError::Empty) => {
                        let mut guard = lanes.lock().unwrap_or_else(|e| e.into_inner());
                        match rx.try_recv() {
                            Ok(job) => Some(job),
                            Err(_) => {
                                guard.remove(&lane_key);
                                break;
                            }
                        }
                    }
                    Err(mpsc::error::TryRecvError::Disconnected) => break,
                };
                if let Some(job) = next_job {
                    deliver_publish_hop(job).await;
                    if in_flight.fetch_sub(1, Ordering::AcqRel) == 1 {
                        drained.notify_waiters();
                    }
                }
            }
        });
    }

    pub(crate) async fn flush(&self) {
        loop {
            let wait = self.drained.notified();
            if self.in_flight.load(Ordering::Acquire) == 0 {
                return;
            }
            wait.await;
        }
    }
}

async fn deliver_publish_hop(job: ObserverJob) {
    let chain_id = job.bus.network.open();
    job.bus.network.set_request(chain_id, job.payload);
    let meta = FrameMeta {
        channel: job.channel.clone(),
        caller: job.caller,
        peer: job.peer,
        ordering_key: job.ordering_key,
        trace_id: chain_id,
    };
    let frame_res = job.bus.network.begin(
        chain_id,
        meta,
        vec![FrameStep::Module(ModuleStep {
            module: Arc::clone(&job.module),
            subscription: job.subscription.clone(),
        })],
    );
    let outcome = match frame_res {
        Ok(frame_id) => {
            let invocation = ListenerInvocation {
                channel: job.channel.clone(),
                subscription: job.subscription,
                chain_id,
                frame_id,
                step_index: 0,
                allow_next: false,
                allow_draining: true,
            };
            job.module.deliver(&job.bus, invocation).await
        }
        Err(err) => Err(err.reason()),
    };
    if let Err(err) = outcome {
        eprintln!(
            "warning: observer `{}` on `{}` failed: {err}",
            job.key, job.channel
        );
    }
    job.bus.network.retire(chain_id);
    job.bus.network.close(chain_id);
}

impl Bus {
    /// Drives one step of an open `call` or `gather` frame.
    pub fn run_network_frame(
        &self,
        chain_id: u64,
        frame_id: u64,
        step: usize,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let Some((frame_step, channel, allow_draining)) = self
                .network
                .step_with_draining(chain_id, frame_id, step)
                .map_err(|err| err.reason())?
            else {
                return Ok(());
            };
            match frame_step {
                FrameStep::Module(step_item) => {
                    let invocation = ListenerInvocation {
                        channel,
                        subscription: step_item.subscription,
                        chain_id,
                        frame_id,
                        step_index: step,
                        allow_next: true,
                        allow_draining,
                    };
                    step_item.module.deliver(self, invocation).await
                }
                FrameStep::GatherFanout(contributors) => {
                    self.execute_gather_fanout(chain_id, frame_id, &channel, contributors)
                        .await
                }
            }
        })
    }

    async fn execute_gather_fanout(
        &self,
        chain_id: u64,
        frame_id: u64,
        channel: &str,
        contributors: Vec<GatherContributor>,
    ) -> Result<(), String> {
        let Some(frame_meta) = self.network.frame_meta(chain_id, frame_id) else {
            return Err("gather frame is no longer live".into());
        };
        let request = self.network.request(chain_id);
        let depth_blocked = self
            .network
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&chain_id)
            .is_some_and(|c| c.active_depth >= MAX_CHAIN_DEPTH);
        if depth_blocked {
            return Err(format!(
                "bus call depth limit ({MAX_CHAIN_DEPTH}) exceeded on gather `{channel}`"
            ));
        }

        let futures = contributors.into_iter().map(|contrib| {
            let bus = self.clone();
            let req = request.clone();
            let meta = FrameMeta {
                channel: channel.to_string(),
                caller: frame_meta.caller.clone(),
                peer: frame_meta.peer.clone(),
                ordering_key: None,
                trace_id: chain_id,
            };
            async move {
                let hop_chain = bus.network.open();
                bus.network.set_request(hop_chain, req);
                let hop_frame = match bus.network.begin(
                    hop_chain,
                    meta,
                    vec![FrameStep::Module(ModuleStep {
                        module: Arc::clone(&contrib.module),
                        subscription: contrib.subscription.clone(),
                    })],
                ) {
                    Ok(id) => id,
                    Err(err) => {
                        bus.network.close(hop_chain);
                        return ContributionData {
                            source: contrib.key,
                            outcome: Err(err.reason()),
                        };
                    }
                };
                let inv = ListenerInvocation {
                    channel: channel.to_string(),
                    subscription: contrib.subscription,
                    chain_id: hop_chain,
                    frame_id: hop_frame,
                    step_index: 0,
                    allow_next: false,
                    allow_draining: false,
                };
                let res = match contrib.timeout {
                    Some(dur) => {
                        match tokio::time::timeout(dur, contrib.module.deliver(&bus, inv)).await {
                            Ok(inner) => inner,
                            Err(_) => Err(format!(
                                "contributor `{}` timed out after {}ms on `{channel}`",
                                contrib.key,
                                dur.as_millis()
                            )),
                        }
                    }
                    None => contrib.module.deliver(&bus, inv).await,
                };
                let outcome = res.map(|()| bus.network.response(hop_chain).unwrap_or_default());
                bus.network.retire(hop_chain);
                bus.network.close(hop_chain);
                ContributionData {
                    source: contrib.key,
                    outcome,
                }
            }
        });

        let items = join_all(futures).await;
        self.network.set_contributions(chain_id, items);
        Ok(())
    }

    pub(crate) async fn call_on_chain(
        &self,
        chain_id: u64,
        caller: ModuleKey,
        peer: Option<String>,
        channel: &str,
        mut opts: CallOptions,
    ) -> Result<(), String> {
        if let Some(ref target) = opts.target
            && let Some(iface) = crate::bundle::parse_interface_target(target.as_str())
        {
            opts.target = Some(
                self.resolve_interface_provider(iface)
                    .map_err(|err| err.reason())?,
            );
        }
        let steps = self.call_steps(channel, &caller, opts.allow_draining, opts.target.as_ref())?;
        if steps.is_empty() {
            if opts.optional {
                return Ok(());
            }
            return match opts.target {
                Some(target) => Err(format!(
                    "target module `{target}` does not listen on `{channel}`"
                )),
                None => Err(format!("no listener subscribes to channel `{channel}`")),
            };
        }
        let frame_steps = steps.into_iter().map(FrameStep::Module).collect();
        let meta = FrameMeta {
            channel: channel.to_string(),
            caller,
            peer,
            ordering_key: None,
            trace_id: chain_id,
        };
        let frame_id = self
            .network
            .begin_with_draining(chain_id, meta, frame_steps, opts.allow_draining)
            .map_err(|err| err.reason())?;
        let run = self.run_network_frame(chain_id, frame_id, 0);
        let outcome = match opts.timeout_ms.map(Duration::from_millis) {
            Some(dur) => match tokio::time::timeout(dur, run).await {
                Ok(res) => res,
                Err(_) => Err(format!(
                    "call to `{channel}` timed out after {}ms",
                    dur.as_millis()
                )),
            },
            None => run.await,
        };
        self.network.retire_frame(chain_id, frame_id);
        outcome
    }

    pub(crate) async fn gather_on_chain(
        &self,
        chain_id: u64,
        caller: ModuleKey,
        peer: Option<String>,
        channel: &str,
        opts: GatherOptions,
    ) -> Result<Vec<ContributionData>, String> {
        self.network.set_contributions(chain_id, Vec::new());
        let steps = self.gather_steps(channel, &caller)?;
        if steps.wrappers.is_empty() && steps.contributors.is_empty() {
            return Ok(Vec::new());
        }
        let timeout = opts.timeout_ms.map(Duration::from_millis);
        let mut frame_steps: Vec<FrameStep> =
            steps.wrappers.into_iter().map(FrameStep::Module).collect();
        let fanout: Vec<GatherContributor> = steps
            .contributors
            .into_iter()
            .map(|c| GatherContributor {
                key: c.key,
                module: c.module,
                subscription: c.subscription,
                timeout,
            })
            .collect();
        frame_steps.push(FrameStep::GatherFanout(fanout));

        let meta = FrameMeta {
            channel: channel.to_string(),
            caller,
            peer,
            ordering_key: None,
            trace_id: chain_id,
        };
        let frame_id = self
            .network
            .begin(chain_id, meta, frame_steps)
            .map_err(|err| err.reason())?;
        let out = self.run_network_frame(chain_id, frame_id, 0).await;
        self.network.retire_frame(chain_id, frame_id);
        out?;
        Ok(self.network.contributions(chain_id))
    }

    pub(crate) async fn publish_from(
        &self,
        caller: ModuleKey,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        ordering_key: Option<String>,
    ) -> Result<(), String> {
        let steps = self.publish_steps(channel, &caller)?;
        for step in steps {
            self.observers.enqueue(ObserverJob {
                bus: self.clone(),
                key: step.key,
                module: step.module,
                channel: channel.to_string(),
                subscription: step.subscription,
                caller: caller.clone(),
                peer: peer.clone(),
                ordering_key: ordering_key.clone(),
                payload: payload.clone(),
            });
        }
        Ok(())
    }

    /// Awaits completion of all in-flight asynchronous `observer` deliveries.
    pub async fn flush_observers(&self) {
        self.observers.flush().await;
    }

    /// Publishes an event from the host (`host/host`).
    pub async fn publish(
        &self,
        channel: &str,
        peer: Option<&str>,
        payload: Vec<u8>,
        ordering_key: Option<&str>,
    ) -> Result<(), String> {
        self.publish_from(
            ModuleKey::host("host"),
            peer.map(str::to_string),
            channel,
            payload,
            ordering_key.map(str::to_string),
        )
        .await
    }

    /// Dispatches an incoming WebSocket frame to its target channel.
    pub async fn dispatch_ingress(
        &self,
        channel: &str,
        peer: &str,
        value: String,
    ) -> Result<(), String> {
        self.deliver(channel, peer, value).await.map(drop)
    }

    pub async fn deliver(
        &self,
        channel: &str,
        peer: &str,
        value: String,
    ) -> Result<ChainOutcome, String> {
        self.deliver_inner(
            channel,
            Some(peer),
            value.into_bytes(),
            None,
            None,
            CallOptions::default(),
        )
        .await
    }

    pub async fn deliver_to_module(
        &self,
        id: &str,
        channel: &str,
        peer: &str,
        value: String,
    ) -> Result<ChainOutcome, String> {
        self.deliver_inner(
            channel,
            Some(peer),
            value.into_bytes(),
            None,
            None,
            CallOptions {
                target: Some(ModuleKey::new(id)),
                ..CallOptions::default()
            },
        )
        .await
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "scoped bus delivery pairs caller and target addresses with channel payload"
    )]
    pub async fn deliver_scoped(
        &self,
        caller_id: &str,
        target_id: &str,
        channel: &str,
        peer: &str,
        value: String,
        bytes: Option<Vec<u8>>,
    ) -> Result<ChainOutcome, String> {
        self.deliver_inner(
            channel,
            Some(peer),
            value.into_bytes(),
            bytes,
            Some(ModuleKey::new(caller_id)),
            CallOptions {
                target: Some(ModuleKey::new(target_id)),
                ..CallOptions::default()
            },
        )
        .await
    }

    pub async fn gather<Req, Resp>(
        &self,
        channel: &str,
        req: &Req,
        opts: GatherOptions,
    ) -> Result<Vec<(ModuleKey, Result<Resp, String>)>, KernelError>
    where
        Req: serde::Serialize,
        Resp: serde::de::DeserializeOwned,
    {
        let payload = serde_json::to_vec(req).map_err(|e| KernelError::internal(e.to_string()))?;
        let chain = self.network.open();
        self.network.set_request(chain, payload);
        let items = self
            .gather_on_chain(chain, ModuleKey::host("host"), None, channel, opts)
            .await
            .map_err(KernelError::internal);
        self.network.retire(chain);
        self.network.close(chain);
        let items = items?;
        Ok(items
            .into_iter()
            .map(|c| {
                let decoded = c.outcome.and_then(|bytes| {
                    serde_json::from_slice::<Resp>(&bytes).map_err(|e| e.to_string())
                });
                (c.source, decoded)
            })
            .collect())
    }

    pub async fn slice_call<Req, Resp>(&self, channel: &str, req: &Req) -> Result<Resp, KernelError>
    where
        Req: serde::Serialize,
        Resp: serde::de::DeserializeOwned,
    {
        self.slice_call_with_bytes(channel, req, None)
            .await
            .map(|(response, _)| response)
    }

    pub async fn slice_call_with_bytes<Req, Resp>(
        &self,
        channel: &str,
        req: &Req,
        bytes: Option<Vec<u8>>,
    ) -> Result<(Resp, Option<Vec<u8>>), KernelError>
    where
        Req: serde::Serialize,
        Resp: serde::de::DeserializeOwned,
    {
        let payload = serde_json::to_vec(req).map_err(|e| KernelError::internal(e.to_string()))?;
        let mut outcome = self
            .deliver_inner(
                channel,
                Some("peer"),
                payload,
                bytes,
                None,
                CallOptions::default(),
            )
            .await
            .map_err(KernelError::internal)?;
        let raw = outcome.response.ok_or_else(|| {
            KernelError::internal(format!("channel `{channel}` wrote no response"))
        })?;
        let response =
            serde_json::from_slice(&raw).map_err(|e| KernelError::internal(e.to_string()))?;
        Ok((response, outcome.attrs.remove(ATTR_BYTES)))
    }

    async fn deliver_inner(
        &self,
        channel: &str,
        peer: Option<&str>,
        payload: Vec<u8>,
        bytes: Option<Vec<u8>>,
        caller: Option<ModuleKey>,
        opts: CallOptions,
    ) -> Result<ChainOutcome, String> {
        let chain = self.network.open();
        self.network.set_request(chain, payload);
        if let Some(bytes) = bytes {
            self.network.set_attr(chain, ATTR_BYTES.to_string(), bytes);
        }
        let caller = caller.unwrap_or_else(|| ModuleKey::host("host"));
        let res = self
            .call_on_chain(chain, caller, peer.map(str::to_string), channel, opts)
            .await;
        self.network.retire(chain);
        let (response, _, attrs) = self.network.take_result(chain);
        self.network.close(chain);
        res.map(|()| ChainOutcome { response, attrs })
    }
}
