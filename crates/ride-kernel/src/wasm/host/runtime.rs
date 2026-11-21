//! The Wasmtime 50 WASIp3 Component Model runtime: the engine, the component
//! cache that keeps a 12 MB component from being compiled twice, and the one
//! real `instantiate` a module's first request reaches.
//!
//! A [`WasmRuntime`] is compiled from bytes and remembers the manifest and
//! bundle context it will be instantiated with; nothing runs here. The
//! per-instance actor loop is [`super::actor`].

use super::*;

/// The Wasmtime 50 WASIp3 Component Model runtime that loads declarative
/// `ride:kernel/module@0.1.0` components.
#[derive(Clone)]
pub struct WasmRuntime {
    engine: Engine,
    component_cache: Arc<std::sync::Mutex<std::collections::HashMap<u64, Component>>>,
}

impl Default for WasmRuntime {
    fn default() -> Self {
        Self::new().expect("default wasmtime WASIp3 engine builds")
    }
}

impl WasmRuntime {
    pub fn new() -> Result<Self, String> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.wasm_component_model_async(true);
        let engine = Engine::new(&config).map_err(|err| err.to_string())?;
        Ok(Self {
            engine,
            component_cache: Arc::default(),
        })
    }

    /// Compiles (or reuses) a component and remembers the manifest and
    /// bundle context it will be instantiated with. No Wasm is run here:
    /// the single real instantiation happens on the first request.
    pub fn prepare_module(
        &self,
        manifest: ModuleManifest,
        bundle_ctx: BundleContext,
        bytes: impl AsRef<[u8]>,
    ) -> Result<WasmModule, String> {
        let raw = bytes.as_ref();
        let hash = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            raw.hash(&mut hasher);
            hasher.finish()
        };
        let component = {
            let mut cache = self
                .component_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match cache.get(&hash).cloned() {
                Some(comp) => comp,
                None => {
                    let comp = self.compile_component(raw, hash)?;
                    cache.insert(hash, comp.clone());
                    comp
                }
            }
        };
        let listener_index = component
            .get_export_index(None, NETWORK_LISTENER_IFACE)
            .and_then(|iface| component.get_export_index(Some(&iface), "handle"));
        let hooks = component.get_export_index(None, MODULE_LIFECYCLE_IFACE);
        let hook_index = |name: &str| {
            hooks
                .as_ref()
                .and_then(|iface| component.get_export_index(Some(iface), name))
        };
        let init_index = hook_index("init");
        let teardown_index = hook_index("teardown");
        Ok(WasmModule {
            runtime: self.clone(),
            component,
            manifest,
            bundle_ctx,
            listener_index,
            init_index,
            teardown_index,
            draining: Arc::new(AtomicBool::new(false)),
            active: Arc::new(AtomicUsize::new(0)),
            retired: Arc::new(tokio::sync::Notify::new()),
            finished: Arc::new(AtomicBool::new(false)),
            actor: std::sync::Mutex::new(None),
        })
    }

    /// Compiles `raw`, reusing the on-disk cwasm cache for anything big
    /// enough that compiling it again would be felt. A cache file that no
    /// longer loads is ignored, not trusted: `deserialize_file` fails on a
    /// cwasm this engine cannot run.
    fn compile_component(&self, raw: &[u8], hash: u64) -> Result<Component, String> {
        let big = raw.len() > 256 * 1024;
        let cwasm_path = std::env::temp_dir().join(format!("ride-wasm-v50-{hash:016x}.cwasm"));
        // SAFETY: the file is this crate's own compile cache, named by the
        // hash of the bytes it was made from.
        let cached = (big && cwasm_path.is_file())
            .then(|| unsafe { Component::deserialize_file(&self.engine, &cwasm_path) })
            .and_then(Result::ok);
        if let Some(comp) = cached {
            return Ok(comp);
        }
        let comp = Component::new(&self.engine, raw).map_err(|err| err.to_string())?;
        if big && let Ok(serialized) = comp.serialize() {
            let tmp = cwasm_path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
            if std::fs::write(&tmp, serialized).is_ok() {
                let _ = std::fs::rename(&tmp, &cwasm_path);
            }
        }
        Ok(comp)
    }

    pub(super) async fn instantiate(
        &self,
        component: &Component,
        bus: Bus,
        bundle_ctx: &BundleContext,
        listener_index: Option<ComponentExportIndex>,
    ) -> Result<(Store<HostState>, Instance), String> {
        let mut linker = Linker::<HostState>::new(&self.engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker).map_err(|err| err.to_string())?;
        wasmtime_wasi::p3::add_to_linker(&mut linker).map_err(|err| err.to_string())?;
        wasmtime_wasi_http::p3::add_to_linker(&mut linker).map_err(|err| err.to_string())?;
        bindings::KernelModule::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
            .map_err(|err| err.to_string())?;
        let tracker = Arc::new(std::sync::Mutex::new(None));
        let onion_hops = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let mut store = Store::new(
            &self.engine,
            HostState::new(
                bus,
                bundle_ctx.clone(),
                listener_index,
                tracker.clone(),
                onion_hops.clone(),
            ),
        );
        store.task_group_hook(TaskGroupTracker {
            current: tracker,
            onion_hops,
        });
        let instance = linker
            .instantiate_async(&mut store, component)
            .await
            .map_err(|err| err.to_string())?;
        Ok((store, instance))
    }
}
