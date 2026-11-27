//! The optional bundles a test needs, installed into its home the way a
//! shell that ships them as assets does. Kept beside `common` because only
//! the tests whose tools live in a bundle include it — a helper unused by a
//! test that includes it would be a warning, and a warning is a gate.

use std::path::{Path, PathBuf};

use ride_kernel::RidePaths;
use serde_json::Value;

/// Seed each named bundle into `home`: its own manifest from this checkout
/// beside the wasm it names, taken from the build `RIDE_BUNDLE_DIR` points
/// at. `ride-std` itself is not seeded here — the daemon loads it from that
/// directory as its development override.
pub fn install_bundles(home: &Path, bundles: &[&str]) {
    let built = PathBuf::from(
        std::env::var_os("RIDE_BUNDLE_DIR").expect("RIDE_BUNDLE_DIR names the built wasm"),
    );
    let room = tempfile::tempdir().unwrap();
    for name in bundles {
        let dir = room.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../ride-modules")
                .join(name)
                .join("bundle.json"),
        )
        .expect("the bundle's manifest");
        std::fs::write(dir.join("bundle.json"), &manifest).unwrap();
        let manifest: Value = serde_json::from_str(&manifest).unwrap();
        for module in manifest["modules"].as_array().into_iter().flatten() {
            if let Some(wasm) = module["wasm"].as_str() {
                std::fs::copy(built.join(wasm), dir.join(wasm))
                    .expect("the bundle's wasm is built");
            }
        }
        ride_kernel::bundle::seed_bundle_from_dir(&RidePaths::new(home.to_path_buf()), &dir)
            .expect("the bundle seeds from the build tree");
    }
}
