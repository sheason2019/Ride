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

    let packaged = matches!(target_os().as_str(), "android" | "ios");

    let Some(component) = component() else {
        if packaged {
            panic!(
                "no ride_std.wasm to embed, and a {os} build has none beside it at runtime: \
                 point `RIDE_STD_WASM` at the component, or build it with \
                 `cargo build --release -p ride-std --target wasm32-wasip2`",
                os = target_os()
            );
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

/// The component this build embeds: the one `RIDE_STD_WASM` names, or a
/// `ride_std.wasm` built into the target directory the build is using, release
/// before debug. The target directory is read from `CARGO_TARGET_DIR` as well
/// as from the workspace, because a worktree builds into its own and the
/// component was built into the main checkout's.
fn component() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("RIDE_STD_WASM") {
        let path = PathBuf::from(explicit);
        return path.is_file().then_some(path);
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)?;
    let mut targets = vec![workspace.join("target")];
    if let Some(explicit) = std::env::var_os("CARGO_TARGET_DIR") {
        targets.push(PathBuf::from(explicit));
    }
    targets.into_iter().find_map(|target| {
        [
            "wasm32-wasip2/release/ride_std.wasm",
            "wasm32-wasip2/debug/ride_std.wasm",
        ]
        .into_iter()
        .map(|relative| target.join(relative))
        .find(|path| path.is_file())
    })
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
