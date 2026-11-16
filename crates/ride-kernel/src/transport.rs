//! The host's end of every socket, as a network listener.
//!
//! A guest emits a frame into `egress` and this module writes it to the peer
//! its `to` names, so what used to be a `target` argument on `emit` is a chain
//! value now and no guest touches a connection. Every `Orchestrator` mounts it,
//! because the host owns the sockets in either subject; it writes through the
//! hub that orchestrator holds, which is the one an upgraded socket registered
//! on.

use crate::wasm::{
    Bus, BusError, BusModule, CHAIN_CHANNEL, CHAIN_FRAME, CHAIN_TO, EGRESS_CHANNEL,
    LINK_ERROR_CHANNEL, ListenerInvocation, ModuleManifest, ModulePhase, ModuleTarget,
};
use futures::future::BoxFuture;

/// The listener on `egress`: writes a guest's frames to the wire.
pub struct SocketTransport {
    /// The subject this transport serves. An orchestrator only mounts modules
    /// of its own target, so the manifest has to say which one this is.
    target: ModuleTarget,
}

impl SocketTransport {
    pub fn for_target(target: ModuleTarget) -> Self {
        Self { target }
    }
}

impl BusModule for SocketTransport {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("socket-transport")
            .with_target(self.target)
            .with_phase(ModulePhase::Core)
            .with_listen(EGRESS_CHANNEL)
    }

    fn invoke_listener(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let written = match egress_frame(bus, invocation.chain_id) {
            Some((channel, to, frame)) => match bus.connections() {
                Some(hub) => hub.deliver(to.as_deref(), &channel, frame),
                None => Err(BusError::new("unavailable", "no socket hub on this host")),
            },
            None => Err(BusError::internal("an egress chain carries no frame")),
        };
        let refusal = match &written {
            Err(err) if err.status.is_some() => bus.connections().and_then(|hub| {
                let err = hub.last_error()?;
                let failure = serde_json::json!({
                    "type": "error",
                    "failure": {
                        "code": err.code,
                        "message": err.message,
                        "status": err.status,
                    },
                });
                Some((hub.connect_id().to_string(), failure.to_string()))
            }),
            _ => None,
        };
        let bus = bus.clone();
        Box::pin(async move {
            if let Some((peer, frame)) = refusal {
                let _ = bus.deliver(LINK_ERROR_CHANNEL, &peer, frame).await;
            }
            written.map_err(|err| err.message)
        })
    }
}

/// The channel, receiver, and text an egress chain carries, as text.
fn egress_frame(bus: &Bus, chain: u64) -> Option<(String, Option<String>, String)> {
    let text = |key: &str| {
        bus.chain_value(chain, key)
            .and_then(|value| String::from_utf8(value).ok())
    };
    let channel = text(CHAIN_CHANNEL)?;
    let frame = text(CHAIN_FRAME)?;
    Some((channel, text(CHAIN_TO), frame))
}
