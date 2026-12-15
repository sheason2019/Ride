//! The network chain a guest's `emit` opens: the `context` handle's keyed
//! bytes, per-emit frame stacks, and the context keys a request travels under.

use std::collections::HashMap;
use std::sync::Arc;

use super::{BusModule, KernelError};

pub const DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
pub const TEARDOWN_TIMEOUT: std::time::Duration = DRAIN_TIMEOUT;

pub const CHAIN_PEER: &str = "peer";
pub const CHAIN_REQUEST: &str = "request";
pub const CHAIN_CHANNEL: &str = "channel";
pub const CHAIN_TO: &str = "to";
pub const CHAIN_CALLBACK: &str = "callback";
pub const CHAIN_CONTINUE: &str = "continue";
pub const CHAIN_OPTIONAL: &str = "optional";
pub const CHAIN_BYTES: &str = "bytes";
pub const CHAIN_CALLER_BUNDLE: &str = "caller_bundle";
pub const CHAIN_CALLER_MODULE: &str = "caller_module";
pub const CHAIN_TARGET_BUNDLE: &str = "target_bundle";
pub const CHAIN_TARGET_MODULE: &str = "target_module";

pub(crate) fn is_reserved_chain_key(key: &str) -> bool {
    matches!(key, CHAIN_CALLER_BUNDLE | CHAIN_CALLER_MODULE)
}

pub const EGRESS_CHANNEL: &str = "egress";
pub const LINK_GONE_CHANNEL: &str = "link-gone";
pub const LINK_ERROR_CHANNEL: &str = "link-error";
pub const LINK_UP_CHANNEL: &str = "link-up";
pub const MACHINE_JOIN_CHANNEL: &str = "ride-kernel::machine::join";
pub const MACHINE_LEAVE_CHANNEL: &str = "ride-kernel::machine::leave";

/// Marker resource type kept for unit test readability; live handles use
/// `HostContextEntry` inside `HostState::table`.
pub struct NetworkContext;

pub(crate) const CHAIN_FINISHED: &str = "the chain this context belongs to has already finished";

struct ChainFrame {
    channel: String,
    steps: Vec<Arc<dyn BusModule>>,
    retired: bool,
}

pub(super) struct NetworkChain {
    pub(super) kv: HashMap<String, Vec<u8>>,
    frames: HashMap<u64, ChainFrame>,
    next_frame_id: u64,
}

type ChainStep = (Arc<dyn BusModule>, String);

#[derive(Default)]
pub(crate) struct NetworkHub {
    pub(super) chains: std::sync::Mutex<HashMap<u64, NetworkChain>>,
    next_id: std::sync::atomic::AtomicU64,
}

impl NetworkHub {
    pub(super) fn open(&self) -> u64 {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1;
        self.chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                id,
                NetworkChain {
                    kv: HashMap::new(),
                    frames: HashMap::new(),
                    next_frame_id: 1,
                },
            );
        id
    }

    pub(super) fn close(&self, chain: u64) {
        self.chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&chain);
    }

    pub(super) fn get(&self, chain: u64, key: &str) -> Option<Vec<u8>> {
        self.chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&chain)
            .and_then(|chain| chain.kv.get(key).cloned())
    }

    pub(super) fn set(&self, chain: u64, key: String, value: Vec<u8>) {
        if let Some(chain) = self
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&chain)
        {
            chain.kv.insert(key, value);
        }
    }

    /// Arm a fresh emit frame on `chain` over `steps`. Multiple nested `emit`
    /// calls on the same `chain` each own an independent frame id.
    pub(super) fn begin(
        &self,
        chain: u64,
        channel: &str,
        steps: Vec<Arc<dyn BusModule>>,
    ) -> Result<u64, KernelError> {
        let mut chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
        let live = chains.get_mut(&chain).ok_or_else(|| {
            KernelError::Unavailable("network context is no longer live".to_string())
        })?;
        let frame_id = live.next_frame_id;
        live.next_frame_id += 1;
        live.frames.insert(
            frame_id,
            ChainFrame {
                channel: channel.to_string(),
                steps,
                retired: false,
            },
        );
        Ok(frame_id)
    }

    pub(super) fn step(
        &self,
        chain: u64,
        frame_id: u64,
        index: usize,
    ) -> Result<Option<ChainStep>, KernelError> {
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
            .map(|module| (module, frame.channel.clone())))
    }

    pub(super) fn retire_frame(&self, chain: u64, frame_id: u64) {
        if let Some(live) = self
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&chain)
            && let Some(frame) = live.frames.get_mut(&frame_id)
        {
            frame.steps.clear();
            frame.retired = true;
        }
    }

    pub(super) fn retire(&self, chain: u64) {
        if let Some(live) = self
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&chain)
        {
            for frame in live.frames.values_mut() {
                frame.steps.clear();
                frame.retired = true;
            }
        }
    }
}

/// One delivery packet handed to a listener module's stream.
#[derive(Clone)]
pub struct ListenerInvocation {
    pub channel: String,
    pub chain_id: u64,
    pub frame_id: u64,
    pub step_index: usize,
}
