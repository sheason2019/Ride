//! Embeds the `ride-std` wasm component into whatever binary links this crate,
//! so a build carries its own engine instead of hunting for a file beside it.
//!
//! The component is 12 MB and gzips to 3, so what is embedded is the gzipped
//! bytes and `host` inflates them once on first use. A build with no component
//! to hand fails here, on every platform: a binary that reads a component off
//! disk instead can pick up a stale one and fail at runtime with a version
//! mismatch, so there is no silent fallback to guard against.
//!
//! `RIDE_STD_WASM` overrides what is embedded; without it the workspace's own
//! `target/wasm32-wasip2/<profile>/ride_std.wasm` is used.

use std::io::Write;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RIDE_STD_WASM");

    let candidates = candidates();
    let Some(component) = candidates.iter().find(|path| path.is_file()).cloned() else {
        // A name that points at nothing is a typo, not a machine without a
        // component: say so instead of quietly shipping a binary that reads
        // one off disk.
        if let Some(explicit) = std::env::var_os("RIDE_STD_WASM") {
            panic!(
                "RIDE_STD_WASM names {}, which is not a file",
                PathBuf::from(explicit).display()
            );
        }
        // Watch where a component would appear, not just the component itself:
        // a tree that builds the component after this crate would otherwise
        // keep the cache from an earlier build that found nothing, and never
        // re-run this script once the component exists.
        let mut watched: Vec<&Path> = Vec::new();
        for dir in candidates.iter().filter_map(|path| path.parent()) {
            if !watched.contains(&dir) {
                watched.push(dir);
                println!("cargo:rerun-if-changed={}", dir.display());
            }
        }
        panic!(
            "no ride_std.wasm to embed; every build carries its own engine: \
             build it with `cargo build --release -p ride-std --target wasm32-wasip2`"
        );
    };
    println!("cargo:rerun-if-changed={}", component.display());
    println!("embedding {} into the binary", component.display());

    let wasm = std::fs::read(&component).expect("the component reads");
    let gzipped = gzip(&wasm);
    let out =
        PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR is set")).join("ride_std.wasm.gz");
    std::fs::write(&out, &gzipped).expect("the compressed component is written");
    println!("cargo:rustc-env=RIDE_STD_WASM_EMBEDDED={}", out.display());
}

const WASM_IN_TARGET: [&str; 2] = [
    "wasm32-wasip2/release/ride_std.wasm",
    "wasm32-wasip2/debug/ride_std.wasm",
];

/// Where a component could be, best first: the one `RIDE_STD_WASM` names, or a
/// `ride_std.wasm` built into a target directory, release before debug.
///
/// `cargo` puts this script's `OUT_DIR` inside the target directory this build
/// is using, so walking up from there finds a component built for this very
/// build — even when the caller passed `--target-dir`, which is what the
/// client's build does.
///
/// The workspace's own target directory comes next, because the client builds
/// into a temporary one that never held a component: the component was built
/// into the checkout's target directory beforehand, and that is what lets a
/// phone build succeed with nothing exported.
fn candidates() -> Vec<PathBuf> {
    if let Some(explicit) = std::env::var_os("RIDE_STD_WASM") {
        return vec![PathBuf::from(explicit)];
    }
    let out =
        PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR for a build script"));
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|dir| dir.join("Cargo.toml").is_file() && dir.join("crates").is_dir())
        .map(|dir| dir.join("target"));
    out.ancestors()
        .filter_map(Path::parent)
        .chain(workspace.as_deref())
        .flat_map(|dir| WASM_IN_TARGET.map(|relative| dir.join(relative)))
        .collect()
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(bytes).expect("the component compresses");
    encoder.finish().expect("the compressed component finishes")
}
