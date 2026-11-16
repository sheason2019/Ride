//! Embeds the `ride-std` wasm component into whatever binary links this crate,
//! so a build carries its own engine instead of hunting for a file beside it.
//!
//! The component is 12 MB and gzips to 3, so what is embedded is the gzipped
//! bytes and `host` inflates them once on first use. A build with no component
//! to hand — a checkout that never built it — embeds none, and the runtime
//! falls back to reading one off disk, which is how a developer's tree works.
//!
//! `RIDE_STD_WASM` overrides what is embedded; without it the workspace's own
//! `target/wasm32-wasip2/<profile>/ride_std.wasm` is used.
//!
//! A build for a phone has no tree to read a component from — an APK unpacks to
//! a directory the app never writes — so that build fails here rather than
//! shipping an app that starts and then cannot find its engine.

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
        let os = target_os();
        if matches!(os.as_str(), "android" | "ios") {
            panic!(
                "no ride_std.wasm to embed, and a {os} build has none beside it at runtime: \
                 build it with `cargo build --release -p ride-std --target wasm32-wasip2`"
            );
        }
        // Watch where a component would appear, not just the component itself:
        // a tree that builds the component after this crate would otherwise
        // keep the cache from an earlier build that found nothing, and the
        // binary would silently carry no engine.
        let mut watched: Vec<&Path> = Vec::new();
        for dir in candidates.iter().filter_map(|path| path.parent()) {
            if !watched.contains(&dir) {
                watched.push(dir);
                println!("cargo:rerun-if-changed={}", dir.display());
            }
        }
        println!(
            "cargo:warning=ride_std.wasm not found; this build reads it off disk at runtime \
             (build it with `cargo build --release -p ride-std --target wasm32-wasip2`)"
        );
        println!("cargo:rustc-cfg=ride_std_embedded_none");
        return;
    };
    println!("cargo:rerun-if-changed={}", component.display());
    // A note, not a warning: embedding is what should happen. The warning is
    // kept for the build that has no component, where the binary really does
    // need one beside it at runtime.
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

/// The OS this build is for, as cargo spells it (`android`, `linux`, ...).
fn target_os() -> String {
    std::env::var("CARGO_CFG_TARGET_OS").expect("cargo sets the target os for a build script")
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(bytes).expect("the component compresses");
    encoder.finish().expect("the compressed component finishes")
}
