//! In-memory message bus dispatch (`request`, `gather`, `publish`) with
//! direct host syscall handling and per-key FIFO async observer lanes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::join_all;
use tokio::sync::{Notify, mpsc};

use crate::bundle::{
    channel_origin, channel_pattern_matches, is_wildcard_channel, parse_interface_target,
    same_publisher,
};

use super::host::wasm_executor;
use super::{
    Bus, BusModule, ContributionData, Delivery, DeliveryMeta, EGRESS_CHANNEL, KernelError,
    ModuleKey, RequestOptions,
};

#[derive(Clone, PartialEq, Eq, Hash)]
enum OrderingScope {
    Key(String),
    Channel(String),
}

type ObserverLaneKey = (ModuleKey, OrderingScope);

struct ObserverJob {
    bus: Bus,
    key: ModuleKey,
    module: Arc<dyn BusModule>,
    delivery: Delivery,
    ordering_key: Option<String>,
}

#[derive(Default)]
pub(crate) struct ObserverHub {
    lanes: Arc<Mutex<HashMap<ObserverLaneKey, mpsc::UnboundedSender<ObserverJob>>>>,
    in_flight: Arc<AtomicUsize>,
    drained: Arc<Notify>,
}

impl ObserverHub {
    fn enqueue(&self, job: ObserverJob) {
        let scope = match job.ordering_key.clone() {
            Some(key) => OrderingScope::Key(key),
            None => OrderingScope::Channel(job.delivery.meta.channel.clone()),
        };
        let lane_key = (job.key.clone(), scope);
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
                    if let Err(err) = job.module.deliver(&job.bus, job.delivery).await {
                        eprintln!("warning: observer `{}` failed: {err}", job.key);
                    }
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

fn owns_origin(module: &dyn BusModule, origin: &str) -> bool {
    let m = module.manifest();
    m.id == origin
        || m.id.starts_with("host/")
        || (m.provides_interface(origin) && same_publisher(&m.id, origin))
}

fn matching_subs(module: &dyn BusModule, channel: &str) -> Vec<String> {
    let mut subs: Vec<String> = module
        .subscriptions()
        .into_iter()
        .filter(|pat| channel_pattern_matches(pat, channel))
        .collect();
    // Exact before wildcards; more specific (longer) wildcard before shorter.
    subs.sort_by(|a, b| {
        is_wildcard_channel(a)
            .cmp(&is_wildcard_channel(b))
            .then_with(|| b.len().cmp(&a.len()))
            .then_with(|| a.cmp(b))
    });
    subs
}

fn pick_request_handler<'a>(
    modules: impl Iterator<Item = &'a Arc<dyn BusModule>>,
    channel: &str,
    target: Option<&ModuleKey>,
) -> Option<(Arc<dyn BusModule>, String)> {
    let origin = channel_origin(channel);
    let mut candidates = Vec::new();
    for module in modules {
        let key = ModuleKey::new(module.manifest().id);
        if target.is_some_and(|t| t != &key) {
            continue;
        }
        let Some(sub) = matching_subs(module.as_ref(), channel).into_iter().next() else {
            continue;
        };
        let is_wild = is_wildcard_channel(&sub);
        let is_owner = origin.is_some_and(|orig| owns_origin(module.as_ref(), orig));
        candidates.push((
            is_wild,
            !is_owner,
            std::cmp::Reverse(sub.len()),
            key,
            Arc::clone(module),
            sub,
        ));
    }
    candidates.sort_by(|a, b| (a.0, a.1, a.2, &a.3).cmp(&(b.0, b.1, b.2, &b.3)));
    candidates
        .into_iter()
        .next()
        .map(|(_, _, _, _, module, sub)| (module, sub))
}

impl Bus {
    pub(crate) async fn request_from(
        &self,
        caller: ModuleKey,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        mut opts: RequestOptions,
    ) -> Result<Vec<u8>, String> {
        match channel {
            EGRESS_CHANNEL => {
                crate::transport::handle_egress(self, &caller, &payload).await?;
                return Ok(Vec::new());
            }
            crate::module_channel::MODULE_STREAM_CHANNEL => {
                self.handle_module_stream_emit(&caller, &payload);
                return Ok(Vec::new());
            }
            crate::shared_config::KERNEL_CONFIG_CHANNEL => {
                let store = self.shared_config.as_ref().ok_or_else(|| {
                    "shared config is only available on center daemon".to_string()
                })?;
                return store.handle_bus_request(self, &caller, &payload).await;
            }
            crate::shared_state::KERNEL_STATE_CHANNEL => {
                let store = self
                    .shared_state
                    .as_ref()
                    .ok_or_else(|| "shared state is not mounted on this runtime".to_string())?;
                return store.handle_bus_request(self, &caller, &payload).await;
            }
            _ => {}
        }

        if let Some(ref target) = opts.target
            && let Some(iface) = parse_interface_target(target.as_str())
        {
            opts.target = Some(
                self.resolve_interface_provider(iface)
                    .map_err(|err| err.reason())?,
            );
        }

        let found = {
            let table = self.table.read().expect("orchestrator lock");
            pick_request_handler(
                table.modules.iter().map(|e| &e.module),
                channel,
                opts.target.as_ref(),
            )
        }
        .or_else(|| {
            if !opts.allow_draining {
                return None;
            }
            let draining = self
                .draining
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            pick_request_handler(draining.iter(), channel, opts.target.as_ref())
        });

        let Some((module, subscription)) = found else {
            return match opts.target {
                Some(target) => Err(format!(
                    "target module `{target}` does not listen on `{channel}`"
                )),
                None => Err(format!("no listener subscribes to channel `{channel}`")),
            };
        };

        let delivery = Delivery {
            meta: DeliveryMeta {
                channel: channel.to_string(),
                caller,
                peer,
            },
            subscription,
            payload,
        };
        let call = module.deliver(self, delivery);
        match opts.timeout_ms.map(Duration::from_millis) {
            Some(dur) => match tokio::time::timeout(dur, call).await {
                Ok(res) => res,
                Err(_) => Err(format!(
                    "request to `{channel}` timed out after {}ms",
                    dur.as_millis()
                )),
            },
            None => call.await,
        }
    }

