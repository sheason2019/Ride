//! Which engine this process runs, and where it came from.
//!
//! An engine is every wasm file `crates/ride-std/bundle.json` declares, in
//! one place: a directory on disk that holds the declared files, or the copy
//! this build carries inside it. [`Engine`] holds the files as a map keyed
//! by file name — the shape a boot needs once the bundle's modules stop all
//! pointing at one component.
//!
//! The order below is the whole of what makes `ride-std` replaceable. An
//! engine installed into the home wins over the one this binary carries,
//! because otherwise "install a new engine" would mean nothing: the binary
//! would go on running the copy it was built with. The embedded copy is the
//! fallback — a shipped binary must still start on a machine that never
//! installed one, and deleting `bundles/ride-std/` is the way back to it.
//! `RIDE_BUNDLE_DIR` (or, for a one-file bundle, `RIDE_BUNDLE_FILE`)
//! outranks both: it names an exact location, which is what a developer
//! measuring a fresh build means, so it is not a guess to be overruled.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::{RidePaths, kernel_bundle_manifest};

/// An engine and where it came from: what a boot has to know to say which
/// one it is running, not just what bytes it handed the runtime.
pub struct Engine {
    /// Every declared wasm file, keyed by its file name (`ride_std.wasm`).
    pub modules: HashMap<String, Vec<u8>>,
    /// `installed`, `embedded`, or `override` — the same words the report
    /// spells, so the two cannot drift apart.
    pub source: &'static str,
    /// The file the first declared module's bytes were read from, empty for
    /// the embedded copy. One file, even for a multi-file engine: the
    /// identity names the engine's primary artifact, exactly as it did when
    /// an engine was one file.
    pub path: String,
}

impl Engine {
    /// The file map a boot mounts from: every declared wasm file, keyed by
    /// name, exactly as `bundle.json` names them.
    pub fn modules(&self) -> &HashMap<String, Vec<u8>> {
        &self.modules
    }
}

/// The wasm files `crates/ride-std/bundle.json` declares, deduplicated, in
/// declared order.
pub(crate) fn declared_wasm_files() -> Vec<String> {
    let manifest = kernel_bundle_manifest().expect("the embedded bundle.json parses");
    let mut names: Vec<String> = Vec::new();
    for name in manifest
        .modules
        .iter()
        .filter_map(|module| module.wasm.clone())
    {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Whether `dir` holds every wasm file the bundle declares.
fn holds_every_declared_file(dir: &Path) -> bool {
    declared_wasm_files()
        .iter()
        .all(|name| dir.join(name).is_file())
}

/// Which engine to run, and where it came from.
pub fn find_engine(home: Option<&Path>) -> Result<Engine, String> {
    // An explicit directory is authoritative, like the single file was: a
    // location missing a declared file is a typo or a stale build, and
    // quietly running the next-best engine would hide exactly that.
    if let Some(dir) = std::env::var_os("RIDE_BUNDLE_DIR") {
        let dir = PathBuf::from(dir);
        let missing: Vec<String> = declared_wasm_files()
            .into_iter()
            .filter(|name| !dir.join(name).is_file())
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "RIDE_BUNDLE_DIR names {}, which is missing the declared {missing:?}",
                dir.display()
            ));
        }
        return engine_from_dir(&dir, "override");
    }
    let names = declared_wasm_files();
    // The single-file override only describes a bundle whose modules share
    // one component; with more, the name cannot say which is which.
    if let Some(explicit) = std::env::var_os("RIDE_BUNDLE_FILE") {
        if names.len() > 1 {
            return Err(format!(
                "RIDE_BUNDLE_FILE names one file, but bundle.json declares {names:?}: \
                 set RIDE_BUNDLE_DIR instead"
            ));
        }
        let path = PathBuf::from(explicit);
        let bytes = std::fs::read(&path)
            .map_err(|err| format!("RIDE_BUNDLE_FILE names {}: {err}", path.display()))?;
        let mut modules = HashMap::new();
        modules.insert(names[0].clone(), bytes);
        return Ok(Engine {
            modules,
            source: "override",
            path: path.display().to_string(),
        });
    }
    for (dir, source) in engine_dirs(home) {
        if holds_every_declared_file(&dir) {
            return engine_from_dir(&dir, source);
        }
    }
    Err(String::from(
        "no engine found: install a bundle into <home>/bundles/*/code, \
         or set RIDE_BUNDLE_DIR to a directory holding every declared wasm"
    ))
}

/// Read an engine out of a directory that holds every declared file. The
/// identity names the primary file, so a single-file engine reports exactly
/// the path it always did.
fn engine_from_dir(dir: &Path, source: &'static str) -> Result<Engine, String> {
    let names = declared_wasm_files();
    let mut modules = HashMap::new();
    for name in &names {
        let path = dir.join(name);
        let bytes = std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        modules.insert(name.clone(), bytes);
    }
    // The first declared artifact names the engine's path.
    let path = names
        .first()
        .map(|name| dir.join(name))
        .unwrap_or_else(|| dir.to_path_buf());
    Ok(Engine {
        modules,
        source,
        path: path.display().to_string(),
    })
}

/// Every place a complete engine could be, in the order that decides which
/// one runs.
///
/// Only the bundle slot is an install somebody asked for; the target
/// directories after it are where a developer's own build lands.
fn engine_dirs(home: Option<&Path>) -> Vec<(PathBuf, &'static str)> {
    let mut dirs: Vec<(PathBuf, &'static str)> = Vec::new();
    let installed_roots = [
        home.map(Path::to_path_buf),
        Some(RidePaths::default().root().to_path_buf()),
    ]
    .into_iter()
    .flatten();
    for root in installed_roots {
        // Any installed bundle may carry the engine: scan every bundle slot,
        // not one privileged name.
        if let Ok(entries) = std::fs::read_dir(root.join("bundles")) {
            for entry in entries.flatten() {
                let code = entry.path().join("code");
                if code.is_dir() {
                    dirs.push((code, "installed"));
                }
            }
        }
    }
    if let Some(workspace_root) = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
    {
        dirs.push((
            workspace_root.join("target/wasm32-wasip2/release"),
            "override",
        ));
        dirs.push((
            workspace_root.join("target/wasm32-wasip2/debug"),
            "override",
        ));
    }
    dirs
}

/// Cached process-wide engine: the files, and which copy they are.
///
/// The cache is what keeps several `Daemon` and `KernelClient` instances from
/// re-reading 12 MiB each. It is also why a daemon cannot be talked into a
/// different engine while it runs: the first reader decides what this process
/// executes, and a later install takes effect on the next boot. That is the
/// intended shape — "install a new engine" means "put it where the next boot
/// finds it", and a swap of the running one is the install surface's job, not
/// the loader's.
pub fn bundle_engine(home: Option<&Path>) -> Result<&'static Engine, String> {
    static CACHED: std::sync::OnceLock<Result<Engine, String>> = std::sync::OnceLock::new();
    CACHED
        .get_or_init(|| find_engine(home))
        .as_ref()
        .map_err(Clone::clone)
}

/// The cached engine's whole file map: what every boot on this process
/// mounts from.
pub fn bundle_modules(home: Option<&Path>) -> Result<&'static HashMap<String, Vec<u8>>, String> {
    bundle_engine(home).map(Engine::modules)
}
