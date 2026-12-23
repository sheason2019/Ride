//! `ride:tauri@0.1.2` WIT host extension and live GUI route/slot registry.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ride_kernel::SyncedModule;
use ride_kernel::wasm::{HostExtension, HostState};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use wasmtime::component::{HasSelf, Linker};

pub mod bindings {
    wasmtime::component::bindgen!({
        path: "wit",
        world: "tauri-host",
    });
}

use bindings::ride::tauri::types as wit_types;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TauriUiPlacement {
    Sidebar,
    SettingsTab,
    Hidden,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TauriUiRouteDto {
    pub path: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_i18n: Option<BTreeMap<String, String>>,
    pub placement: TauriUiPlacement,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub order: u32,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TauriUiManifestDto {
    pub assets: String,
    pub entry: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
    pub routes: Vec<TauriUiRouteDto>,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TauriUiModuleDto {
    pub id: String,
    pub storage_key: String,
    pub version: String,
    #[serde(default)]
    pub provides: Vec<String>,
    pub ui: TauriUiManifestDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_dir: Option<PathBuf>,
}

#[derive(Clone)]
struct RegisteredModuleUi {
    instance_id: u64,
    id: String,
    assets_prefix: String,
    entry: String,
    remote_url: Option<String>,
    routes: Vec<TauriUiRouteDto>,
}

#[derive(Default)]
struct RegistryInner {
    by_instance: BTreeMap<u64, RegisteredModuleUi>,
}

pub struct TauriRouteRegistry {
    next_id: AtomicU64,
    inner: Mutex<RegistryInner>,
    gen_tx: watch::Sender<u64>,
}

impl Default for TauriRouteRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl TauriRouteRegistry {
    pub fn new() -> Self {
        let (gen_tx, _) = watch::channel(0);
        Self {
            next_id: AtomicU64::new(1),
            inner: Mutex::new(RegistryInner::default()),
            gen_tx,
        }
    }

    pub fn watch(&self) -> watch::Receiver<u64> {
        self.gen_tx.subscribe()
    }

    fn bump(&self) {
        self.gen_tx.send_modify(|v| *v = v.wrapping_add(1));
    }

    pub(crate) fn alloc_instance(&self, id: String, assets_prefix: String) -> u64 {
        let inst = self.next_id.fetch_add(1, Ordering::Relaxed);
        let prefix = assets_prefix.trim_end_matches('/');
        let default_entry = if prefix.is_empty() {
            "index.html".to_string()
        } else {
            format!("{prefix}/index.html")
        };
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.by_instance.insert(
            inst,
            RegisteredModuleUi {
                instance_id: inst,
                id,
                assets_prefix,
                entry: default_entry,
                remote_url: None,
                routes: Vec::new(),
            },
        );
        inst
    }

    fn remove_instance(&self, instance_id: u64) {
        let had = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .by_instance
                .remove(&instance_id)
                .is_some_and(|e| !e.routes.is_empty())
        };
        if had {
            self.bump();
        }
    }

    pub(crate) fn set_web_source(
        &self,
        instance_id: u64,
        source: wit_types::WebSource,
    ) -> Result<(), String> {
        enum ResolvedSource {
            Static(String),
            Remote(String),
        }
        let resolved = match source {
            wit_types::WebSource::Static(rel) => ResolvedSource::Static(normalize_rel_path(&rel)?),
            wit_types::WebSource::Remote(url) => {
                ResolvedSource::Remote(validate_remote_web_url(&url)?)
            }
        };
        let notify = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let rec = guard
                .by_instance
                .get_mut(&instance_id)
                .ok_or_else(|| "module instance is no longer active".to_string())?;
            match resolved {
                ResolvedSource::Static(entry_rel) => {
                    let prefix = rec.assets_prefix.trim_end_matches('/');
                    rec.entry = if prefix.is_empty() || entry_rel.starts_with(&format!("{prefix}/"))
                    {
                        entry_rel
                    } else {
                        format!("{prefix}/{entry_rel}")
                    };
                    rec.remote_url = None;
                }
                ResolvedSource::Remote(url) => {
                    rec.entry = String::new();
                    rec.remote_url = Some(url);
                }
            }
            !rec.routes.is_empty()
        };
        if notify {
            self.bump();
        }
        Ok(())
    }

    pub(crate) fn register_route(
        &self,
        instance_id: u64,
        spec: wit_types::RouteSpec,
    ) -> Result<(), String> {
        validate_route_path(&spec.path)?;
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let rec = guard
                .by_instance
                .get_mut(&instance_id)
                .ok_or_else(|| "module instance is no longer active".to_string())?;
            let title_i18n = (!spec.title_i18n.is_empty()).then_some(spec.title_i18n);
            let placement = match spec.placement {
                wit_types::RoutePlacement::Sidebar => TauriUiPlacement::Sidebar,
                wit_types::RoutePlacement::SettingsTab => TauriUiPlacement::SettingsTab,
                wit_types::RoutePlacement::Hidden => TauriUiPlacement::Hidden,
            };
            rec.routes.retain(|r| r.path != spec.path);
            rec.routes.push(TauriUiRouteDto {
                path: spec.path,
                title: spec.title,
                title_i18n,
                placement,
                icon: spec.icon,
                order: spec.order,
                is_default: spec.is_default,
            });
        }
        self.bump();
        Ok(())
    }

    /// Joins live `ride:tauri@0.1.2` registrations with synchronized peer modules.
    /// When multiple instances overlap briefly during hot-swap, the newest `instance_id`
    /// wins for a canonical module `id`.
    pub fn collect_ui_modules(&self, synced: &[SyncedModule]) -> Vec<TauriUiModuleDto> {
        let regs: Vec<RegisteredModuleUi> = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut latest: BTreeMap<&str, RegisteredModuleUi> = BTreeMap::new();
            for rec in guard.by_instance.values() {
                if rec.routes.is_empty() {
                    continue;
                }
                let key = rec.id.as_str();
                match latest.get(&key) {
                    Some(prev) if prev.instance_id >= rec.instance_id => {}
                    _ => {
                        latest.insert(key, rec.clone());
                    }
                }
            }
            latest.into_values().collect()
        };

        let mut out = Vec::new();
        for rec in regs {
            let Some(meta) = synced.iter().find(|m| m.id == rec.id) else {
                continue;
            };
            out.push(TauriUiModuleDto {
                id: rec.id,
                storage_key: meta.storage_key.clone(),
                version: meta.version.clone(),
                provides: meta.provides.clone(),
                ui: TauriUiManifestDto {
                    assets: rec.assets_prefix,
                    entry: rec.entry,
                    remote_url: rec.remote_url,
                    routes: rec.routes,
                    capabilities: meta.capabilities.clone(),
                },
                ui_sha256: meta.assets_sha256.clone(),
                cache_dir: meta.assets_dir.clone(),
            });
        }
        out
    }
}

