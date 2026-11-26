//! The engine files of this checkout, as the tests boot them: every wasm
//! `crates/ride-std/bundle.json` declares, read fresh from the release
//! build. Kept beside `common` because only the tests that boot a daemon
//! include it — a helper unused by a test that includes it would be a
//! warning, and a warning is a gate.

use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

/// Every wasm file `crates/ride-std/bundle.json` declares, keyed as the
/// bundle names the files. A daemon boots the whole engine now — a bundle
/// whose modules stopped sharing one component still boots from one map.
pub fn engine_wasm_modules() -> HashMap<String, Vec<u8>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("target/wasm32-wasip2/release");
    let raw = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../bundle.json"))
        .expect("crates/ride-std/bundle.json");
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
                "{}: {err}; build every declared component from THIS checkout first \
                 (cargo build --release -p ride-std-provider -p ride-mod-machines \
                 -p ride-std-workspace -p ride-std-client --target wasm32-wasip2)",
                path.display()
            )
        });
        modules.insert(name.to_string(), bytes);
    }
    modules
}

/// This checkout's built-wasm directory with its `bundle.json` beside it, for
/// the kernel's development override (no install, no state.json).
pub fn engine_dir() -> std::path::PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("target/wasm32-wasip2/release");
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../bundle.json");
    if let Ok(raw) = std::fs::read(&manifest) {
        let tmp = root.join(format!("bundle.json.tmp-{}", std::process::id()));
        if std::fs::write(&tmp, &raw).is_ok() {
            let _ = std::fs::rename(&tmp, root.join("bundle.json"));
        }
    }
    engine_wasm_modules();
    root
}