    pub(crate) async fn gather_from(
        &self,
        caller: ModuleKey,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        timeout_ms: Option<u64>,
    ) -> Result<Vec<ContributionData>, String> {
        let mut subscribers: Vec<(ModuleKey, Arc<dyn BusModule>, String)> = {
            let table = self.table.read().expect("orchestrator lock");
            table
                .modules
                .iter()
                .filter_map(|entry| {
                    matching_subs(entry.module.as_ref(), channel)
                        .into_iter()
                        .next()
                        .map(|sub| (entry.key.clone(), Arc::clone(&entry.module), sub))
                })
                .collect()
        };
        subscribers.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
        if subscribers.is_empty() {
            return Ok(Vec::new());
        }

        let timeout = timeout_ms.map(Duration::from_millis);
        let items = join_all(subscribers.into_iter().map(|(key, module, subscription)| {
            let bus = self.clone();
            let delivery = Delivery {
                meta: DeliveryMeta {
                    channel: channel.to_string(),
                    caller: caller.clone(),
                    peer: peer.clone(),
                },
                subscription,
                payload: payload.clone(),
            };
            async move {
                let outcome = match timeout {
                    Some(dur) => {
                        match tokio::time::timeout(dur, module.deliver(&bus, delivery)).await {
                            Ok(res) => res,
                            Err(_) => Err(format!(
                                "gather subscriber `{key}` timed out after {}ms",
                                dur.as_millis()
                            )),
                        }
                    }
                    None => module.deliver(&bus, delivery).await,
                };
                ContributionData {
                    source: key,
                    outcome,
                }
            }
        }))
        .await;
        Ok(items)
    }

    pub(crate) async fn publish_from(
        &self,
        caller: ModuleKey,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        ordering_key: Option<String>,
    ) -> Result<(), String> {
        self.on_link_event(channel, peer.as_deref(), &payload);

        let mut targets: Vec<(ModuleKey, Arc<dyn BusModule>, String)> = {
            let table = self.table.read().expect("orchestrator lock");
            table
                .modules
                .iter()
                .flat_map(|entry| {
                    matching_subs(entry.module.as_ref(), channel)
                        .into_iter()
                        .map(move |sub| (entry.key.clone(), Arc::clone(&entry.module), sub))
                })
                .collect()
        };
        {
            let draining = self
                .draining
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for module in draining.iter() {
                let key = ModuleKey::new(module.manifest().id);
                for sub in matching_subs(module.as_ref(), channel) {
                    targets.push((key.clone(), Arc::clone(module), sub));
                }
            }
        }

        for (key, module, subscription) in targets {
            self.observers.enqueue(ObserverJob {
                bus: self.clone(),
                key,
                module,
                delivery: Delivery {
                    meta: DeliveryMeta {
                        channel: channel.to_string(),
                        caller: caller.clone(),
                        peer: peer.clone(),
                    },
                    subscription,
                    payload: payload.clone(),
                },
                ordering_key: ordering_key.clone(),
            });
        }
        Ok(())
    }

    /// Awaits completion of all in-flight asynchronous `publish` deliveries.
    pub async fn flush_observers(&self) {
        self.observers.flush().await;
    }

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
    ) -> Result<Vec<u8>, String> {
        self.request_from(
            ModuleKey::host("host"),
            Some(peer.to_string()),
            channel,
            value.into_bytes(),
            RequestOptions::default(),
        )
        .await
    }

    pub async fn deliver_to_module(
        &self,
        id: &str,
        channel: &str,
        peer: &str,
        value: String,
    ) -> Result<Vec<u8>, String> {
        self.request_from(
            ModuleKey::host("host"),
            Some(peer.to_string()),
            channel,
            value.into_bytes(),
            RequestOptions {
                target: Some(ModuleKey::new(id)),
                ..RequestOptions::default()
            },
        )
        .await
    }

    pub async fn deliver_scoped(
        &self,
        caller_id: &str,
        target_id: &str,
        channel: &str,
        peer: &str,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, String> {
        self.request_from(
            ModuleKey::new(caller_id),
            Some(peer.to_string()),
            channel,
            payload,
            RequestOptions {
                target: Some(ModuleKey::new(target_id)),
                ..RequestOptions::default()
            },
        )
        .await
    }

    pub async fn gather<Req, Resp>(
        &self,
        channel: &str,
        req: &Req,
        timeout_ms: Option<u64>,
    ) -> Result<Vec<(ModuleKey, Result<Resp, String>)>, KernelError>
    where
        Req: serde::Serialize,
        Resp: serde::de::DeserializeOwned,
    {
        let payload = serde_json::to_vec(req).map_err(|e| KernelError::internal(e.to_string()))?;
        let items = self
            .gather_from(ModuleKey::host("host"), None, channel, payload, timeout_ms)
            .await
            .map_err(KernelError::internal)?;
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
        let payload = serde_json::to_vec(req).map_err(|e| KernelError::internal(e.to_string()))?;
        let raw = self
            .request_from(
                ModuleKey::host("host"),
                Some("peer".to_string()),
                channel,
                payload,
                RequestOptions::default(),
            )
            .await
            .map_err(KernelError::internal)?;
        serde_json::from_slice(&raw).map_err(|e| KernelError::internal(e.to_string()))
    }
}
