//! Host egress transport: writes guest `egress` requests directly to the wire
//! through the `Orchestrator`'s `ConnectionHub`.

use serde::Deserialize;

use crate::wasm::{Bus, KernelError, LINK_ERROR_CHANNEL, ModuleKey};

#[derive(Deserialize)]
struct EgressPayload {
    channel: String,
    #[serde(default)]
    to: Option<String>,
    body: String,
}

pub(crate) async fn handle_egress(
    bus: &Bus,
    caller: &ModuleKey,
    payload: &[u8],
) -> Result<(), String> {
    let req: EgressPayload =
        serde_json::from_slice(payload).map_err(|err| format!("invalid egress payload: {err}"))?;
    let caller_id = caller.as_str();
    let resolved = if caller_id.is_empty() {
        crate::bundle::canonicalize_channel(&req.channel)
    } else {
        crate::bundle::resolve_channel(&req.channel, caller_id)
    };
    let written = match resolved {
        Ok(resolved) => match bus.connections() {
            Some(hub) => hub.deliver(req.to.as_deref(), &resolved, req.body),
            None => Err(KernelError::Unavailable(
                "no socket hub on this host".to_string(),
            )),
        },
        Err(err) => Err(KernelError::Invalid(err)),
    };
    if let Err(err) = &written
        && err.status().is_some()
        && let Some((peer, frame)) = bus.connections().and_then(|hub| {
            let err = hub.last_error()?;
            Some((hub.connect_id().to_string(), link_error_frame(&err)))
        })
    {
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