/// Validates a remote HTTP(S) web UI URL registered via `web-source::remote`,
/// rejecting internal Tauri hosts so guest iframes never share origin with the host shell.
pub fn validate_remote_web_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("remote web URL must not be empty".to_string());
    }
    let parsed =
        url::Url::parse(trimmed).map_err(|err| format!("invalid remote web URL `{raw}`: {err}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "remote web URL `{raw}` must use http:// or https://"
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!("remote web URL `{raw}` must not embed credentials"));
    }
    if parsed.fragment().is_some() {
        return Err(format!(
            "remote web URL `{raw}` must not contain a fragment"
        ));
    }
    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| format!("remote web URL `{raw}` is missing a host"))?
        .to_ascii_lowercase();
    if matches!(
        host.as_str(),
        "tauri.localhost" | "ride-mod.localhost" | "asset.localhost" | "ipc.localhost"
    ) || host.ends_with(".tauri.localhost")
    {
        return Err(format!(
            "remote web URL `{raw}` cannot target internal Tauri host `{host}`"
        ));
    }
    let out = if parsed.path() == "/" && parsed.query().is_none() {
        parsed.as_str().trim_end_matches('/').to_string()
    } else {
        parsed.as_str().to_string()
    };
    Ok(out)
}

fn validate_route_path(path: &str) -> Result<(), String> {
    if !path.starts_with('/') || path.contains("..") {
        return Err(format!("invalid tauri route path `{path}`"));
    }
    Ok(())
}

fn normalize_rel_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().replace('\\', "/");
    let clean = trimmed.trim_start_matches("./").to_string();
    if clean.is_empty() || clean.starts_with('/') || clean.contains("..") || clean.contains('\0') {
        return Err(format!("invalid entry path `{raw}`"));
    }
    Ok(clean)
}

struct TauriScopeState {
    registry: Arc<TauriRouteRegistry>,
    instance_id: u64,
}

impl Drop for TauriScopeState {
    fn drop(&mut self) {
        self.registry.remove_instance(self.instance_id);
    }
}

pub struct TauriHostExtension {
    registry: Arc<TauriRouteRegistry>,
}

impl TauriHostExtension {
    pub fn new(registry: Arc<TauriRouteRegistry>) -> Self {
        Self { registry }
    }
}

impl HostExtension for TauriHostExtension {
    fn name(&self) -> &str {
        "ride:tauri@0.1.2"
    }

