//! The chain a `call`, `gather`, or `publish` opens: payload bytes,
//! contributions, business attributes, per-invocation frame stacks, and
//! recursion depth enforcement.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use super::{BusModule, KernelError, ModuleKey};

pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(60);
pub const TEARDOWN_TIMEOUT: Duration = DRAIN_TIMEOUT;
pub const MAX_CHAIN_DEPTH: usize = 32;

/// Well-known business attribute keys carried in `context.{get,set}-attr`.
pub const ATTR_BYTES: &str = "bytes";
pub const ATTR_CHANNEL: &str = "channel";
pub const ATTR_TO: &str = "to";
pub const ATTR_INCLUDE_BYTES: &str = "include_bytes";

pub const EGRESS_CHANNEL: &str = "host/kernel#egress";
pub const LINK_GONE_CHANNEL: &str = "host/kernel#link/gone";
pub const LINK_ERROR_CHANNEL: &str = "host/kernel#link/error";
pub const LINK_UP_CHANNEL: &str = "host/kernel#link/up";
pub const MACHINE_JOIN_CHANNEL: &str = "host/kernel#machine/join";
pub const MACHINE_LEAVE_CHANNEL: &str = "host/kernel#machine/leave";
pub const SERVICE_CHANGED_CHANNEL: &str = "host/kernel#service/changed";

pub(crate) const CHAIN_FINISHED: &str = "the chain this context belongs to has already finished";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContributionData {
    pub source: ModuleKey,
    pub outcome: Result<Vec<u8>, String>,
}

#[derive(Clone)]
pub(crate) struct ModuleStep {
    pub(crate) module: Arc<dyn BusModule>,
    pub(crate) subscription: String,
}

#[derive(Clone)]
pub(crate) struct GatherContributor {
    pub(crate) key: ModuleKey,
    pub(crate) module: Arc<dyn BusModule>,
    pub(crate) subscription: String,
    pub(crate) timeout: Option<Duration>,
}

#[derive(Clone)]
pub(crate) enum FrameStep {
    Module(ModuleStep),
    GatherFanout(Vec<GatherContributor>),
}

#[derive(Clone)]
pub(crate) struct FrameMeta {
    pub(crate) channel: String,
    pub(crate) caller: ModuleKey,
    pub(crate) peer: Option<String>,
    pub(crate) ordering_key: Option<String>,
    pub(crate) trace_id: u64,
}

pub(crate) struct ChainFrame {
    pub(crate) meta: FrameMeta,
    pub(crate) steps: Vec<FrameStep>,
    pub(crate) allow_draining: bool,
    pub(crate) retired: bool,
}

pub(super) struct NetworkChain {
    pub(super) request: Vec<u8>,
    pub(super) response: Option<Vec<u8>>,
    pub(super) contributions: Vec<ContributionData>,
    pub(super) attrs: HashMap<String, Vec<u8>>,
    pub(super) frames: HashMap<u64, ChainFrame>,
    pub(super) next_frame_id: u64,
    pub(super) active_depth: usize,
}

impl Default for NetworkChain {
    fn default() -> Self {
        Self {
            request: Vec::new(),
            response: None,
            contributions: Vec::new(),
            attrs: HashMap::new(),
            frames: HashMap::new(),
            next_frame_id: 1,
            active_depth: 0,
        }
    }
}

#[derive(Default)]
pub(crate) struct NetworkHub {
    pub(super) chains: std::sync::Mutex<HashMap<u64, NetworkChain>>,
    next_id: std::sync::atomic::AtomicU64,
}

