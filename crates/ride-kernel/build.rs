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

use std::io::Write;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RIDE_STD_WASM");

    let Some(component) = component() else {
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

/// The component this build embeds: the one `RIDE_STD_WASM` names, or the
/// workspace's own build of it, newest profile first.
fn component() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("RIDE_STD_WASM") {
        let path = PathBuf::from(explicit);
        return path.is_file().then_some(path);
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)?;
    [
        "target/wasm32-wasip2/release/ride_std.wasm",
        "target/wasm32-wasip2/debug/ride_std.wasm",
    ]
    .into_iter()
    .map(|relative| root.join(relative))
    .find(|path| path.is_file())
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(bytes).expect("the component compresses");
    encoder.finish().expect("the compressed component finishes")
}