    fn on_store_init(&self, state: &mut HostState) {
        let id = state.module_manifest().id.clone();
        let assets = state.module_manifest().assets.clone().unwrap_or_default();
        let instance_id = self.registry.alloc_instance(id, assets);
        state.insert_extension_state(TauriScopeState {
            registry: Arc::clone(&self.registry),
            instance_id,
        });
    }

    fn add_to_linker(&self, linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
        bindings::TauriHost::add_to_linker::<HostState, HasSelf<HostState>>(linker, |s| s)
    }
}

impl bindings::ride::tauri::types::Host for HostState {}

impl bindings::ride::tauri::host::Host for HostState {
    fn set_web_source(&mut self, source: wit_types::WebSource) -> Result<(), String> {
        let scope = self
            .extension_state::<TauriScopeState>()
            .ok_or_else(|| "ride:tauri@0.1.2 state not initialized".to_string())?;
        Arc::clone(&scope.registry).set_web_source(scope.instance_id, source)
    }

    fn register_route(&mut self, spec: wit_types::RouteSpec) -> Result<(), String> {
        let scope = self
            .extension_state::<TauriScopeState>()
            .ok_or_else(|| "ride:tauri@0.1.2 state not initialized".to_string())?;
        Arc::clone(&scope.registry).register_route(scope.instance_id, spec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_synced(id: &str) -> SyncedModule {
        SyncedModule {
            id: id.into(),
            storage_key: ride_kernel::storage_key(id),
            version: "0.1.0".into(),
            provides: Vec::new(),
            wasm_sha256: "0".repeat(64),
            assets_sha256: None,
            assets_dir: None,
            capabilities: Vec::new(),
            sandbox_dir: PathBuf::new(),
        }
    }

    fn route_spec() -> wit_types::RouteSpec {
        wit_types::RouteSpec {
            path: "/demo".into(),
            title: "Demo".into(),
            title_i18n: BTreeMap::new(),
            placement: wit_types::RoutePlacement::Sidebar,
            icon: None,
            order: 1,
            is_default: false,
        }
    }

    #[test]
    fn set_web_source_supports_static_and_remote_web_sources() {
        let reg = TauriRouteRegistry::new();
        let static_inst = reg.alloc_instance("local/static-mod".into(), "ui".into());
        reg.set_web_source(
            static_inst,
            wit_types::WebSource::Static("index.html".into()),
        )
        .expect("static source sets");
        let mut static_spec = route_spec();
        static_spec.title_i18n.insert("zh".into(), "演示".into());
        reg.register_route(static_inst, static_spec)
            .expect("static route registers");

        let remote_inst = reg.alloc_instance("local/remote-mod".into(), String::new());
        reg.set_web_source(
            remote_inst,
            wit_types::WebSource::Remote("http://127.0.0.1:5173/".into()),
        )
        .expect("remote source sets");
        reg.register_route(remote_inst, route_spec())
            .expect("remote route registers");

        let synced = vec![
            sample_synced("local/static-mod"),
            sample_synced("local/remote-mod"),
        ];
        let collected = reg.collect_ui_modules(&synced);
        let static_dto = collected
            .iter()
            .find(|m| m.id == "local/static-mod")
            .expect("static dto");
        assert_eq!(static_dto.ui.entry, "ui/index.html");
        assert_eq!(static_dto.ui.remote_url, None);
        assert_eq!(
            static_dto.ui.routes[0]
                .title_i18n
                .as_ref()
                .and_then(|m| m.get("zh"))
                .map(String::as_str),
            Some("演示")
        );

        let remote_dto = collected
            .iter()
            .find(|m| m.id == "local/remote-mod")
            .expect("remote dto");
        assert_eq!(remote_dto.ui.entry, "");
        assert_eq!(
            remote_dto.ui.remote_url.as_deref(),
            Some("http://127.0.0.1:5173")
        );
        assert_eq!(remote_dto.ui.routes[0].title_i18n, None);
    }

    #[test]
    fn remote_web_url_rejects_internal_tauri_hosts_and_non_http_schemes() {
        for bad in [
            "",
            "ftp://127.0.0.1:5173",
            "http://user:pass@127.0.0.1:5173",
            "http://127.0.0.1:5173/#frag",
            "https://tauri.localhost",
            "http://tauri.localhost:1420",
            "https://ride-mod.localhost",
            "https://asset.localhost",
            "http://ipc.localhost",
            "https://sub.tauri.localhost",
        ] {
            assert!(
                validate_remote_web_url(bad).is_err(),
                "expected err for `{bad}`"
            );
        }
        assert_eq!(
            validate_remote_web_url("http://127.0.0.1:5173/src/entry.ts").unwrap(),
            "http://127.0.0.1:5173/src/entry.ts"
        );
    }
}
