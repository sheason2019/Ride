//! `ride:tauri@0.2.0` WIT host extension and live GUI route/slot registry.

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
pub enum TauriUiTrust {
    Trusted,
    Sandboxed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TauriUiMode {
    Esm,
    Iframe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TauriUiPlacement {
    Sidebar,
    AgentAction,
    SettingsTab,
    Slot,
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
pub struct TauriUiSlotDto {
    pub slot_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_i18n: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub route: String,
    pub order: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TauriUiManifestDto {
    pub trust: TauriUiTrust,
    pub mode: TauriUiMode,
    pub assets: String,
    pub entry: String,
    pub routes: Vec<TauriUiRouteDto>,
    #[serde(default)]
    pub slots: Vec<TauriUiSlotDto>,
    #[serde(default)]
    pub shared_context_topics: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TauriUiModuleDto {
    pub bundle: String,
    pub version: String,
    pub module: String,
    pub ui: TauriUiManifestDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_dir: Option<PathBuf>,
}

#[derive(Clone)]
struct RegisteredModuleUi {
    instance_id: u64,
    bundle: String,
    module: String,
    assets_prefix: String,
    trust: TauriUiTrust,
    mode: TauriUiMode,
    entry: String,
    routes: Vec<TauriUiRouteDto>,
    slots: Vec<TauriUiSlotDto>,
    topics: Vec<String>,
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

    fn alloc_instance(&self, bundle: String, module: String, assets_prefix: String) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.by_instance.insert(
            id,
            RegisteredModuleUi {
                instance_id: id,
                bundle,
                module,
                assets_prefix,
                trust: TauriUiTrust::Sandboxed,
                mode: TauriUiMode::Iframe,
                entry: String::new(),
                routes: Vec::new(),
                slots: Vec::new(),
                topics: Vec::new(),
            },
        );
        id
    }

    fn remove_instance(&self, instance_id: u64) {
        let had = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .by_instance
                .remove(&instance_id)
                .is_some_and(|e| !e.routes.is_empty() || !e.slots.is_empty())
        };
        if had {
            self.bump();
        }
    }

    fn register_route(&self, instance_id: u64, spec: wit_types::RouteSpec) -> Result<(), String> {
        validate_route_path(&spec.path)?;
        let entry_rel = normalize_rel_path(&spec.entry)?;
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let rec = guard
                .by_instance
                .get_mut(&instance_id)
                .ok_or_else(|| "module instance is no longer active".to_string())?;
            rec.trust = match spec.trust {
                wit_types::TrustLevel::Trusted => TauriUiTrust::Trusted,
                wit_types::TrustLevel::Sandboxed => TauriUiTrust::Sandboxed,
            };
            rec.mode = match spec.mode {
                wit_types::RenderMode::Esm => TauriUiMode::Esm,
                wit_types::RenderMode::Iframe => TauriUiMode::Iframe,
            };
            let prefix = rec.assets_prefix.trim_end_matches('/');
            rec.entry = if prefix.is_empty() || entry_rel.starts_with(&format!("{prefix}/")) {
                entry_rel
            } else {
                format!("{prefix}/{entry_rel}")
            };
            let title_i18n = (!spec.title_i18n.is_empty()).then(|| {
                spec.title_i18n
                    .into_iter()
                    .map(|e| (e.lang, e.text))
                    .collect()
            });
            let placement = match spec.placement {
                wit_types::RoutePlacement::Sidebar => TauriUiPlacement::Sidebar,
                wit_types::RoutePlacement::AgentAction => TauriUiPlacement::AgentAction,
                wit_types::RoutePlacement::SettingsTab => TauriUiPlacement::SettingsTab,
                wit_types::RoutePlacement::Slot => TauriUiPlacement::Slot,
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

    fn register_slot(&self, instance_id: u64, spec: wit_types::SlotSpec) -> Result<(), String> {
        validate_route_path(&spec.route)?;
        if spec.slot_id.trim().is_empty() {
            return Err("slot_id must not be empty".to_string());
        }
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let rec = guard
                .by_instance
                .get_mut(&instance_id)
                .ok_or_else(|| "module instance is no longer active".to_string())?;
            let title_i18n = (!spec.title_i18n.is_empty()).then(|| {
                spec.title_i18n
                    .into_iter()
                    .map(|e| (e.lang, e.text))
                    .collect()
            });
            rec.slots.retain(|s| s.slot_id != spec.slot_id);
            rec.slots.push(TauriUiSlotDto {
                slot_id: spec.slot_id,
                title: spec.title,
                title_i18n,
                icon: spec.icon,
                route: spec.route,
                order: spec.order,
            });
        }
        self.bump();
        Ok(())
    }

    fn register_topics(&self, instance_id: u64, topics: Vec<String>) -> Result<(), String> {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let rec = guard
                .by_instance
                .get_mut(&instance_id)
                .ok_or_else(|| "module instance is no longer active".to_string())?;
            for topic in topics {
                let clean = topic.trim().to_string();
                if !clean.is_empty() && !rec.topics.contains(&clean) {
                    rec.topics.push(clean);
                }
            }
        }
        self.bump();
        Ok(())
    }

    /// Joins live `ride:tauri@0.2.0` registrations with synchronized peer modules.
    /// When multiple instances overlap briefly during hot-swap, the newest `instance_id`
    /// wins for a `(bundle, module)` pair.
    pub fn collect_ui_modules(&self, synced: &[SyncedModule]) -> Vec<TauriUiModuleDto> {
        let regs: Vec<RegisteredModuleUi> = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut latest: BTreeMap<(&str, &str), RegisteredModuleUi> = BTreeMap::new();
            for rec in guard.by_instance.values() {
                if rec.routes.is_empty() && rec.slots.is_empty() {
                    continue;
                }
                let key = (rec.bundle.as_str(), rec.module.as_str());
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
            let meta = synced
                .iter()
                .find(|m| m.bundle == rec.bundle && m.module == rec.module);
            let Some(meta) = meta else {
                continue;
            };
            out.push(TauriUiModuleDto {
                bundle: rec.bundle,
                version: meta.version.clone(),
                module: rec.module,
                ui: TauriUiManifestDto {
                    trust: rec.trust,
                    mode: rec.mode,
                    assets: rec.assets_prefix,
                    entry: rec.entry,
                    routes: rec.routes,
                    slots: rec.slots,
                    shared_context_topics: rec.topics,
                    capabilities: meta.capabilities.clone(),
                },
                ui_sha256: meta.assets_sha256.clone(),
                cache_dir: meta.assets_dir.clone(),
            });
        }
        out
    }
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
        "ride:tauri@0.2.0"
    }

    fn on_store_init(&self, state: &mut HostState) {
        let bundle = state.bundle_context().bundle_name.clone();
        let module = state.module_manifest().name.clone();
        let assets = state
            .module_manifest()
            .assets
            .clone()
            .unwrap_or_else(|| "ui".to_string());
        let instance_id = self.registry.alloc_instance(bundle, module, assets);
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
    fn register_route(&mut self, spec: wit_types::RouteSpec) -> Result<(), String> {
        let scope = self
            .extension_state::<TauriScopeState>()
            .ok_or_else(|| "ride:tauri@0.2.0 state not initialized".to_string())?;
        Arc::clone(&scope.registry).register_route(scope.instance_id, spec)
    }

    fn register_slot(&mut self, spec: wit_types::SlotSpec) -> Result<(), String> {
        let scope = self
            .extension_state::<TauriScopeState>()
            .ok_or_else(|| "ride:tauri@0.2.0 state not initialized".to_string())?;
        Arc::clone(&scope.registry).register_slot(scope.instance_id, spec)
    }

    fn register_topics(&mut self, topics: Vec<String>) -> Result<(), String> {
        let scope = self
            .extension_state::<TauriScopeState>()
            .ok_or_else(|| "ride:tauri@0.2.0 state not initialized".to_string())?;
        Arc::clone(&scope.registry).register_topics(scope.instance_id, topics)
    }
}
