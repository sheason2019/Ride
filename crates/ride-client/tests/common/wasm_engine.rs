#![allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]

//! The engine as the tests boot it: the directory `RIDE_BUNDLE_DIR` names,
//! with `bundle.json` and every wasm it declares beside each other. BUILD.md
//! section 1, stage ①, fills that directory; nothing here writes into it.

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
/// names the files.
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
    for name in declared.iter().flat_map(|module| {
        [module["wasm"].as_str(), module["tui"]["wasm"].as_str()]
            .into_iter()
            .flatten()
    }) {
        if modules.contains_key(name) {
            continue;
        }
        let path = root.join(name);
        let bytes = std::fs::read(&path).unwrap_or_else(|err| {
            panic!(
                "{}: {err}; build every declared component into this directory first \
                 (see BUILD.md section 1)",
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
