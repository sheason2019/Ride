//! Peer-local shared user/UI state (`<peer-home>/state.json`), served on
//! `kernel/state/read` (open read) and `kernel/state/write/<key>` (ACL-gated write),
//! broadcasting changes on local `kernel/state/changed`.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;

use crate::foundation::KernelError;
use crate::wasm::{Bus, ModuleKey, WeakBus};

pub use crate::foundation::{
    KERNEL_STATE_CHANGED_CHANNEL, KERNEL_STATE_READ_CHANNEL, KERNEL_STATE_WRITE_PREFIX,
};
pub const MAX_SHARED_STATE_BYTES: usize = 1024 * 1024;

pub type SharedStateMap = BTreeMap<String, Value>;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SharedStateUpdate {
    pub state: SharedStateMap,
    pub changed_keys: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum StateReadRequest {
    Snapshot,
    Get { key: String },
}

#[derive(Debug, Deserialize)]
struct StateWriteRequest {
    value: Value,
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
        channel: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, KernelError> {
        if channel == KERNEL_STATE_READ_CHANNEL {
            let req: StateReadRequest = serde_json::from_slice(payload).map_err(|err| {
                KernelError::invalid(format!("invalid state read request: {err}"))
            })?;
            let reply: Value = match req {
                StateReadRequest::Snapshot => serde_json::to_value(self.snapshot())
                    .map_err(|err| KernelError::internal(err.to_string()))?,
                StateReadRequest::Get { key } => {
                    if !is_valid_state_key(&key) {
                        return Err(KernelError::invalid(format!("invalid state key `{key}`")));
                    }
                    self.get(&key).unwrap_or(Value::Null)
                }
            };
            return serde_json::to_vec(&reply)
                .map_err(|err| KernelError::internal(err.to_string()));
        }
        let Some(key) = channel.strip_prefix("kernel/state/write/") else {
            return Err(KernelError::invalid(format!(
                "invalid state channel `{channel}`"
            )));
        };
        if !is_valid_state_key(key) {
            return Err(KernelError::invalid(format!("invalid state key `{key}`")));
        }
        let req: StateWriteRequest = serde_json::from_slice(payload)
            .map_err(|err| KernelError::invalid(format!("invalid state write request: {err}")))?;
        let mut entries = BTreeMap::new();
        entries.insert(key.to_string(), req.value);
        let updated = self.patch(entries).await?;
        serde_json::to_vec(&updated.state).map_err(|err| KernelError::internal(err.to_string()))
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
        vec![
            KERNEL_STATE_READ_CHANNEL.to_string(),
            format!("{KERNEL_STATE_WRITE_PREFIX}/*"),
        ]
    }

    fn deliver_kernel(
        &self,
        _bus: &Bus,
        delivery: crate::wasm::Delivery,
    ) -> futures::future::BoxFuture<'_, Result<Vec<u8>, KernelError>> {
        let store = Arc::clone(&self.0);
        Box::pin(async move {
            store
                .handle_bus_request(&delivery.meta.channel, &delivery.payload)
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wasm::tests::mount_stub_with_channels;
    use crate::wasm::{Orchestrator, RequestOptions};
    use serde_json::json;

    #[tokio::test]
    async fn shared_state_allows_open_reads_and_gates_writes_with_quota_and_watch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let store = SharedStateStore::open(path.clone()).unwrap();
        let mut rx = store.watch();
        let orch = Orchestrator::default();
        mount_shared_state(&orch, Arc::clone(&store));

        let writer = mount_stub_with_channels(
            &orch,
            "local/writer",
            &[
                ("kernel/state/read", "send", "request"),
                (
                    "kernel/state/write/ride-std.active-agent",
                    "send",
                    "request",
                ),
            ],
            &["kernel/state/write/ride-std.active-agent"],
        );
        let reader = mount_stub_with_channels(
            &orch,
            "local/reader",
            &[("kernel/state/read", "send", "request")],
            &[],
        );
        let bus = orch.bus();

        let snap = bus
            .request_from(
                reader.clone(),
                None,
                KERNEL_STATE_READ_CHANNEL,
                serde_json::to_vec(&json!({ "op": "snapshot" })).unwrap(),
                RequestOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&snap).unwrap(), json!({}));

        assert!(
            bus.request_from(
                reader,
                None,
                "kernel/state/write/ride-std.active-agent",
                serde_json::to_vec(&json!({ "value": "agent-1" })).unwrap(),
                RequestOptions::default(),
            )
            .await
            .is_err()
        );

        let patched = bus
            .request_from(
                writer,
                None,
                "kernel/state/write/ride-std.active-agent",
                serde_json::to_vec(&json!({ "value": "agent-1" })).unwrap(),
                RequestOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&patched).unwrap()["ride-std.active-agent"],
            "agent-1"
        );
        rx.changed().await.unwrap();
        assert_eq!(rx.borrow().changed_keys, vec!["ride-std.active-agent"]);
    }
}
