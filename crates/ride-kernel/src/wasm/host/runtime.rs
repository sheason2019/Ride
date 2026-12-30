//! The Wasmtime 52 WASIp3 Component Model runtime: engine, persistent `.cwasm`
//! cache, shared `Linker` / `InstancePre` cache, single epoch ticker, host
//! extensions, unknown-import trap stubs, and single `start` export resolution.

use super::*;
use crate::foundation::sha256_hex;
use crate::zenoh_proto::wasm_executor;
use std::collections::HashSet;
use std::sync::{OnceLock, RwLock};
use wasmtime::component::InstancePre;

const CWASM_ENGINE_PREFIX: &str = "ride-wasm-v52-";

pub(crate) fn cwasm_file_prefix() -> String {
    format!("{CWASM_ENGINE_PREFIX}{}-", cwasm_arch_tag())
}

struct EpochTicker {
    handle: OnceLock<tokio::task::AbortHandle>,
}

impl EpochTicker {
    fn new() -> Self {
        Self {
            handle: OnceLock::new(),
        }
    }

    fn ensure_started(&self, engine: &Engine) {
        self.handle.get_or_init(|| {
            let engine = engine.clone();
            wasm_executor()
                .spawn(async move {
                    let mut interval = tokio::time::interval(std::time::Duration::from_millis(25));
                    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    loop {
                        interval.tick().await;
                        engine.increment_epoch();
                    }
                })
                .abort_handle()
        });
    }
}

impl Drop for EpochTicker {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.get() {
            handle.abort();
        }
    }
}

/// The Wasmtime 52 WASIp3 Component Model runtime that loads declarative
/// `ride:kernel/module-guest@0.1.2` components.
#[derive(Clone)]
pub struct WasmRuntime {
    engine: Engine,
    cache_dir: std::path::PathBuf,
    component_cache: Arc<RwLock<HashMap<String, Component>>>,
    compile_locks: Arc<std::sync::Mutex<HashMap<String, Arc<std::sync::Mutex<()>>>>>,
    base_linker: Arc<OnceLock<Result<Linker<HostState>, String>>>,
    instance_pre_cache: Arc<RwLock<HashMap<String, InstancePre<HostState>>>>,
    epoch_ticker: Arc<EpochTicker>,
    extensions: Vec<Arc<dyn HostExtension>>,
}

impl Default for WasmRuntime {
    fn default() -> Self {
        Self::new().expect("default wasmtime WASIp3 engine builds")
    }
}

