//! Centralized shared configuration (`<central-home>/config.json`) served on
//! `host/kernel#config` with per-section capability isolation and name-only
//! invalidation notifications on `host/kernel#config/changed`.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::wasm::{Bus, ModuleKey};

pub use crate::foundation::{KERNEL_CONFIG_CHANGED_CHANNEL, KERNEL_CONFIG_CHANNEL};

pub const RESERVED_CONFIG_SECTIONS: &[&str] =
    &["remote_secret", "oci_mirrors", "candidate_sources"];

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum ConfigRequest {
    Get { section: String },
    Set { section: String, value: Value },
    Reload,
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

pub fn authorize_section(
    caller: &ModuleKey,
    snapshot: Option<&(
        crate::permissions::ModulePermissions,
        crate::permissions::PermissionGrants,
    )>,
    section: &str,
) -> Result<(), String> {
    if !is_valid_section_name(section) {
        return Err(format!("invalid config section `{section}`"));
    }
    if caller.is_host() {
        return Ok(());
    }
    if is_reserved_section(section) {
        return Err(format!(
            "config section `{section}` is reserved for the kernel host"
        ));
    }
    let Some((perms, grants)) = snapshot else {
        return Err(format!("module `{caller}` is not active"));
    };
    let needed = crate::permissions::config_section_permission(section);
    if perms.declares_use(&needed) && crate::permissions::grants_allow(grants, &needed) {
        Ok(())
    } else {
        Err(format!("module `{caller}` lacks `{needed}` permission"))
    }
}

pub fn authorize_reload(
    caller: &ModuleKey,
    snapshot: Option<&(
        crate::permissions::ModulePermissions,
        crate::permissions::PermissionGrants,
    )>,
) -> Result<(), String> {
    if caller.is_host() {
        return Ok(());
    }
    let Some((perms, grants)) = snapshot else {
        return Err(format!("module `{caller}` is not active"));
    };
    let has_reload = perms.declares_use(crate::permissions::PERM_CONFIG_RELOAD)
        && crate::permissions::grants_allow(grants, crate::permissions::PERM_CONFIG_RELOAD);
    let has_any_config = perms.uses.iter().any(|u| {
        u.permission.starts_with("host/kernel:config/")
            && crate::permissions::grants_allow(grants, &u.permission)
    });
    if has_reload || has_any_config {
        Ok(())
    } else {
        Err(format!(
            "module `{caller}` lacks `{}` permission",
            crate::permissions::PERM_CONFIG_RELOAD
        ))
    }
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
        payload: &[u8],
    ) -> Result<Vec<u8>, String> {
        let req: ConfigRequest = serde_json::from_slice(payload)
            .map_err(|err| format!("invalid config request: {err}"))?;
        let snapshot = if caller.is_host() {
            None
        } else {
            bus.module_permission_snapshot(caller)
        };
        let reply: Value = match req {
            ConfigRequest::Get { section } => {
                authorize_section(caller, snapshot.as_ref(), &section)?;
                self.get_section(&section)?
            }
            ConfigRequest::Set { section, value } => {
                authorize_section(caller, snapshot.as_ref(), &section)?;
                let changed = self.set_section(&section, value)?;
                if changed {
                    self.publish_changed(bus, std::slice::from_ref(&section))
                        .await;
                }
                json!({ "ok": true, "changed": changed })
            }
            ConfigRequest::Reload => {
                authorize_reload(caller, snapshot.as_ref())?;
                let changed_sections = self.reload_disk()?;
                if !changed_sections.is_empty() {
                    self.publish_changed(bus, &changed_sections).await;
                }
                json!({ "reloaded": true, "changed_sections": changed_sections })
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
        vec![KERNEL_CONFIG_CHANNEL.to_string()]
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
                .handle_bus_request(&bus, &delivery.meta.caller, &delivery.payload)
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::{ModulePermissions, PermissionDecision, PermissionGrants};
    use crate::wasm::tests::mount_stub_with_perms as mount_stub;
    use crate::wasm::{Orchestrator, RequestOptions};

    #[tokio::test]
    async fn config_isolates_sections_preserves_siblings_and_broadcasts_names_only() {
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

        let store = SharedConfigStore::new(path.clone());
        let orch = Orchestrator::new();
        mount_shared_config(&orch, Arc::clone(&store));
        let prov = mount_stub(&orch, "local/provider", &["host/kernel:config/providers"]);
        let src = mount_stub(&orch, "local/mcp", &["host/kernel:config/mcp"]);
        let wildcard = mount_stub(&orch, "local/admin", &["host/kernel:config/*"]);
        let none = mount_stub(&orch, "local/guest", &[]);
        let bus = orch.bus();

        let get_prov = bus
            .request_from(
                prov.clone(),
                None,
                KERNEL_CONFIG_CHANNEL,
                serde_json::to_vec(&json!({ "op": "get", "section": "providers" })).unwrap(),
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
                KERNEL_CONFIG_CHANNEL,
                serde_json::to_vec(&json!({ "op": "get", "section": "mcp" })).unwrap(),
                RequestOptions::default(),
            )
            .await
            .is_err()
        );
        assert!(
            bus.request_from(
                wildcard.clone(),
                None,
                KERNEL_CONFIG_CHANNEL,
                serde_json::to_vec(&json!({ "op": "get", "section": "remote_secret" })).unwrap(),
                RequestOptions::default(),
            )
            .await
            .is_err()
        );
        assert!(
            bus.request_from(
                none,
                None,
                KERNEL_CONFIG_CHANNEL,
                serde_json::to_vec(&json!({ "op": "reload" })).unwrap(),
                RequestOptions::default(),
            )
            .await
            .is_err()
        );

        // Set preserves sibling keys including remote_secret and mcp.
        let set_reply = bus
            .request_from(
                prov,
                None,
                KERNEL_CONFIG_CHANNEL,
                serde_json::to_vec(&json!({
                    "op": "set",
                    "section": "providers",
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

        // Malformed JSON on reload returns Err and leaves cache untouched.
        std::fs::write(&path, "{broken json").unwrap();
        assert!(
            bus.request_from(
                src.clone(),
                None,
                KERNEL_CONFIG_CHANNEL,
                serde_json::to_vec(&json!({ "op": "reload" })).unwrap(),
                RequestOptions::default(),
            )
            .await
            .is_err()
        );
        let still_cached = store.get_section("providers").unwrap();
        assert_eq!(still_cached["anthropic"]["api_key"], "sk-ant");

        // Valid external edit triggers reload diff with changed section names only.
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
                KERNEL_CONFIG_CHANNEL,
                serde_json::to_vec(&json!({ "op": "reload" })).unwrap(),
                RequestOptions::default(),
            )
            .await
            .unwrap();
        let reload_json: Value = serde_json::from_slice(&reload_reply).unwrap();
        assert_eq!(reload_json["changed_sections"], json!(["mcp"]));

        // Reserved key rejection via direct helper also holds case-insensitively.
        let mut wildcard_grants = PermissionGrants::new();
        wildcard_grants.insert("host/kernel:config/*".into(), PermissionDecision::Allow);
        let wildcard_snap = (
            ModulePermissions::with_uses(["host/kernel:config/*"]),
            wildcard_grants,
        );
        assert!(authorize_section(&wildcard, Some(&wildcard_snap), "REMOTE_SECRET").is_err());
        assert!(authorize_section(&wildcard, Some(&wildcard_snap), "../evil").is_err());

        // Setting null deletes the section key cleanly.
        let changed = store.set_section("mcp", Value::Null).unwrap();
        assert!(changed);
        assert!(!read_disk_object(&path).unwrap().contains_key("mcp"));
    }
}
