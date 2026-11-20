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
//! `RIDE_STD_WASM_DIR` (or, for a one-file bundle, `RIDE_STD_WASM`)
//! outranks both: it names an exact location, which is what a developer
//! measuring a fresh build means, so it is not a guess to be overruled.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use super::{RidePaths, ride_std_bundle};

include!(concat!(env!("OUT_DIR"), "/embedded_std.rs"));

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
    let manifest = ride_std_bundle().expect("the embedded bundle.json parses");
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

/// The engine's primary artifact: the wasm of the module that IS the
/// daemon's engine (`ride-std`), not the first declared file — a bundle may
/// declare helper modules before it.
pub(crate) fn primary_wasm_file() -> String {
    let manifest = ride_std_bundle().expect("the embedded bundle.json parses");
    manifest
        .modules
        .iter()
        .find(|module| module.name == crate::bundle::RIDE_STD_MODULE_NAME)
        .and_then(|module| module.wasm.clone())
        .or_else(|| declared_wasm_files().into_iter().next())
        .unwrap_or_default()
}

/// Where an engine someone installed into `home` lives, when it is complete.
/// It is the same `code/` directory every installed bundle unpacks into — an
/// engine is an ordinary code bundle — so installing one writes the files
/// this reads. Every declared file has to be there for `installed` to hit:
/// a half-written engine is not one this boot can run.
///
/// `pub(crate)` because `/api/version` checks it too: the running source and
/// these files are the two halves of "did my install take".
pub(crate) fn installed_ride_std_dir(home: &Path) -> Option<PathBuf> {
    let dir = home.join("bundles/ride-std/code");
    holds_every_declared_file(&dir).then_some(dir)
}

/// Whether `dir` holds every declared wasm file.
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
    if let Some(dir) = std::env::var_os("RIDE_STD_WASM_DIR") {
        let dir = PathBuf::from(dir);
        let missing: Vec<String> = declared_wasm_files()
            .into_iter()
            .filter(|name| !dir.join(name).is_file())
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "RIDE_STD_WASM_DIR names {}, which is missing the declared {missing:?}",
                dir.display()
            ));
        }
        return engine_from_dir(&dir, "override");
    }
    let names = declared_wasm_files();
    // The single-file override only describes a bundle whose modules share
    // one component; with more, the name cannot say which is which.
    if let Some(explicit) = std::env::var_os("RIDE_STD_WASM") {
        if names.len() > 1 {
            return Err(format!(
                "RIDE_STD_WASM names one file, but bundle.json declares {names:?}: \
                 set RIDE_STD_WASM_DIR instead"
            ));
        }
        let path = PathBuf::from(explicit);
        let bytes = std::fs::read(&path)
            .map_err(|err| format!("RIDE_STD_WASM names {}: {err}", path.display()))?;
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
    let modules = embedded_modules();
    if !modules.is_empty() {
        return Ok(Engine {
            modules,
            source: "embedded",
            path: String::new(),
        });
    }
    Err(format!(
        "no declared wasm file found on disk and this build carries none; run `{}` first",
        crate::BUILD_EVERY_MODULE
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
    // The primary artifact, exactly as `/api/version` reports the installed
    // one: `running.path` and `installed.path` name the same file or `ride
    // doctor` compares two different ones and calls a good install broken.
    let path = dir.join(primary_wasm_file());
    Ok(Engine {
        modules,
        source,
        path: path.display().to_string(),
    })
}

/// Every place a complete engine could be, in the order that decides which
/// one runs.
///
/// Only the bundle slot is an install somebody asked for. The older layouts
/// are a tree that predates bundles, and calling those "installed" would
/// tell a client to look where the install surface does not write.
fn engine_dirs(home: Option<&Path>) -> Vec<(PathBuf, &'static str)> {
    let mut dirs: Vec<(PathBuf, &'static str)> = Vec::new();
    let installed_roots = [
        home.map(Path::to_path_buf),
        Some(RidePaths::default().root().to_path_buf()),
    ]
    .into_iter()
    .flatten();
    for root in installed_roots {
        dirs.push((root.join("bundles/ride-std/code"), "installed"));
    }
    let override_roots = [
        home.map(Path::to_path_buf),
        Some(RidePaths::default().root().to_path_buf()),
    ]
    .into_iter()
    .flatten();
    for root in override_roots {
        dirs.push((root.join("bundle/kernel"), "override"));
        dirs.push((root.join("modules"), "override"));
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

/// The components this build carries inside it, inflated: what a shipped
/// binary runs, with no files to find beside it. Empty for a build that had
/// nothing to embed, which reads its engine off disk instead.
fn embedded_modules() -> HashMap<String, Vec<u8>> {
    static INFLATED: std::sync::OnceLock<HashMap<String, Vec<u8>>> = std::sync::OnceLock::new();
    INFLATED
        .get_or_init(|| {
            embedded_std_modules()
                .iter()
                .map(|(name, gzipped)| ((*name).to_string(), inflate(gzipped)))
                .collect()
        })
        .clone()
}

fn inflate(gzipped: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    flate2::read::GzDecoder::new(gzipped)
        .read_to_end(&mut bytes)
        .expect("the embedded component inflates");
    bytes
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
pub fn ride_std_engine(home: Option<&Path>) -> Result<&'static Engine, String> {
    static CACHED: std::sync::OnceLock<Result<Engine, String>> = std::sync::OnceLock::new();
    CACHED
        .get_or_init(|| find_engine(home))
        .as_ref()
        .map_err(Clone::clone)
}

/// The cached engine's whole file map: what every boot on this process
/// mounts from.
pub fn ride_std_modules(home: Option<&Path>) -> Result<&'static HashMap<String, Vec<u8>>, String> {
    ride_std_engine(home).map(Engine::modules)
}
