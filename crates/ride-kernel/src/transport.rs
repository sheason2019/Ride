//! The host's end of every socket, as a network listener.
//!
//! A guest emits a request into `egress` and this module writes it to the peer
//! its `to` names, so what used to be a `target` argument on `emit` is a chain
//! value now and no guest touches a connection. Every `Orchestrator` mounts it,
//! because the host owns the sockets in either subject; it writes through the
//! hub that orchestrator holds, which is the one an upgraded socket registered
//! on.

use crate::wasm::{
    ATTR_CHANNEL, ATTR_TO, Bus, BusModule, ChannelVisibility, EGRESS_CHANNEL, KernelError,
    LINK_ERROR_CHANNEL, ListenerInvocation, ModuleManifest,
};
use futures::future::BoxFuture;

/// The listener on `egress`: writes a guest's requests to the wire.
#[derive(Default)]
pub struct SocketTransport;

impl SocketTransport {
    pub fn new() -> Self {
        Self
    }
}

impl BusModule for SocketTransport {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::host("socket-transport")
            .with_listen(EGRESS_CHANNEL, ChannelVisibility::Public)
    }

    fn deliver(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let caller = bus
            .network
            .frame_meta(invocation.chain_id, invocation.frame_id)
            .map(|m| m.caller.0)
            .unwrap_or_default();
        let written = match egress_request(bus, invocation.chain_id) {
            Some((channel, to, request)) => {
                let resolved = if caller.is_empty() {
                    crate::bundle::canonicalize_channel(&channel)
                } else {
                    crate::bundle::resolve_channel(&channel, &caller)
                };
                match resolved {
                    Ok(resolved) => match bus.connections() {
                        Some(hub) => hub.deliver(to.as_deref(), &resolved, request),
                        None => Err(KernelError::Unavailable(
                            "no socket hub on this host".to_string(),
                        )),
                    },
                    Err(err) => Err(KernelError::Invalid(err)),
                }
            }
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
                let _ = bus
                    .publish(
                        LINK_ERROR_CHANNEL,
                        Some(&peer),
                        frame.into_bytes(),
                        Some(&peer),
                    )
                    .await;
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
    let attr = |key: &str| {
        bus.network
            .get_attr(chain, key)
            .and_then(|value| String::from_utf8(value).ok())
    };
    let channel = attr(ATTR_CHANNEL)?;
    let request = String::from_utf8(bus.network.request(chain)).ok()?;
    Some((channel, attr(ATTR_TO), request))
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
