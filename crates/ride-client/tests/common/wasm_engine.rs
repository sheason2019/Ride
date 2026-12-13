#![allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]

//! The engine as the tests boot it: the staged build directory containing
//! `bundle.json` and every wasm it declares beside each other. BUILD.md
//! section 1 fills that directory; nothing here writes into it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// The staged engine build directory. Every wasm the manifest there declares is
/// checked to be in place.
pub fn engine_dir() -> PathBuf {
    engine_wasm_modules();
    engine_root()
}

/// Seeds the staged engine bundle into `home` so a test daemon boots from
/// installed disk bundles using the real production load path.
pub fn seed_engine(home: &Path) {
    if home.join("bundles/ride-std/state.json").is_file() {
        return;
    }
    ride_kernel::bundle::seed_bundle_from_dir(&ride_kernel::RidePaths::new(home), &engine_dir())
        .expect("seed staged ride-std bundle into test home");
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

/// Where the staged build outputs live: `CARGO_TARGET_DIR/wasm32-wasip2/release`
/// when set, or `<workspace>/target/wasm32-wasip2/release`.
fn engine_root() -> PathBuf {
    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .and_then(Path::parent)
                .expect("workspace root")
                .join("target")
        });
    target_dir.join("wasm32-wasip2/release")
}
