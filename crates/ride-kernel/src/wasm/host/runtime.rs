//! The Wasmtime 52 WASIp3 Component Model runtime: engine, `.cwasm` cache,
//! host extensions, unknown-import trap stubs, and single `start` export resolution.

use super::*;
use std::sync::RwLock;

/// The Wasmtime 52 WASIp3 Component Model runtime that loads declarative
/// `ride:kernel/module-guest@0.1.2` components.
#[derive(Clone)]
pub struct WasmRuntime {
    engine: Engine,
    cache_dir: std::path::PathBuf,
    component_cache: Arc<std::sync::Mutex<HashMap<u64, Component>>>,
    extensions: Vec<Arc<dyn HostExtension>>,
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
        config.epoch_interruption(true);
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
            extensions: Vec::new(),
        })
    }

    pub fn with_extension(mut self, extension: Arc<dyn HostExtension>) -> Self {
        self.extensions.push(extension);
        self
    }

    pub fn with_extensions(
        mut self,
        extensions: impl IntoIterator<Item = Arc<dyn HostExtension>>,
    ) -> Self {
        self.extensions.extend(extensions);
        self
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    pub fn extensions(&self) -> &[Arc<dyn HostExtension>] {
        &self.extensions
    }

    /// Compiles (or reuses) a component and extracts its `module-guest::start`
    /// export plus exported interface names. No Wasm executes here.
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
        let start_index = component
            .get_export_index(None, MODULE_GUEST_IFACE)
            .and_then(|iface| component.get_export_index(Some(&iface), "start"))
            .ok_or_else(|| {
                format!(
                    "module `{}` does not export `{MODULE_GUEST_IFACE}#start`",
                    manifest.id
                )
            })?;
        let exported_ifaces = component
            .component_type()
            .exports(&self.engine)
            .map(|(name, _)| name.to_string())
            .collect();
        Ok(WasmModule {
            runtime: self.clone(),
            component,
            manifest,
            bundle_ctx,
            start_index,
            exported_ifaces,
            active_subs: Arc::new(RwLock::new(HashMap::new())),
            draining: Arc::new(AtomicBool::new(false)),
            active_deliveries: Arc::new(AtomicUsize::new(0)),
            retired: Arc::new(tokio::sync::Notify::new()),
            teardown_flag: Arc::new(AtomicBool::new(false)),
            teardown_notify: Arc::new(tokio::sync::Notify::new()),
            finished: Arc::new(AtomicBool::new(false)),
            finished_notify: Arc::new(tokio::sync::Notify::new()),
            start_result: Arc::new(std::sync::Mutex::new(None)),
            actor: std::sync::Mutex::new(None),
        })
    }

    fn cwasm_path(&self, hash: u64) -> std::path::PathBuf {
        self.cache_dir.join(format!(
            "ride-wasm-v52-{}-{hash:016x}.cwasm",
            cwasm_arch_tag()
        ))
    }

    fn compile_component(&self, raw: &[u8], hash: u64) -> Result<Component, String> {
        let should_cache =
            cfg!(any(target_os = "ios", target_os = "android")) || raw.len() > 256 * 1024;
        let cwasm_path = self.cwasm_path(hash);
        // SAFETY: cache file lives inside our dedicated cache dir and is keyed by content hash.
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
                // SAFETY: `precompiled` was just compiled by this engine on identical config.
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
        channels: Option<Arc<ActorChannels>>,
    ) -> Result<(Store<HostState>, Instance), String> {
        let mut linker = Linker::<HostState>::new(&self.engine);
        wasmtime_wasi::p3::add_to_linker(&mut linker).map_err(|err| err.to_string())?;
        wasmtime_wasi_http::p3::add_to_linker(&mut linker).map_err(|err| err.to_string())?;
        bindings::RideModule::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
            .map_err(|err| err.to_string())?;
        for ext in &self.extensions {
            ext.add_to_linker(&mut linker)
                .map_err(|err| format!("host extension `{}` failed: {err}", ext.name()))?;
        }
        linker
            .define_unknown_imports_as_traps(component)
            .map_err(|err| err.to_string())?;
        let ext_names = self
            .extensions
            .iter()
            .map(|ext| ext.name().to_string())
            .collect();
        let mut state = HostState::new(
            bus,
            bundle_ctx.clone(),
            module_manifest,
            ext_names,
            channels,
        );
        for ext in &self.extensions {
            ext.on_store_init(&mut state);
        }
        let mut store = Store::new(&self.engine, state);
        store.limiter(|s| &mut s.limits);
        store.set_epoch_deadline(1);
        store.epoch_deadline_async_yield_and_update(1);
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
        assert!(
            cwasm_path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("ride-wasm-v52-")),
            "expected v52 cwasm cache filename, got {}",
            cwasm_path.display()
        );
        assert!(cwasm_path.is_file(), "expected cwasm cache file on disk");

        let second = runtime
            .compile_component(padded.as_bytes(), hash)
            .expect("cached deserialize succeeds");
        drop(second);

        std::fs::write(&cwasm_path, b"corrupt-cwasm").expect("corrupt write");
        let third = runtime
            .compile_component(padded.as_bytes(), hash)
            .expect("corrupt cache falls back and rewrites");
        drop(third);
        assert!(cwasm_path.is_file());
    }
}
