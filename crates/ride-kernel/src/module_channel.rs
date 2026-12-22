//! Scoped module RPC & stream capability checks and RAII stream handles.

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use crate::foundation::ModuleAddress;
use crate::foundation::{KernelError, SyncedModule};
pub use crate::identity::capability_matches;
use crate::identity::{parse_interface_target, provided_interface_matches};
use crate::wasm::DeliveryStream;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScopedStreamEvent {
    pub subscription_id: String,
    pub id: String,
    pub channel: String,
    pub payload: Value,
}

/// RAII handle wrapping a native bus/Zenoh `request_stream` delivery stream.
/// Dropping this handle cancels the underlying local or remote Zenoh query.
pub struct ModuleStreamSubscription {
    subscription_id: String,
    target_id: String,
    channel: String,
    stream: DeliveryStream,
}

impl ModuleStreamSubscription {
    pub(crate) fn new(target_id: String, channel: String, stream: DeliveryStream) -> Self {
        Self {
            subscription_id: uuid::Uuid::new_v4().to_string(),
            target_id,
            channel,
            stream,
        }
    }

    pub fn subscription_id(&self) -> &str {
        &self.subscription_id
    }

    pub async fn recv(&mut self) -> Option<ScopedStreamEvent> {
        match self.stream.next().await? {
            Ok(bytes) => {
                let payload = if bytes.is_empty() {
                    Value::Null
                } else {
                    serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                        Value::String(String::from_utf8_lossy(&bytes).into_owned())
                    })
                };
                Some(ScopedStreamEvent {
                    subscription_id: self.subscription_id.clone(),
                    id: self.target_id.clone(),
                    channel: self.channel.clone(),
                    payload,
                })
            }
            Err(_) => None,
        }
    }
}

/// Verifies that `caller` is allowed to invoke `kind` on `target`.
/// Host-trusted callers (`host/*` / `shell/*`) bypass module capability sandboxing.
pub fn authorize_module_call(
    caller: &ModuleAddress,
    target: &ModuleAddress,
    kind: &str,
    modules: &[SyncedModule],
) -> Result<(), KernelError> {
    if caller.is_host() || caller.is_shell() {
        return Ok(());
    }
    let resolved_provider = parse_interface_target(target.as_str()).and_then(|iface| {
        let providers: Vec<&SyncedModule> = modules
            .iter()
            .filter(|m| provided_interface_matches(&m.provides, iface))
            .collect();
        (providers.len() == 1).then(|| providers[0])
    });
    let target_entry =
        resolved_provider.or_else(|| modules.iter().find(|m| m.id == target.as_str()));
    let effective_target = target_entry
        .map(|m| ModuleAddress::new(&m.id))
        .unwrap_or_else(|| target.clone());
    let target_provides = target_entry.map(|m| m.provides.as_slice()).unwrap_or(&[]);

    let mut any_active = false;
    let mut matched = false;
    for m in modules.iter().filter(|e| e.id == caller.as_str()) {
        any_active = true;
        if capability_matches(&m.capabilities, caller, target, &[], kind)
            || capability_matches(
                &m.capabilities,
                caller,
                &effective_target,
                target_provides,
                kind,
            )
        {
            matched = true;
            break;
        }
    }
    if !any_active {
        return Err(KernelError::Forbidden(format!(
            "module `{caller}` is not active"
        )));
    }
    if matched {
        return Ok(());
    }
    Err(KernelError::Forbidden(format!(
        "capability denied ({kind}) for module `{caller}` -> `{target}`"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_matches_self_id_interface_and_rpc_prefixes() {
        let m1_caps = vec!["rpc:self".to_string(), "stream:self".to_string()];
        let m2_caps = vec!["rpc:interface:ghcr.io/ride/ifaces/api".to_string()];
        let m1 = ModuleAddress::new("local/m1");
        let m2 = ModuleAddress::new("local/m2");
        let api = ModuleAddress::new("ghcr.io/ride/api");
        let iface_target = ModuleAddress::new("interface:ghcr.io/ride/ifaces/api");
        let api_provides = vec!["ghcr.io/ride/ifaces/api@0.1.0".to_string()];

        assert!(capability_matches(&m1_caps, &m1, &m1, &[], "rpc"));
        assert!(capability_matches(&m1_caps, &m1, &m1, &[], "stream"));
        assert!(!capability_matches(
            &m1_caps,
            &m1,
            &api,
            &api_provides,
            "rpc"
        ));
        assert!(capability_matches(
            &m2_caps,
            &m2,
            &api,
            &api_provides,
            "rpc"
        ));
        assert!(capability_matches(&m2_caps, &m2, &iface_target, &[], "rpc"));
        assert!(!capability_matches(&m2_caps, &m2, &m1, &[], "rpc"));
    }
}