fn default_cache_dir() -> std::path::PathBuf {
    crate::host::RidePaths::default().cwasm_cache()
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
        config.parallel_compilation(true);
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
            compile_locks: Arc::default(),
            base_linker: Arc::new(OnceLock::new()),
            instance_pre_cache: Arc::default(),
            epoch_ticker: Arc::new(EpochTicker::new()),
            extensions: Vec::new(),
        })
    }

    /// Returns a runtime sharing the same `Engine` and in-memory component cache
    /// while storing persistent `.cwasm` artifacts under `cache_dir`.
    pub fn with_cache_dir_override(mut self, cache_dir: std::path::PathBuf) -> Self {
        self.cache_dir = cache_dir;
        self
    }

    pub fn with_extension(mut self, extension: Arc<dyn HostExtension>) -> Self {
        self.extensions.push(extension);
        self.base_linker = Arc::new(OnceLock::new());
        self.instance_pre_cache = Arc::default();
        self
    }

    pub fn with_extensions(
        mut self,
        extensions: impl IntoIterator<Item = Arc<dyn HostExtension>>,
    ) -> Self {
        let before = self.extensions.len();
        self.extensions.extend(extensions);
        if self.extensions.len() != before {
            self.base_linker = Arc::new(OnceLock::new());
            self.instance_pre_cache = Arc::default();
        }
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
        module_ctx: ModuleContext,
        bytes: impl AsRef<[u8]>,
    ) -> Result<WasmModule, String> {
        let raw = bytes.as_ref();
        let key = sha256_hex(raw);
        self.prepare_module_cached(manifest, module_ctx, &key, || Ok(raw.to_vec()))
    }

    /// Compiles (or reuses from memory / `.cwasm` disk cache) a component keyed by
    /// its SHA-256 content digest `cache_key`, invoking `load_bytes` only on a cache
    /// miss (or when `cache_key` is not a valid SHA-256 hex digest).
    pub fn prepare_module_cached<F>(
        &self,
        manifest: ModuleManifest,
        mut module_ctx: ModuleContext,
        cache_key: &str,
        load_bytes: F,
    ) -> Result<WasmModule, String>
    where
        F: FnOnce() -> Result<Vec<u8>, String>,
    {
        if module_ctx.asyncapi.is_none() {
            module_ctx.asyncapi = manifest.compiled_asyncapi();
        }
        let (verified_key, component) = if crate::foundation::is_valid_sha256_hex(cache_key) {
            let comp = self.load_or_compile_component(cache_key, load_bytes)?;
            (cache_key.to_string(), comp)
        } else {
            let raw = load_bytes()?;
            let key = sha256_hex(&raw);
            let comp = self.load_or_compile_component(&key, || Ok(raw))?;
            (key, comp)
        };
        if let Some((removed_iface, _)) = component
            .component_type()
            .imports(&self.engine)
            .find(|(name, _)| is_removed_host_interface(name))
        {
            return Err(format!(
                "module `{}` imports removed host interface `{removed_iface}` (SQLite now runs embedded inside guest wasm modules; rebuild or upgrade this module package)",
                manifest.id
            ));
        }
        let start_index = component
            .get_export_index(None, MODULE_GUEST_IFACE)
            .and_then(|iface| component.get_export_index(Some(&iface), "start"));
        let handles_http = component
            .get_export_index(None, "wasi:http/handler@0.3.0")
            .and_then(|iface| component.get_export_index(Some(&iface), "handle"))
            .is_some();
        if start_index.is_none() && !handles_http {
            return Err(format!(
                "module `{}` does not export `{MODULE_GUEST_IFACE}#start` or `wasi:http/handler@0.3.0`",
                manifest.id
            ));
        }
        let exported_ifaces = component
            .component_type()
            .exports(&self.engine)
            .map(|(name, _)| name.to_string())
            .collect();
        // Pre-warm the linker cache on this worker thread; link errors still surface at instantiate().
        let _ = self.instance_pre(&verified_key, &component);
        Ok(WasmModule {
            runtime: self.clone(),
            cache_key: verified_key,
            component,
            manifest,
            module_ctx,
            start_index,
            handles_http,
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
            telemetry: Arc::new(ModuleTelemetry::new()),
        })
    }

    fn cwasm_path(&self, cache_key: &str) -> Option<std::path::PathBuf> {
        crate::foundation::is_valid_sha256_hex(cache_key).then(|| {
            self.cache_dir
                .join(format!("{}{cache_key}.cwasm", cwasm_file_prefix()))
        })
    }

    /// Removes stale, legacy-engine, wrong-arch, and orphaned temporary `.cwasm`
    /// files under `self.cache_dir`, leaving active digests and any digest with
    /// an in-flight compile lock untouched. Does not purge the shared in-memory
    /// `component_cache` because cloned runtimes may override `cache_dir`.
    pub fn prune_cwasm_cache(&self, keep_digests: &HashSet<String>) -> usize {
        let Ok(entries) = std::fs::read_dir(&self.cache_dir) else {
            return 0;
        };
        let prefix = cwasm_file_prefix();
        let is_compiling = |digest: &str| {
            let locks = self.compile_locks.lock().unwrap_or_else(|e| e.into_inner());
            locks
                .get(digest)
                .is_some_and(|mutex| mutex.try_lock().is_err())
        };
        let mut removed = 0usize;
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if !entry.file_type().is_ok_and(|ft| ft.is_file()) {
                continue;
            }
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if !name.starts_with("ride-wasm-") {
                continue;
            }
            let keep = if let Some(digest) = name
                .strip_prefix(&prefix)
                .and_then(|s| s.strip_suffix(".cwasm"))
            {
                crate::foundation::is_valid_sha256_hex(digest)
                    && (keep_digests.contains(digest) || is_compiling(digest))
            } else if name.ends_with(".cwasm") {
                false
            } else if let Some((head, _)) = name.split_once(".tmp-") {
                head.strip_prefix(&prefix).is_some_and(is_compiling)
            } else {
                true
            };
            if !keep && std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        removed
    }

    fn load_or_compile_component<F>(
        &self,
        cache_key: &str,
        load_bytes: F,
    ) -> Result<Component, String>
    where
        F: FnOnce() -> Result<Vec<u8>, String>,
    {
        if let Some(comp) = self
            .component_cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(cache_key)
            .cloned()
        {
            return Ok(comp);
        }
        let key_lock = {
            let mut locks = self.compile_locks.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(locks.entry(cache_key.to_string()).or_default())
        };
        let _guard = key_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(comp) = self
            .component_cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(cache_key)
            .cloned()
        {
            return Ok(comp);
        }
        let comp = self.compile_component(cache_key, load_bytes)?;
        {
            let mut cache = self
                .component_cache
                .write()
                .unwrap_or_else(|e| e.into_inner());
            if cache.len() >= 64
                && let Some(evict_key) = cache.keys().find(|k| *k != cache_key).cloned()
            {
                cache.remove(&evict_key);
                self.instance_pre_cache
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&evict_key);
                self.compile_locks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&evict_key);
            }
            cache.insert(cache_key.to_string(), comp.clone());
        }
        Ok(comp)
    }

    fn compile_component<F>(&self, cache_key: &str, load_bytes: F) -> Result<Component, String>
    where
        F: FnOnce() -> Result<Vec<u8>, String>,
    {
        let cwasm_path = self.cwasm_path(cache_key);
        if let Some(path) = cwasm_path.as_deref() {
            // SAFETY: cache file lives inside our dedicated cache dir and is keyed by sha256 digest.
            let cached = path
                .is_file()
                .then(|| unsafe { Component::deserialize_file(&self.engine, path) });
            if let Some(Ok(comp)) = cached {
                return Ok(comp);
            }
            if matches!(cached, Some(Err(_))) {
                let _ = std::fs::remove_file(path);
            }
        }
        let raw = load_bytes()?;
        let actual = sha256_hex(&raw);
        if actual != cache_key {
            return Err(format!(
                "wasm sha256 mismatch: expected `{cache_key}`, got `{actual}`"
            ));
        }
        let should_cache =
            cfg!(any(target_os = "ios", target_os = "android")) || raw.len() > 256 * 1024;
        if should_cache
            && let Some(path) = cwasm_path.as_deref()
            && let Ok(precompiled) = self.engine.precompile_component(&raw)
        {
            let _ = std::fs::create_dir_all(&self.cache_dir);
            let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
            if std::fs::write(&tmp, &precompiled).is_ok() && std::fs::rename(&tmp, path).is_ok() {
                // SAFETY: `precompiled` was just compiled by this engine on identical config.
                if let Ok(comp) = unsafe { Component::deserialize_file(&self.engine, path) } {
                    return Ok(comp);
                }
                let _ = std::fs::remove_file(path);
            }
            let _ = std::fs::remove_file(&tmp);
        }
        Component::new(&self.engine, &raw).map_err(|err| err.to_string())
    }

    fn base_linker(&self) -> Result<&Linker<HostState>, String> {
        self.base_linker
            .get_or_init(|| {
                let mut linker = Linker::<HostState>::new(&self.engine);
                wasmtime_wasi::p3::cli::add_to_linker(&mut linker)
                    .map_err(|err| err.to_string())?;
                wasmtime_wasi::p3::clocks::add_to_linker(&mut linker)
                    .map_err(|err| err.to_string())?;
                fs_gate::add_to_linker(&mut linker).map_err(|err| err.to_string())?;
                wasmtime_wasi::p3::random::add_to_linker(&mut linker)
                    .map_err(|err| err.to_string())?;
                wasmtime_wasi::p3::sockets::add_to_linker(&mut linker)
                    .map_err(|err| err.to_string())?;
                wasmtime_wasi_http::p3::add_to_linker(&mut linker)
                    .map_err(|err| err.to_string())?;
                bindings::RideModule::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
                    .map_err(|err| err.to_string())?;
                for ext in &self.extensions {
                    ext.add_to_linker(&mut linker)
                        .map_err(|err| format!("host extension `{}` failed: {err}", ext.name()))?;
                }
                Ok(linker)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    fn instance_pre(
        &self,
        cache_key: &str,
        component: &Component,
    ) -> Result<InstancePre<HostState>, String> {
        if let Some(pre) = self
            .instance_pre_cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(cache_key)
            .cloned()
        {
            return Ok(pre);
        }
        let mut linker = self.base_linker()?.clone();
        linker
            .define_unknown_imports_as_traps(component)
            .map_err(|err| err.to_string())?;
        let pre = linker
            .instantiate_pre(component)
            .map_err(|err| err.to_string())?;
        self.instance_pre_cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(cache_key.to_string(), pre.clone());
        Ok(pre)
    }

    pub(super) async fn instantiate(
        &self,
        cache_key: &str,
        component: &Component,
        bus: Bus,
        module_ctx: &ModuleContext,
        module_manifest: ModuleManifest,
        channels: Arc<ActorChannels>,
    ) -> Result<(Store<HostState>, Instance), String> {
        self.epoch_ticker.ensure_started(&self.engine);
        let pre = self.instance_pre(cache_key, component)?;
        let ext_names = self
            .extensions
            .iter()
            .map(|ext| ext.name().to_string())
            .collect();
        let mut state = HostState::new(
            bus,
            module_ctx.clone(),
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
        let instance = pre
            .instantiate_async(&mut store)
            .await
            .map_err(|err| err.to_string())?;
        Ok((store, instance))
    }
}

fn is_removed_host_interface(name: &str) -> bool {
    name == "ride:kernel/sqlite" || name.starts_with("ride:kernel/sqlite@")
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
        let key = sha256_hex(padded.as_bytes());
        let first = runtime
            .compile_component(&key, || Ok(padded.as_bytes().to_vec()))
            .expect("initial compile writes cwasm");
        drop(first);
        let cwasm_path = runtime.cwasm_path(&key).expect("valid sha256 cwasm path");
        assert!(
            cwasm_path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("ride-wasm-v52-")),
            "expected v52 cwasm cache filename, got {}",
            cwasm_path.display()
        );
        assert!(cwasm_path.is_file(), "expected cwasm cache file on disk");

        // Cache hit must not invoke `load_bytes`.
        let second = runtime
            .compile_component(&key, || Err("should not read wasm on cwasm hit".into()))
            .expect("cached deserialize succeeds without reading wasm");
        drop(second);

        std::fs::write(&cwasm_path, b"corrupt-cwasm").expect("corrupt write");
        let third = runtime
            .compile_component(&key, || Ok(padded.as_bytes().to_vec()))
            .expect("corrupt cache falls back and rewrites");
        drop(third);
        assert!(cwasm_path.is_file());
    }

    #[test]
    fn concurrent_load_deduplicates_same_key_and_caches_instance_pre() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = WasmRuntime::with_cache_dir(dir.path().to_path_buf()).expect("runtime");
        let wat = b"(component)".to_vec();
        let key = sha256_hex(&wat);
        let loads = Arc::new(AtomicUsize::new(0));
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    let rt = runtime.clone();
                    let key = key.clone();
                    let wat = wat.clone();
                    let loads = Arc::clone(&loads);
                    scope.spawn(move || {
                        rt.load_or_compile_component(&key, || {
                            loads.fetch_add(1, Ordering::AcqRel);
                            Ok(wat)
                        })
                        .expect("compile succeeds")
                    })
                })
                .collect();
            for h in handles {
                let comp = h.join().expect("thread joined");
                let _ = runtime
                    .instance_pre(&key, &comp)
                    .expect("instance_pre caches");
            }
        });
        assert_eq!(loads.load(Ordering::Acquire), 1);
        assert_eq!(
            runtime
                .instance_pre_cache
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .len(),
            1
        );
    }

    #[test]
    fn invalid_cache_key_hashes_bytes_without_cross_module_collision() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = WasmRuntime::with_cache_dir(dir.path().to_path_buf()).expect("runtime");
        let wat_a = b"(component (core module))".to_vec();
        let wat_b = b"(component (core module) (core module))".to_vec();
        assert_ne!(sha256_hex(&wat_a), sha256_hex(&wat_b));

        for (id, bytes) in [("local/a", wat_a.clone()), ("local/b", wat_b.clone())] {
            let ctx = ModuleContext::new(
                id,
                dir.path().to_path_buf(),
                crate::permissions::PermissionGrants::default(),
            );
            // Expect missing `start` export error *after* compiling/caching under content SHA-256.
            let err = runtime
                .prepare_module_cached(ModuleManifest::new(id), ctx, "", move || Ok(bytes))
                .err()
                .expect("minimal component lacks start export");
            assert!(err.contains("does not export"), "{err}");
        }
        let cached = runtime
            .component_cache
            .read()
            .unwrap_or_else(|e| e.into_inner());
        assert_eq!(cached.len(), 2);
        assert!(cached.contains_key(&sha256_hex(&wat_a)));
        assert!(cached.contains_key(&sha256_hex(&wat_b)));
        assert!(!cached.contains_key(""));
        let pre_a = runtime
            .instance_pre(&sha256_hex(&wat_a), &cached[&sha256_hex(&wat_a)])
            .expect("pre a");
        let pre_b = runtime
            .instance_pre(&sha256_hex(&wat_b), &cached[&sha256_hex(&wat_b)])
            .expect("pre b");
        drop((pre_a, pre_b));
        assert_eq!(
            runtime
                .instance_pre_cache
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .len(),
            2
        );
    }

    #[test]
    fn mismatched_bytes_on_cold_miss_are_rejected_without_poisoning_cache() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = WasmRuntime::with_cache_dir(dir.path().to_path_buf()).expect("runtime");
        let expected_key = sha256_hex(b"expected-wasm-bytes");
        let actual_bytes = format!("(component)\n{}", ";; pad\n".repeat(45_000)).into_bytes();

        let err = runtime
            .load_or_compile_component(&expected_key, || Ok(actual_bytes))
            .expect_err("sha256 mismatch must fail");
        assert!(err.contains("sha256 mismatch"), "{err}");
        assert!(
            !runtime
                .cwasm_path(&expected_key)
                .expect("valid sha256")
                .exists(),
            "poisoned cwasm file must not be written"
        );
        assert!(
            runtime
                .component_cache
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty(),
            "mismatched component must not enter component_cache"
        );
    }

    #[test]
    fn prune_cwasm_cache_removes_stale_and_legacy_files_while_keeping_active_and_locked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = WasmRuntime::with_cache_dir(dir.path().to_path_buf()).expect("runtime");
        let active_digest = sha256_hex(b"active-module");
        let stale_digest = sha256_hex(b"stale-module");
        let locked_digest = sha256_hex(b"locked-module");

        let active_path = runtime.cwasm_path(&active_digest).unwrap();
        let active_tmp = active_path.with_extension("tmp-crashed");
        let stale_path = runtime.cwasm_path(&stale_digest).unwrap();
        let locked_path = runtime.cwasm_path(&locked_digest).unwrap();
        let locked_tmp = locked_path.with_extension("tmp-in-flight");
        let stale_tmp = stale_path.with_extension("tmp-orphan");
        let legacy_path = dir
            .path()
            .join(format!("ride-wasm-v51-native-{stale_digest}.cwasm"));
        let other_arch = dir
            .path()
            .join(format!("ride-wasm-v52-otherarch-{active_digest}.cwasm"));
        let unrelated = dir.path().join("notes.txt");

        for p in [
            &active_path,
            &active_tmp,
            &stale_path,
            &locked_path,
            &locked_tmp,
            &stale_tmp,
            &legacy_path,
            &other_arch,
            &unrelated,
        ] {
            std::fs::write(p, b"data").unwrap();
        }

        let lock_arc = {
            let mut locks = runtime.compile_locks.lock().unwrap();
            Arc::clone(locks.entry(locked_digest.clone()).or_default())
        };
        let _held = lock_arc.lock().unwrap();

        let keep = HashSet::from([active_digest]);
        let removed = runtime.prune_cwasm_cache(&keep);
        assert_eq!(removed, 5);
        assert!(active_path.is_file());
        assert!(locked_path.is_file());
        assert!(locked_tmp.is_file());
        assert!(unrelated.is_file());
        assert!(!active_tmp.exists());
        assert!(!stale_path.exists());
        assert!(!stale_tmp.exists());
        assert!(!legacy_path.exists());
        assert!(!other_arch.exists());
    }

    #[test]
    fn prepare_module_rejects_removed_host_sqlite_interface() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = WasmRuntime::with_cache_dir(dir.path().to_path_buf()).expect("runtime");
        let wat = r#"
            (component
                (import "ride:kernel/sqlite@0.1.2" (instance))
                (core module $m)
                (core instance $i (instantiate $m))
            )
        "#;
        let manifest = ModuleManifest::new("local/legacy-sqlite");
        let ctx = ModuleContext::new(
            "local/legacy-sqlite",
            dir.path().to_path_buf(),
            crate::wasm::PermissionGrants::default(),
        );
        let err = match runtime.prepare_module(manifest, ctx, wat.as_bytes()) {
            Ok(_) => panic!("removed host sqlite import must fail fast"),
            Err(err) => err,
        };
        assert!(
            err.contains("ride:kernel/sqlite@0.1.2") && err.contains("removed host interface"),
            "unexpected error: {err}"
        );
    }
}