impl NetworkHub {
    pub(crate) fn open(&self) -> u64 {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1;
        self.chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, NetworkChain::default());
        id
    }

    pub(crate) fn close(&self, chain: u64) {
        self.chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&chain);
    }

    pub(crate) fn request(&self, chain: u64) -> Vec<u8> {
        self.chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&chain)
            .map(|c| c.request.clone())
            .unwrap_or_default()
    }

    pub(crate) fn set_request(&self, chain: u64, data: Vec<u8>) {
        if let Some(live) = self
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&chain)
        {
            live.request = data;
        }
    }

    pub(crate) fn response(&self, chain: u64) -> Option<Vec<u8>> {
        self.chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&chain)
            .and_then(|c| c.response.clone())
    }

    pub(crate) fn set_response(&self, chain: u64, data: Vec<u8>) {
        if let Some(live) = self
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&chain)
        {
            live.response = Some(data);
        }
    }

    pub(crate) fn contributions(&self, chain: u64) -> Vec<ContributionData> {
        self.chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&chain)
            .map(|c| c.contributions.clone())
            .unwrap_or_default()
    }

    pub(crate) fn set_contributions(&self, chain: u64, items: Vec<ContributionData>) {
        if let Some(live) = self
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&chain)
        {
            live.contributions = items;
        }
    }

    pub(crate) fn get_attr(&self, chain: u64, key: &str) -> Option<Vec<u8>> {
        self.chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&chain)
            .and_then(|c| c.attrs.get(key).cloned())
    }

    pub(crate) fn set_attr(&self, chain: u64, key: String, value: Vec<u8>) {
        if let Some(live) = self
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&chain)
        {
            live.attrs.insert(key, value);
        }
    }

    pub(crate) fn frame_meta(&self, chain: u64, frame_id: u64) -> Option<FrameMeta> {
        self.chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&chain)
            .and_then(|c| c.frames.get(&frame_id))
            .map(|f| f.meta.clone())
    }

    /// Arm a fresh emit frame on `chain` over `steps`, enforcing `MAX_CHAIN_DEPTH`.
    pub(crate) fn begin(
        &self,
        chain: u64,
        meta: FrameMeta,
        steps: Vec<FrameStep>,
    ) -> Result<u64, KernelError> {
        self.begin_with_draining(chain, meta, steps, false)
    }

    pub(crate) fn begin_with_draining(
        &self,
        chain: u64,
        meta: FrameMeta,
        steps: Vec<FrameStep>,
        allow_draining: bool,
    ) -> Result<u64, KernelError> {
        let mut chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
        let live = chains.get_mut(&chain).ok_or_else(|| {
            KernelError::Unavailable("network context is no longer live".to_string())
        })?;
        if live.active_depth >= MAX_CHAIN_DEPTH {
            return Err(KernelError::Refused(format!(
                "bus call depth limit ({MAX_CHAIN_DEPTH}) exceeded on channel `{}`",
                meta.channel
            )));
        }
        live.active_depth += 1;
        let frame_id = live.next_frame_id;
        live.next_frame_id += 1;
        live.frames.insert(
            frame_id,
            ChainFrame {
                meta,
                steps,
                allow_draining,
                retired: false,
            },
        );
        Ok(frame_id)
    }

    pub(crate) fn step_with_draining(
        &self,
        chain: u64,
        frame_id: u64,
        index: usize,
    ) -> Result<Option<(FrameStep, String, bool)>, KernelError> {
        let chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
        let live = chains.get(&chain).ok_or_else(|| {
            KernelError::Unavailable("network context is no longer live".to_string())
        })?;
        let frame = live
            .frames
            .get(&frame_id)
            .ok_or_else(|| KernelError::Unavailable(CHAIN_FINISHED.to_string()))?;
        if frame.retired {
            return Err(KernelError::Unavailable(CHAIN_FINISHED.to_string()));
        }
        Ok(frame
            .steps
            .get(index)
            .cloned()
            .map(|step| (step, frame.meta.channel.clone(), frame.allow_draining)))
    }

    pub(crate) fn retire_frame(&self, chain: u64, frame_id: u64) {
        if let Some(live) = self
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&chain)
            && let Some(frame) = live.frames.get_mut(&frame_id)
            && !frame.retired
        {
            frame.steps.clear();
            frame.retired = true;
            live.active_depth = live.active_depth.saturating_sub(1);
        }
    }

    pub(crate) fn retire(&self, chain: u64) {
        if let Some(live) = self
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&chain)
        {
            for frame in live.frames.values_mut() {
                if !frame.retired {
                    frame.steps.clear();
                    frame.retired = true;
                    live.active_depth = live.active_depth.saturating_sub(1);
                }
            }
        }
    }

    pub(crate) fn take_result(&self, chain: u64) -> ChainResult {
        let mut chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(live) = chains.get_mut(&chain) {
            (
                live.response.take(),
                std::mem::take(&mut live.contributions),
                std::mem::take(&mut live.attrs),
            )
        } else {
            (None, Vec::new(), HashMap::new())
        }
    }
}

pub(crate) type ChainResult = (
    Option<Vec<u8>>,
    Vec<ContributionData>,
    HashMap<String, Vec<u8>>,
);

/// One delivery packet handed to a listener module's stream.
#[derive(Clone)]
pub struct ListenerInvocation {
    pub channel: String,
    pub subscription: String,
    pub chain_id: u64,
    pub frame_id: u64,
    pub step_index: usize,
    pub allow_next: bool,
    pub allow_draining: bool,
}
