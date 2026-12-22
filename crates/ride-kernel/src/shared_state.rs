//! Client-local shared user/UI state (`<client-home>/state.json`), readable and
//! subscribable by all apps/modules and capability-gated on writes.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;

use crate::foundation::KernelError;
use crate::wasm::{Bus, ModuleKey, WeakBus};

pub use crate::foundation::{KERNEL_STATE_CHANGED_CHANNEL, KERNEL_STATE_CHANNEL};
pub const MAX_SHARED_STATE_BYTES: usize = 1024 * 1024;

pub type SharedStateMap = BTreeMap<String, Value>;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SharedStateUpdate {
    pub state: SharedStateMap,
    pub changed_keys: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum StateRequest {
    Snapshot,
    Get { key: String },
    Patch { entries: BTreeMap<String, Value> },
}

pub fn is_valid_state_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if key.len() > 128 || !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'))
}

pub fn authorize_state_patch(
    capabilities: Option<&[String]>,
    caller_id: &str,
    entries: &BTreeMap<String, Value>,
) -> Result<(), KernelError> {
    for key in entries.keys() {
        if !is_valid_state_key(key) {
            return Err(KernelError::invalid(format!("invalid state key `{key}`")));
        }
    }
    let Some(caps) = capabilities else {
        return Err(KernelError::Forbidden(format!(
            "module `{caller_id}` is not active"
        )));
    };
    if caps.iter().any(|c| c == "state:write" || c == "state:*") {
        return Ok(());
    }
    for key in entries.keys() {
        let needed = format!("state:{key}");
        if !caps.iter().any(|c| c == &needed) {
            return Err(KernelError::Forbidden(format!(
                "module `{caller_id}` lacks `{needed}` capability"
            )));
        }
    }
    Ok(())
}

fn read_state_file(path: &Path) -> Result<SharedStateMap, String> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(err) => return Err(format!("{}: {err}", path.display())),
    };
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    if stripped.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    serde_json::from_str::<SharedStateMap>(stripped)
        .map_err(|err| format!("invalid {}: {err}", path.display()))
}

fn write_state_atomic(path: &Path, map: &SharedStateMap) -> Result<(), KernelError> {
    let mut encoded =
        serde_json::to_vec_pretty(map).map_err(|err| KernelError::invalid(err.to_string()))?;
    encoded.push(b'\n');
    if encoded.len() > MAX_SHARED_STATE_BYTES {
        return Err(KernelError::invalid(format!(
            "shared state quota exceeded (limit {MAX_SHARED_STATE_BYTES} bytes)"
        )));
    }
    crate::storage::write_bytes_atomic(path, &encoded)
        .map_err(|err| KernelError::internal(err.to_string()))
}

pub struct SharedStateStore {
    path: PathBuf,
    inner: Mutex<SharedStateMap>,
    watch_tx: watch::Sender<SharedStateUpdate>,
    buses: Mutex<Vec<WeakBus>>,
}

