//! What this instance holds: the agents, the provider table a model resolves
//! against, and the home they all live under.
//!
//! Every static here is born empty with the instance, and a hot swap's
//! replacement rebuilds them from `init`. Reads are cheap and fallible: a
//! channel that arrives before `init` finished answers `None`, and its caller
//! says so rather than panicking inside a wasm module.

use crate::agents::Agents;
use crate::store::Store;
use crate::turn::settings::Settings;
use std::sync::{Arc, LazyLock, RwLock};

/// The `RIDE_HOME` this instance serves, injected by the kernel for a bundle
/// granted `host_fs`.
static HOME: LazyLock<RwLock<Option<std::path::PathBuf>>> = LazyLock::new(|| RwLock::new(None));

/// The agents this instance runs, and the store their rows live in.
static AGENTS: LazyLock<RwLock<Option<Arc<Agents>>>> = LazyLock::new(|| RwLock::new(None));

/// The provider table a model, its endpoint and its effort resolve against:
/// `config.json`'s `providers`, as the workspace hands them over.
static SETTINGS: LazyLock<RwLock<Option<Arc<Settings>>>> = LazyLock::new(|| RwLock::new(None));

pub(crate) fn set_home(home: std::path::PathBuf) {
    *HOME.write().unwrap_or_else(|e| e.into_inner()) = Some(home);
}

/// The agents this instance runs, once `init` has opened the store.
pub(crate) fn agents() -> Option<Arc<Agents>> {
    AGENTS.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Opens the agents over `home`, with an empty provider table until the
/// workspace pushes one.
pub(crate) fn open_agents(home: std::path::PathBuf) -> Arc<Agents> {
    let store = Store::new(home);
    let settings = Arc::new(Settings::new(crate::config::Providers::default()));
    *SETTINGS.write().unwrap_or_else(|e| e.into_inner()) = Some(settings.clone());
    let agents = Agents::new(store, settings);
    *AGENTS.write().unwrap_or_else(|e| e.into_inner()) = Some(agents.clone());
    agents
}

/// The provider table, once anything has a say about it.
pub(crate) fn settings() -> Option<Arc<Settings>> {
    SETTINGS.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Replaces the provider table whole: the workspace owns `config.json` and
/// pushes what it holds, so a reload here is the same write a create reads.
pub(crate) fn set_providers(providers: serde_json::Value) -> Result<(), String> {
    let providers = crate::config::Providers::read(providers)?;
    let settings = settings().ok_or_else(|| "the agent module is not open".to_string())?;
    settings.reload(providers);
    Ok(())
}

/// Forgives every static: what a test that mounts this module twice needs, and
/// what a retiring instance does before its successor opens.
pub(crate) fn clear() {
    *AGENTS.write().unwrap_or_else(|e| e.into_inner()) = None;
    *SETTINGS.write().unwrap_or_else(|e| e.into_inner()) = None;
}
