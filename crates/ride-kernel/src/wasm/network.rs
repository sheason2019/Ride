//! The network chain a guest's `emit` opens: the `context` handle's keyed
//! bytes, the listeners a chain visits, and the context keys a request travels
//! under — the one contract the WIT interfaces cannot spell out because they
//! carry bytes, not shapes.
//!
//! A chain is per-emit: two concurrent chains share nothing, and the cursor
//! each one keeps is what gives a listener its post phase.

use std::collections::HashMap;
use std::sync::Arc;

use super::{BusModule, KernelError};

/// How long a retiring instance's running calls get to finish before its
/// store is aborted anyway.
pub const DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// How long a retiring instance's `teardown` hook gets before the abort. The
/// budget is the drain's own: what it waits for is not actor-level calls
/// (those the drain already counted) but the guest's own in-flight work — a
/// turn an agent is still answering — which only the guest can see and only
/// `teardown` can wait for, so the hook carries the full allowance.
pub const TEARDOWN_TIMEOUT: std::time::Duration = DRAIN_TIMEOUT;

/// The context keys a socket request travels under, the one contract the WIT
/// interfaces cannot spell out because they carry bytes, not shapes:
///
/// * inbound — the host reads a request off a socket, opens the chain its
///   `channel` names and writes `peer` (the sender's `<machine>@<connect>`)
///   and `request` (the text) into that chain;
/// * outbound — the guest opens a chain on [`EGRESS_CHANNEL`] and writes
///   `channel`, `request`, and `to` (one receiver, absent for every live link).
///
/// `ride-std`'s `network` module writes the same names from the guest side.
pub const CHAIN_PEER: &str = "peer";
pub const CHAIN_REQUEST: &str = "request";
pub const CHAIN_CHANNEL: &str = "channel";
pub const CHAIN_TO: &str = "to";
/// The mark an emitter writes when its request is an event for a stream some
/// instance owns, rather than a request seeking an answer. The one traffic a
/// draining instance still takes, and the one `network_steps` asks for with
/// `callback`.
pub const CHAIN_CALLBACK: &str = "callback";
/// The mark an emitter writes when its request may still
/// belong to a conversation an instance now draining opened.
///
/// It is a third kind of traffic, and neither of the other two covers it: a
/// callback is a fan-out that nobody answers, while these five channels —
/// `agent::history`, `agent::config`, `agent::image-resolve`,
/// `agent::image-place`, and `core::tool-execute` — are request-and-answer,
/// and the answer has to come back. Across a swap the replacement has not
/// opened the conversation yet, so the only instance that can answer is the
/// one on its way out. So this mark asks for the draining instances *and*
/// keeps the `next` chain: a request, answered wherever it lands, by the one
/// instance that still holds what it asks about.
///
/// Marking every request this way would undo the drain's isolation — a new
/// business call would keep reviving a retired instance — which is why it is
/// written only by the caller that knows its request continues a conversation
/// rather than starting one.
pub const CHAIN_CONTINUE: &str = "continue";

/// The mark an emitter writes when its channel is an optional hook: with no
/// listener the emit is a no-op rather than a "no listener" error.
pub const CHAIN_OPTIONAL: &str = "optional";
/// The chain value that carries raw bytes alongside the JSON request — the
/// in-memory replacement for a temp file on the host.
pub const CHAIN_BYTES: &str = "bytes";

/// Unforgeable host-stamped caller identity on every bus chain.
/// Guests cannot write these keys via `Context::set_value`.
pub const CHAIN_CALLER_BUNDLE: &str = "caller_bundle";
pub const CHAIN_CALLER_MODULE: &str = "caller_module";

/// Optional point-to-point target `(bundle, module)` stamped for directed routing.
pub const CHAIN_TARGET_BUNDLE: &str = "target_bundle";
pub const CHAIN_TARGET_MODULE: &str = "target_module";

pub(crate) fn is_reserved_chain_key(key: &str) -> bool {
    matches!(key, CHAIN_CALLER_BUNDLE | CHAIN_CALLER_MODULE)
}

/// The channel only the host's own socket transport listens on, so a guest
/// emit reaches a wire and nothing else.
pub const EGRESS_CHANNEL: &str = "egress";

/// The channel the host announces a dead link on: `peer` names who went away.
pub const LINK_GONE_CHANNEL: &str = "link-gone";

/// The channel the host's transport refuses a write on when the link dialer
/// last heard a refusal: the request is that refusal, as `sync-frame` JSON, so
/// the guest's session fails a request as the daemon answered it.
pub const LINK_ERROR_CHANNEL: &str = "link-error";

