//! Centralized shared configuration (`<central-home>/config.json`) served on
//! `kernel/config/reload` and `kernel/config/<section>`, with kernel-enforced
//! per-section channel ACL and name-only notifications on `kernel/config/changed`.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::wasm::{Bus, ModuleKey};

pub use crate::foundation::{
    KERNEL_CONFIG_CHANGED_CHANNEL, KERNEL_CONFIG_PREFIX, KERNEL_CONFIG_RELOAD_CHANNEL,
};

pub const RESERVED_CONFIG_SECTIONS: &[&str] =
    &["remote_secret", "oci_mirrors", "candidate_sources"];

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum SectionOp {
    Get,
    Set { value: Value },
}

#[derive(Debug, Serialize)]
struct ConfigChangedEvent<'a> {
    sections: &'a [String],
}

pub fn is_valid_section_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if name.len() > 64 || !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

pub fn is_reserved_section(name: &str) -> bool {
    RESERVED_CONFIG_SECTIONS
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(name))
}

pub fn read_disk_object(path: &Path) -> Result<Map<String, Value>, String> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Map::new()),
        Err(err) => return Err(format!("{}: {err}", path.display())),
    };
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    if stripped.trim().is_empty() {
        return Ok(Map::new());
    }
    let parsed: Value = serde_json::from_str(stripped)
        .map_err(|err| format!("invalid {}: {err}", path.display()))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err(format!("{} must be a JSON object", path.display())),
    }
}

pub fn write_disk_object_atomic(path: &Path, map: &Map<String, Value>) -> Result<(), String> {
    let mut encoded = serde_json::to_string_pretty(map).map_err(|err| err.to_string())?;
    encoded.push('\n');
    crate::storage::write_bytes_atomic(path, encoded.as_bytes())
        .map_err(|err| format!("{}: {err}", path.display()))
}

/// Atomically updates `<path>` as a JSON object via `mutate`.
pub fn update_config_object<R>(
    path: &Path,
    mutate: impl FnOnce(&mut Map<String, Value>) -> Result<(bool, R), String>,
) -> Result<R, String> {
    let mut map = read_disk_object(path)?;
    let (changed, out) = mutate(&mut map)?;
    if changed {
        write_disk_object_atomic(path, &map)?;
    }
    Ok(out)
}

fn diff_non_reserved_sections(old: &Map<String, Value>, fresh: &Map<String, Value>) -> Vec<String> {
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    for key in old.keys().chain(fresh.keys()) {
        if !is_reserved_section(key) {
            keys.insert(key.as_str());
        }
    }
    keys.into_iter()
        .filter(|key| old.get(*key) != fresh.get(*key))
        .map(str::to_string)
        .collect()
}

type ReloadHook = Arc<dyn Fn(&Map<String, Value>) + Send + Sync>;

pub struct SharedConfigStore {
    path: PathBuf,
    cache: Mutex<Option<Map<String, Value>>>,
    on_reload: Mutex<Option<ReloadHook>>,
}

impl SharedConfigStore {
    pub fn new(path: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            path,
            cache: Mutex::new(None),
            on_reload: Mutex::new(None),
        })
    }

    pub fn set_on_reload(&self, hook: impl Fn(&Map<String, Value>) + Send + Sync + 'static) {
        *self.on_reload.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(hook));
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn get_section(&self, section: &str) -> Result<Value, String> {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(read_disk_object(&self.path)?);
        }
        Ok(guard
            .as_ref()
            .and_then(|map| map.get(section))
            .cloned()
            .unwrap_or(Value::Null))
    }

    fn set_section(&self, section: &str, value: Value) -> Result<bool, String> {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let mut disk = read_disk_object(&self.path)?;
        let prev = disk.get(section).cloned();
        let changed = if value.is_null() {
            disk.remove(section).is_some()
        } else {
            let next_same = prev.as_ref() == Some(&value);
            if !next_same {
                disk.insert(section.to_string(), value);
            }
            !next_same
        };
        if changed {
            write_disk_object_atomic(&self.path, &disk)?;
        }
        *guard = Some(disk);
        Ok(changed)
    }

    fn reload_disk(&self) -> Result<Vec<String>, String> {
        let fresh = read_disk_object(&self.path)?;
        let changed_sections = {
            let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            let empty = Map::new();
            let prev = guard.as_ref().unwrap_or(&empty);
            let changed = diff_non_reserved_sections(prev, &fresh);
            *guard = Some(fresh.clone());
            changed
        };
        let hook = self
            .on_reload
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook(&fresh);
        }
        Ok(changed_sections)
    }

    async fn publish_changed(&self, bus: &Bus, sections: &[String]) {
        if sections.is_empty() {
            return;
        }
        if let Ok(payload) = serde_json::to_vec(&ConfigChangedEvent { sections }) {
            let _ = bus
                .publish_from(
                    ModuleKey::host("kernel"),
                    None,
                    KERNEL_CONFIG_CHANGED_CHANNEL,
                    payload,
                    crate::wasm::PublishOptions {
                        target: crate::wasm::PublishTarget::Local,
                        ..crate::wasm::PublishOptions::default()
                    },
                )
                .await;
        }
    }

    pub(crate) async fn handle_bus_request(
        &self,
        bus: &Bus,
        caller: &ModuleKey,
        channel: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, String> {
        if channel == KERNEL_CONFIG_RELOAD_CHANNEL {
            let changed_sections = self.reload_disk()?;
            if !changed_sections.is_empty() {
                self.publish_changed(bus, &changed_sections).await;
            }
            return serde_json::to_vec(&json!({
                "reloaded": true,
                "changed_sections": changed_sections
            }))
            .map_err(|err| err.to_string());
        }
        let Some(section) = channel.strip_prefix("kernel/config/") else {
            return Err(format!("invalid config channel `{channel}`"));
        };
        if !is_valid_section_name(section) {
            return Err(format!("invalid config section `{section}`"));
        }
        if !caller.is_host() && is_reserved_section(section) {
            return Err(format!(
                "config section `{section}` is reserved for the kernel host"
            ));
        }
        let op: SectionOp = serde_json::from_slice(payload)
            .map_err(|err| format!("invalid config request: {err}"))?;
        let reply: Value = match op {
            SectionOp::Get => self.get_section(section)?,
            SectionOp::Set { value } => {
                let changed = self.set_section(section, value)?;
                if changed {
                    self.publish_changed(bus, &[section.to_string()]).await;
                }
                json!({ "ok": true, "changed": changed })
            }
        };
        serde_json::to_vec(&reply).map_err(|err| err.to_string())
    }
}

