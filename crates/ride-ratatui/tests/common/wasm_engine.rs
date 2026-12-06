//! The engine as the tests boot it: the directory `RIDE_BUNDLE_DIR` names,
//! with `bundle.json` and every wasm it declares beside each other. BUILD.md
//! section 1, stage ①, fills that directory; nothing here writes into it.
//! Kept beside `common` because only the tests that boot a daemon include it
//! — a helper unused by a test that includes it would be a warning, and a
//! warning is a gate.

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::Value;

/// The directory `RIDE_BUNDLE_DIR` names, for the kernel's development
/// override (no install, no state.json). Every wasm the manifest there
/// declares is checked to be in place.
pub fn engine_dir() -> PathBuf {
    engine_wasm_modules();
    engine_root()
}

/// Every wasm file the `bundle.json` there declares, keyed as the bundle
/// names the files. A daemon boots the whole engine now — a bundle whose
/// modules stopped sharing one component still boots from one map.
pub fn engine_wasm_modules() -> HashMap<String, Vec<u8>> {
    let root = engine_root();
    let manifest = root.join("bundle.json");
    let raw = std::fs::read_to_string(&manifest).unwrap_or_else(|err| {
        panic!(
            "{}: {err}; BUILD.md section 1, stage ①, puts the manifest beside the wasm",
            manifest.display()
        )
    });
    let manifest: Value = serde_json::from_str(&raw).expect("the bundle manifest parses");
    let declared = manifest["modules"]
        .as_array()
        .expect("bundle.json declares modules");
    let mut modules = HashMap::new();
    for name in declared.iter().filter_map(|module| module["wasm"].as_str()) {
        if modules.contains_key(name) {
            continue;
        }
        let path = root.join(name);
        let bytes = std::fs::read(&path).unwrap_or_else(|err| {
            panic!(
                "{}: {err}; build every declared component into this directory first \
                 (cargo build --release -p ride-std-agent -p ride-std-instructions \
                 -p ride-std-provider -p ride-std-workspace -p ride-std-dispatch \
                 -p ride-std-client -p ride-std-persist -p ride-std-subagents -p ride-std-persona -p ride-std-sources -p ride-std-time --target wasm32-wasip2), \
                 as BUILD.md section 1 says",
                path.display()
            )
        });
        modules.insert(name.to_string(), bytes);
    }
    modules
}

/// Where the environment says the engine is. Unset means the setup BUILD.md
/// section 1 describes was skipped; that is reported, never run on.
fn engine_root() -> PathBuf {
    std::env::var_os("RIDE_BUNDLE_DIR")
        .map(PathBuf::from)
        .expect(
            "RIDE_BUNDLE_DIR names the directory the engine is loaded from (BUILD.md section 1, stage ①)",
        )
}
