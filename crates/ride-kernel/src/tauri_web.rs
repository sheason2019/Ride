//! `ride:tauri@0.1.2` WIT host extension (`enable_tauri_web_access`) shared
//! symmetrically by Central and Peer runtimes.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use wasmtime::component::{HasSelf, Linker};

use crate::wasm::{HostExtension, HostState};

pub mod bindings {
    wasmtime::component::bindgen!({
        path: "wit-tauri",
        world: "tauri-host",
    });
}

type ChangeCallback = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
struct RegistryInner {
    instances: BTreeMap<u64, String>,
    enabled: BTreeMap<u64, String>,
}

/// Live registry of modules that have opted into Tauri WebView access via
/// `ride:tauri/host@0.1.2#enable-tauri-web-access`.
pub struct TauriWebRegistry {
    next_id: AtomicU64,
    inner: Mutex<RegistryInner>,
    gen_tx: watch::Sender<u64>,
    on_change: Mutex<Option<ChangeCallback>>,
}

impl Default for TauriWebRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl TauriWebRegistry {
    pub fn new() -> Self {
        let (gen_tx, _) = watch::channel(0u64);
        Self {
            next_id: AtomicU64::new(1),
            inner: Mutex::new(RegistryInner::default()),
            gen_tx,
            on_change: Mutex::new(None),
        }
    }

    pub fn set_on_change<F>(&self, cb: F)
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        *self.on_change.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(cb));
    }

    pub fn watch(&self) -> watch::Receiver<u64> {
        self.gen_tx.subscribe()
    }

    pub fn alloc_instance(&self, module_id: String) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .instances
            .insert(id, module_id);
        id
    }

    pub fn enable_instance(&self, instance_id: u64) -> Result<(), String> {
        let transition = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(module_id) = inner.instances.get(&instance_id).cloned() else {
                return Err("unknown ride:tauri module instance".into());
            };
            let was_enabled = inner.enabled.values().any(|id| id == &module_id);
            inner.enabled.insert(instance_id, module_id.clone());
            (!was_enabled).then_some(module_id)
        };
        if let Some(module_id) = transition {
            self.bump(&module_id);
        }
        Ok(())
    }

    pub fn release_instance(&self, instance_id: u64) {
        let transition = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.instances.remove(&instance_id);
            let removed = inner.enabled.remove(&instance_id);
            removed.filter(|module_id| !inner.enabled.values().any(|id| id == module_id))
        };
        if let Some(module_id) = transition {
            self.bump(&module_id);
        }
    }

    pub fn is_enabled(&self, module_id: &str) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .enabled
            .values()
            .any(|id| id == module_id)
    }

    fn bump(&self, module_id: &str) {
        self.gen_tx.send_modify(|g| *g = g.wrapping_add(1));
        let cb = self
            .on_change
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(cb) = cb {
            cb(module_id);
        }
    }
}

struct TauriInstanceScope {
    registry: Arc<TauriWebRegistry>,
    instance_id: u64,
}

impl Drop for TauriInstanceScope {
    fn drop(&mut self) {
        self.registry.release_instance(self.instance_id);
    }
}

pub struct TauriHostExtension {
    registry: Arc<TauriWebRegistry>,
}

impl TauriHostExtension {
    pub fn new(registry: Arc<TauriWebRegistry>) -> Self {
        Self { registry }
    }
}

impl HostExtension for TauriHostExtension {
    fn name(&self) -> &'static str {
        "ride:tauri@0.1.2"
    }

    fn add_to_linker(&self, linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
        bindings::ride::tauri::host::add_to_linker::<_, HasSelf<_>>(linker, |s| s)
    }

    fn on_store_init(&self, state: &mut HostState) {
        let instance_id = self
            .registry
            .alloc_instance(state.module_manifest().id.clone());
        state.insert_extension_state(TauriInstanceScope {
            registry: Arc::clone(&self.registry),
            instance_id,
        });
    }
}

impl bindings::ride::tauri::host::Host for HostState {
    fn enable_tauri_web_access(&mut self) -> Result<(), String> {
        let scope = self
            .extension_state::<TauriInstanceScope>()
            .ok_or_else(|| "ride:tauri@0.1.2 state not initialized".to_string())?;
        Arc::clone(&scope.registry).enable_instance(scope.instance_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn enable_and_release_updates_registry_and_triggers_callback() {
        let reg = TauriWebRegistry::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_cb = Arc::clone(&hits);
        reg.set_on_change(move |_| {
            hits_cb.fetch_add(1, Ordering::SeqCst);
        });

        let a = reg.alloc_instance("local/demo".into());
        assert!(!reg.is_enabled("local/demo"));
        reg.enable_instance(a).expect("enable");
        assert!(reg.is_enabled("local/demo"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Idempotent re-enable does not spam notifications.
        reg.enable_instance(a).expect("re-enable");
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Second instance keeps module enabled across first release (hot swap)
        // without firing redundant transition notifications.
        let b = reg.alloc_instance("local/demo".into());
        reg.enable_instance(b).expect("enable b");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        reg.release_instance(a);
        assert!(reg.is_enabled("local/demo"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        reg.release_instance(b);
        assert!(!reg.is_enabled("local/demo"));
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }
}
