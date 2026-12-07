//! The host's end of every socket, as a network listener.
//!
//! A guest emits a request into `egress` and this module writes it to the peer
//! its `to` names, so what used to be a `target` argument on `emit` is a chain
//! value now and no guest touches a connection. Every `Orchestrator` mounts it,
//! because the host owns the sockets in either subject; it writes through the
//! hub that orchestrator holds, which is the one an upgraded socket registered
//! on.

use crate::wasm::{
    Bus, BusModule, CHAIN_CHANNEL, CHAIN_REQUEST, CHAIN_TO, EGRESS_CHANNEL, KernelError,
    LINK_ERROR_CHANNEL, ListenerInvocation, ModuleManifest, ModulePhase, ModuleTarget,
};
use futures::future::BoxFuture;

/// The listener on `egress`: writes a guest's requests to the wire.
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
        let written = match egress_request(bus, invocation.chain_id) {
            Some((channel, to, request)) => match bus.connections() {
                Some(hub) => hub.deliver(to.as_deref(), &channel, request),
                None => Err(KernelError::Unavailable(
                    "no socket hub on this host".to_string(),
                )),
            },
            None => Err(KernelError::internal("an egress chain carries no request")),
        };
        let refusal = match &written {
            Err(err) if err.status().is_some() => bus.connections().and_then(|hub| {
                let err = hub.last_error()?;
                Some((hub.connect_id().to_string(), link_error_frame(&err)))
            }),
            _ => None,
        };
        let bus = bus.clone();
        Box::pin(async move {
            if let Some((peer, frame)) = refusal {
                bus.broadcast(LINK_ERROR_CHANNEL, &peer, frame).await;
            }
            written.map_err(|err| err.reason())
        })
    }
}

/// The frame a refused link sends: a `SyncFrame::Error` with the stable code,
/// message and HTTP status. The client reads `status` to tell a permanent
/// auth refusal from a broken link, so this shape is a wire contract.
pub(crate) fn link_error_frame(err: &KernelError) -> String {
    serde_json::json!({
        "type": "error",
        "failure": {
            "code": err.code(),
            "message": err.reason(),
            "status": err.status(),
        },
    })
    .to_string()
}

/// The channel, receiver, and text an egress chain carries, as text.
fn egress_request(bus: &Bus, chain: u64) -> Option<(String, Option<String>, String)> {
    let text = |key: &str| {
        bus.chain_value(chain, key)
            .and_then(|value| String::from_utf8(value).ok())
    };
    let channel = text(CHAIN_CHANNEL)?;
    let request = text(CHAIN_REQUEST)?;
    Some((channel, text(CHAIN_TO), request))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_auth_refusal_keeps_its_401_on_the_wire() {
        for error in [
            KernelError::Unauthorized("no token".into()),
            KernelError::Http {
                status: 401,
                message: "no token".into(),
            },
        ] {
            let frame: serde_json::Value = serde_json::from_str(&link_error_frame(&error)).unwrap();
            assert_eq!(frame["type"], "error");
            assert_eq!(frame["failure"]["message"], "no token");
            assert_eq!(frame["failure"]["status"], 401);
            assert!(frame["failure"].get("detail").is_none());
        }
    }

    #[test]
    fn the_auth_code_is_stable_for_both_refusals() {
        let auth = link_error_frame(&KernelError::Unauthorized("no token".into()));
        assert!(auth.contains("\"code\":\"unauthorized\""));
        let http = link_error_frame(&KernelError::Http {
            status: 403,
            message: "forbidden".into(),
        });
        assert!(http.contains("\"code\":\"http\""));
        assert!(http.contains("\"status\":403"));
    }
}
