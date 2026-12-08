//! The Wasmtime 51 WASIp3 Component Model runtime: the engine, the component
//! cache that keeps a 12 MB component from being compiled twice, and the one
//! real `instantiate` a module's first request reaches.
//!
//! A [`WasmRuntime`] is compiled from bytes and remembers the manifest and
//! bundle context it will be instantiated with; nothing runs here. The
//! per-instance actor loop is [`super::actor`].

use super::*;

/// The Wasmtime 51 WASIp3 Component Model runtime that loads declarative
/// `ride:kernel/module@0.1.0` components.
#[derive(Clone)]
pub struct WasmRuntime {
    engine: Engine,
    cache_dir: std::path::PathBuf,
    component_cache: Arc<std::sync::Mutex<std::collections::HashMap<u64, Component>>>,
}

impl Default for WasmRuntime {
    fn default() -> Self {
        Self::new().expect("default wasmtime WASIp3 engine builds")
    }
}

fn default_cache_dir() -> std::path::PathBuf {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        crate::host::RidePaths::default().root().join("cwasm-cache")
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        std::env::temp_dir()
    }
}

fn cwasm_arch_tag() -> &'static str {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        #[cfg(target_pointer_width = "64")]
        {
            "pulley64"
        }
        #[cfg(target_pointer_width = "32")]
        {
            "pulley32"
        }
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        "native"
    }
}

impl WasmRuntime {
    pub fn new() -> Result<Self, String> {
        Self::with_cache_dir(default_cache_dir())
    }

    pub fn with_cache_dir(cache_dir: std::path::PathBuf) -> Result<Self, String> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.wasm_component_model_async(true);
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            config
                .target(cwasm_arch_tag())
                .map_err(|err| err.to_string())?;
            config.signals_based_traps(false);
        }
        let engine = Engine::new(&config).map_err(|err| err.to_string())?;
        Ok(Self {
            engine,
            cache_dir,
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

    fn cwasm_path(&self, hash: u64) -> std::path::PathBuf {
        self.cache_dir.join(format!(
            "ride-wasm-v51-{}-{hash:016x}.cwasm",
            cwasm_arch_tag()
        ))
    }

    /// Compiles `raw`, reusing the on-disk cwasm cache for anything big
    /// enough that compiling it again would be felt (and always on mobile
    /// Pulley targets). A cache file that no longer loads is removed and
    /// ignored: `deserialize_file` fails on a cwasm this engine cannot run.
    fn compile_component(&self, raw: &[u8], hash: u64) -> Result<Component, String> {
        let should_cache =
            cfg!(any(target_os = "ios", target_os = "android")) || raw.len() > 256 * 1024;
        let cwasm_path = self.cwasm_path(hash);
        // SAFETY: the file is this crate's own compile cache, named by the
        // hash of the bytes it was made from.
        let cached = (should_cache && cwasm_path.is_file())
            .then(|| unsafe { Component::deserialize_file(&self.engine, &cwasm_path) });
        if let Some(Ok(comp)) = cached {
            return Ok(comp);
        }
        if matches!(cached, Some(Err(_))) {
            let _ = std::fs::remove_file(&cwasm_path);
        }
        if should_cache && let Ok(precompiled) = self.engine.precompile_component(raw) {
            let _ = std::fs::create_dir_all(&self.cache_dir);
            let tmp = cwasm_path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
            if std::fs::write(&tmp, &precompiled).is_ok()
                && std::fs::rename(&tmp, &cwasm_path).is_ok()
            {
                // SAFETY: `precompiled` was just produced by `self.engine.precompile_component`
                // on the same engine configuration and atomically moved to `cwasm_path`.
                if let Ok(comp) = unsafe { Component::deserialize_file(&self.engine, &cwasm_path) }
                {
                    return Ok(comp);
                }
                let _ = std::fs::remove_file(&cwasm_path);
            }
            let _ = std::fs::remove_file(&tmp);
        }
        Component::new(&self.engine, raw).map_err(|err| err.to_string())
    }

    pub(super) async fn instantiate(
        &self,
        component: &Component,
        bus: Bus,
        bundle_ctx: &BundleContext,
        module_manifest: ModuleManifest,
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
                module_manifest,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cwasm_precompile_cache_roundtrips_and_recovers_from_corruption() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = WasmRuntime::with_cache_dir(dir.path().to_path_buf()).expect("runtime");
        let padded = format!("(component)\n{}", ";; pad\n".repeat(45_000));
        assert!(padded.len() > 256 * 1024);
        let hash = 0xfeed_cafe_u64;
        let first = runtime
            .compile_component(padded.as_bytes(), hash)
            .expect("initial compile writes cwasm");
        drop(first);
        let cwasm_path = runtime.cwasm_path(hash);
        assert!(cwasm_path.is_file(), "expected cwasm cache file on disk");

        // Second call hits deserialize_file.
        let second = runtime
            .compile_component(padded.as_bytes(), hash)
            .expect("cached deserialize succeeds");
        drop(second);

        // Corrupt cache is removed and recompiled cleanly.
        std::fs::write(&cwasm_path, b"corrupt-cwasm").expect("corrupt write");
        let third = runtime
            .compile_component(padded.as_bytes(), hash)
            .expect("corrupt cache falls back and rewrites");
        drop(third);
        assert!(cwasm_path.is_file());
    }
}