pub fn mount_shared_config(orch: &crate::wasm::Orchestrator, config: Arc<SharedConfigStore>) {
    if !orch.is_mounted("host/config") {
        let _ = orch.mount_local(Arc::new(SharedConfigModule(config)));
    }
}

pub(crate) struct SharedConfigModule(pub(crate) Arc<SharedConfigStore>);

impl crate::wasm::BusModule for SharedConfigModule {
    fn manifest(&self) -> crate::wasm::ModuleManifest {
        crate::wasm::ModuleManifest::new("host/config")
    }

    fn subscriptions(&self) -> Vec<String> {
        vec![
            KERNEL_CONFIG_RELOAD_CHANNEL.to_string(),
            format!("{KERNEL_CONFIG_PREFIX}/*"),
        ]
    }

    fn deliver(
        &self,
        bus: &Bus,
        delivery: crate::wasm::Delivery,
    ) -> futures::future::BoxFuture<'_, Result<Vec<u8>, String>> {
        let store = Arc::clone(&self.0);
        let bus = bus.clone();
        Box::pin(async move {
            store
                .handle_bus_request(
                    &bus,
                    &delivery.meta.caller,
                    &delivery.meta.channel,
                    &delivery.payload,
                )
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wasm::tests::mount_stub_with_channels;
    use crate::wasm::{Orchestrator, RequestOptions};

    #[tokio::test]
    async fn shared_config_enforces_channel_acl_and_reserved_sections() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(
            &path,
            r#"{
                "remote_secret": "top-secret-pw",
                "providers": { "openai": { "api_key": "sk-live" } },
                "mcp": { "feishu": { "command": "bot" } }
            }"#,
        )
        .unwrap();

        let orch = Orchestrator::default();
        let store = SharedConfigStore::new(path.clone());
        mount_shared_config(&orch, Arc::clone(&store));

        let prov = mount_stub_with_channels(
            &orch,
            "local/provider",
            &[("kernel/config/providers", "send", "request")],
            &["kernel/config/providers"],
        );
        let src = mount_stub_with_channels(
            &orch,
            "local/mcp",
            &[
                ("kernel/config/mcp", "send", "request"),
                ("kernel/config/reload", "send", "request"),
            ],
            &["kernel/config/mcp", "kernel/config/reload"],
        );
        let none = mount_stub_with_channels(&orch, "local/guest", &[], &[]);
        let bus = orch.bus();

        let get_prov = bus
            .request_from(
                prov.clone(),
                None,
                "kernel/config/providers",
                serde_json::to_vec(&json!({ "op": "get" })).unwrap(),
                RequestOptions::default(),
            )
            .await
            .unwrap();
        let val: Value = serde_json::from_slice(&get_prov).unwrap();
        assert_eq!(val["openai"]["api_key"], "sk-live");

        // Cross-section and reserved-section access must be denied.
        assert!(
            bus.request_from(
                prov.clone(),
                None,
                "kernel/config/mcp",
                serde_json::to_vec(&json!({ "op": "get" })).unwrap(),
                RequestOptions::default(),
            )
            .await
            .is_err()
        );
        assert!(
            bus.request_from(
                none,
                None,
                "kernel/config/reload",
                b"{}".to_vec(),
                RequestOptions::default(),
            )
            .await
            .is_err()
        );

        let set_reply = bus
            .request_from(
                prov,
                None,
                "kernel/config/providers",
                serde_json::to_vec(&json!({
                    "op": "set",
                    "value": { "anthropic": { "api_key": "sk-ant" } }
                }))
                .unwrap(),
                RequestOptions::default(),
            )
            .await
            .unwrap();
        let set_json: Value = serde_json::from_slice(&set_reply).unwrap();
        assert_eq!(set_json["changed"], true);

        let disk = read_disk_object(&path).unwrap();
        assert_eq!(disk["remote_secret"], "top-secret-pw");
        assert_eq!(disk["mcp"]["feishu"]["command"], "bot");
        assert_eq!(disk["providers"]["anthropic"]["api_key"], "sk-ant");

        // Reload detects changed non-reserved section.
        std::fs::write(
            &path,
            r#"{
                "remote_secret": "top-secret-pw",
                "providers": { "anthropic": { "api_key": "sk-ant" } },
                "mcp": { "feishu": { "command": "bot-v2" } }
            }"#,
        )
        .unwrap();
        let reload_reply = bus
            .request_from(
                src,
                None,
                "kernel/config/reload",
                b"{}".to_vec(),
                RequestOptions::default(),
            )
            .await
            .unwrap();
        let reload_json: Value = serde_json::from_slice(&reload_reply).unwrap();
        assert_eq!(reload_json["changed_sections"], json!(["mcp"]));

        // Reserved key rejection holds case-insensitively on host-bypassed calls too.
        assert!(is_reserved_section("REMOTE_SECRET"));
        assert!(!is_valid_section_name("../evil"));
    }
}