/// The channel the client's own dialer announces a fresh link on. Nothing
/// rides the request — the arrival itself is the news — and what waits on a
/// link re-subscribes the moment it lands, instead of at the end of a
/// backoff.
pub const LINK_UP_CHANNEL: &str = "link-up";

/// The built-in events a hub announces about the machines linked to it. A
/// built-in event is the kernel's own, named `ride-kernel::<area>::<verb>`
/// the way ride-std names its slices, and a bundle hears one by declaring it
/// in `listens` like any other channel. `machine::join` fires when a link
/// that declared a machine is admitted, the machine's identity as the request;
/// `machine::leave` when its last generation goes. `peer` names the machine
/// in both, as the uid its link is registered under. A link that declared
/// nothing — the CLI's one-shot bundle RPC — is a client, not a machine, and
/// announces neither.
pub const MACHINE_JOIN_CHANNEL: &str = "ride-kernel::machine::join";
pub const MACHINE_LEAVE_CHANNEL: &str = "ride-kernel::machine::leave";

/// The host-side meaning of a `context` handle: one chain's keyed bytes.
///
/// The bytes live in the hub this module keeps, not in a store's
/// `ResourceTable`, because every listener sits in its own store. A `borrow`
/// carries only the handle's representation, so this type is a marker whose
/// `rep` is the chain id.
pub struct NetworkContext;

/// The answer a listener gets when it calls `next` after its chain returned.
pub(crate) const CHAIN_FINISHED: &str = "the chain this context belongs to has already finished";

pub(super) struct NetworkChain {
    channel: String,
    pub(super) kv: HashMap<String, Vec<u8>>,
    /// The listeners this chain visits, in visit order.
    steps: Vec<Arc<dyn BusModule>>,
    /// How far down `steps` the chain has already travelled.
    cursor: usize,
    /// Set once `emit` returns: the chain is over, so a listener still holding
    /// a borrow of it must be told so rather than silently walk nothing.
    retired: bool,
}

/// One step of a chain: the module to call and the channel it is called on.
type ChainStep = (Arc<dyn BusModule>, String);

/// Every live chain, keyed by the representation carried in its `context`
/// handle. Chains are per-emit: two concurrent chains share nothing.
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
                    channel: String::new(),
                    kv: HashMap::new(),
                    steps: Vec::new(),
                    cursor: 0,
                    retired: false,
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

    /// Arm `chain` for one pass over `steps`.
    pub(super) fn begin(
        &self,
        chain: u64,
        channel: &str,
        steps: Vec<Arc<dyn BusModule>>,
    ) -> Result<(), KernelError> {
        let mut chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
        let live = chains.get_mut(&chain).ok_or_else(|| {
            KernelError::Unavailable("network context is no longer live".to_string())
        })?;
        live.channel = channel.to_string();
        live.steps = steps;
        live.cursor = 0;
        live.retired = false;
        Ok(())
    }

    /// The module at `index`, or `None` when the chain has run out of them.
    /// The cursor moves past `index` first, so a `next` made from inside that
    /// listener resumes where this one left off.
    pub(super) fn step(&self, chain: u64, index: usize) -> Result<Option<ChainStep>, KernelError> {
        let mut chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
        let live = chains.get_mut(&chain).ok_or_else(|| {
            KernelError::Unavailable("network context is no longer live".to_string())
        })?;
        if live.retired {
            return Err(KernelError::Unavailable(CHAIN_FINISHED.to_string()));
        }
        let Some(module) = live.steps.get(index).cloned() else {
            return Ok(None);
        };
        live.cursor = index + 1;
        Ok(Some((module, live.channel.clone())))
    }

    /// End the chain but keep its bytes: the guest that emitted still owns the
    /// handle and reads the result out of it afterwards.
    pub(super) fn retire(&self, chain: u64) {
        if let Some(live) = self
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&chain)
        {
            live.steps.clear();
            live.cursor = 0;
            live.retired = true;
        }
    }

    /// Where the chain stands now: what a `next` from a listener resumes at.
    pub(super) fn cursor(&self, chain: u64) -> Result<usize, KernelError> {
        let chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
        let live = chains.get(&chain).ok_or_else(|| {
            KernelError::Unavailable("network context is no longer live".to_string())
        })?;
        if live.retired {
            return Err(KernelError::Unavailable(CHAIN_FINISHED.to_string()));
        }
        Ok(live.cursor)
    }
}

/// One `handle(channel, ctx)` call handed to a listener module. The module
/// borrows the chain's `context` out of its own store, so this carries the
/// chain id rather than a handle.
#[derive(Clone)]
pub struct ListenerInvocation {
    pub channel: String,
    pub chain_id: u64,
}