impl SharedStateStore {
    pub fn open(path: PathBuf) -> Result<Arc<Self>, String> {
        let initial = read_state_file(&path)?;
        let (watch_tx, _) = watch::channel(SharedStateUpdate {
            state: initial.clone(),
            changed_keys: Vec::new(),
        });
        Ok(Arc::new(Self {
            path,
            inner: Mutex::new(initial),
            watch_tx,
            buses: Mutex::new(Vec::new()),
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn attach_bus(&self, bus: &Bus) {
        let mut guard = self.buses.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|weak| weak.upgrade().is_some());
        guard.push(bus.downgrade());
    }

    pub fn snapshot(&self) -> SharedStateMap {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn get(&self, key: &str) -> Option<Value> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
    }

    pub fn watch(&self) -> watch::Receiver<SharedStateUpdate> {
        self.watch_tx.subscribe()
    }

    pub async fn patch(
        &self,
        entries: BTreeMap<String, Value>,
    ) -> Result<SharedStateUpdate, KernelError> {
        for key in entries.keys() {
            if !is_valid_state_key(key) {
                return Err(KernelError::invalid(format!("invalid state key `{key}`")));
            }
        }
        let update = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut next = guard.clone();
            let mut changed_keys = Vec::new();
            for (key, value) in entries {
                if value.is_null() {
                    if next.remove(&key).is_some() {
                        changed_keys.push(key);
                    }
                } else if next.get(&key) != Some(&value) {
                    next.insert(key.clone(), value);
                    changed_keys.push(key);
                }
            }
            if changed_keys.is_empty() {
                return Ok(SharedStateUpdate {
                    state: guard.clone(),
                    changed_keys,
                });
            }
            write_state_atomic(&self.path, &next)?;
            *guard = next.clone();
            SharedStateUpdate {
                state: next,
                changed_keys,
            }
        };
        self.watch_tx.send_replace(update.clone());
        self.broadcast_update(&update).await;
        Ok(update)
    }

    async fn broadcast_update(&self, update: &SharedStateUpdate) {
        let buses: Vec<Bus> = {
            let mut guard = self.buses.lock().unwrap_or_else(|e| e.into_inner());
            let mut live = Vec::with_capacity(guard.len());
            guard.retain(|weak| match weak.upgrade() {
                Some(bus) => {
                    live.push(bus);
                    true
                }
                None => false,
            });
            live
        };
        if buses.is_empty() {
            return;
        }
        let Ok(payload) = serde_json::to_vec(update) else {
            return;
        };
        for bus in buses {
            let _ = bus
                .publish_from(
                    ModuleKey::host("kernel"),
                    None,
                    KERNEL_STATE_CHANGED_CHANNEL,
                    payload.clone(),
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
    ) -> Result<Vec<u8>, KernelError> {
        let req: StateRequest = serde_json::from_slice(payload)
            .map_err(|err| KernelError::invalid(format!("invalid state request: {err}")))?;
        let reply: Value = match req {
            StateRequest::Snapshot => serde_json::to_value(self.snapshot())
                .map_err(|err| KernelError::internal(err.to_string()))?,
            StateRequest::Get { key } => {
                if !is_valid_state_key(&key) {
                    return Err(KernelError::invalid(format!("invalid state key `{key}`")));
                }
                self.get(&key).unwrap_or(Value::Null)
            }
            StateRequest::Patch { entries } => {
                if !caller.is_host() {
                    let caps = bus.module_capabilities(caller);
                    authorize_state_patch(caps.as_deref(), caller.as_str(), &entries)?;
                }
                let updated = self.patch(entries).await?;
                serde_json::to_value(updated.state)
                    .map_err(|err| KernelError::internal(err.to_string()))?
            }
        };
        serde_json::to_vec(&reply).map_err(|err| KernelError::internal(err.to_string()))
    }
}

pub fn mount_shared_state(orch: &crate::wasm::Orchestrator, state: Arc<SharedStateStore>) {
    state.attach_bus(orch);
    if !orch.is_mounted("host/state") {
        let _ = orch.mount_local(Arc::new(SharedStateModule(state)));
    }
}

pub(crate) struct SharedStateModule(pub(crate) Arc<SharedStateStore>);

impl crate::wasm::BusModule for SharedStateModule {
    fn manifest(&self) -> crate::wasm::ModuleManifest {
        crate::wasm::ModuleManifest::new("host/state")
    }

    fn subscriptions(&self) -> Vec<String> {
        vec![KERNEL_STATE_CHANNEL.to_string()]
    }

    fn deliver_kernel(
        &self,
        bus: &Bus,
        delivery: crate::wasm::Delivery,
    ) -> futures::future::BoxFuture<'_, Result<Vec<u8>, KernelError>> {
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
    use crate::wasm::{BusModule, ModuleManifest, Orchestrator, RequestOptions};
    use serde_json::json;

    struct StubModule {
        manifest: ModuleManifest,
    }

    impl BusModule for StubModule {
        fn manifest(&self) -> ModuleManifest {
            self.manifest.clone()
        }
    }

    #[tokio::test]
    async fn shared_state_allows_open_reads_and_gates_writes_with_quota_and_watch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let store = SharedStateStore::open(path.clone()).unwrap();
        let mut rx = store.watch();

        let orch = Orchestrator::new();
        mount_shared_state(&orch, Arc::clone(&store));
        let mut reader_manifest = ModuleManifest::new("local/reader");
        reader_manifest.capabilities = vec![];
        let reader = orch
            .bus()
            .mount_local(Arc::new(StubModule {
                manifest: reader_manifest,
            }))
            .unwrap();

        let mut scoped_manifest = ModuleManifest::new("local/theme-only");
        scoped_manifest.capabilities = vec!["state:theme".into()];
        let scoped = orch
            .bus()
            .mount_local(Arc::new(StubModule {
                manifest: scoped_manifest,
            }))
            .unwrap();

        let mut writer_manifest = ModuleManifest::new("local/writer");
        writer_manifest.capabilities = vec!["state:write".into()];
        let writer = orch
            .bus()
            .mount_local(Arc::new(StubModule {
                manifest: writer_manifest,
            }))
            .unwrap();

        let bus = orch.bus();
        // Scoped write to allowed key succeeds and wakes watcher.
        bus.request_from(
            scoped.clone(),
            None,
            KERNEL_STATE_CHANNEL,
            serde_json::to_vec(&json!({ "op": "patch", "entries": { "theme": "dark" } })).unwrap(),
            RequestOptions::default(),
        )
        .await
        .unwrap();
        rx.changed().await.unwrap();
        let update = rx.borrow().clone();
        assert_eq!(update.changed_keys, vec!["theme"]);
        assert_eq!(update.state.get("theme"), Some(&json!("dark")));

        // Unprivileged reader can read both snapshot and single key.
        let snap_raw = bus
            .request_from(
                reader.clone(),
                None,
                KERNEL_STATE_CHANNEL,
                serde_json::to_vec(&json!({ "op": "snapshot" })).unwrap(),
                RequestOptions::default(),
            )
            .await
            .unwrap();
        let snap: SharedStateMap = serde_json::from_slice(&snap_raw).unwrap();
        assert_eq!(snap.get("theme"), Some(&json!("dark")));

        // Scoped module cannot write undeclared key; reader cannot write anything.
        assert!(
            bus.request_from(
                scoped,
                None,
                KERNEL_STATE_CHANNEL,
                serde_json::to_vec(&json!({ "op": "patch", "entries": { "locale": "zh" } }))
                    .unwrap(),
                RequestOptions::default(),
            )
            .await
            .is_err()
        );
        assert!(
            bus.request_from(
                reader,
                None,
                KERNEL_STATE_CHANNEL,
                serde_json::to_vec(&json!({ "op": "patch", "entries": { "theme": "light" } }))
                    .unwrap(),
                RequestOptions::default(),
            )
            .await
            .is_err()
        );

        // Full writer can set and delete (via null).
        bus.request_from(
            writer,
            None,
            KERNEL_STATE_CHANNEL,
            serde_json::to_vec(&json!({
                "op": "patch",
                "entries": { "locale": "zh", "theme": null }
            }))
            .unwrap(),
            RequestOptions::default(),
        )
        .await
        .unwrap();
        let reloaded = SharedStateStore::open(path).unwrap();
        assert_eq!(reloaded.get("theme"), None);
        assert_eq!(reloaded.get("locale"), Some(json!("zh")));

        // Quota rejection.
        let mut oversized = BTreeMap::new();
        oversized.insert("big".into(), json!("x".repeat(MAX_SHARED_STATE_BYTES + 16)));
        assert!(store.patch(oversized).await.is_err());

        // Malformed state file returns Err.
        let bad_path = dir.path().join("bad-state.json");
        std::fs::write(&bad_path, "not json").unwrap();
        assert!(SharedStateStore::open(bad_path).is_err());
    }
}
