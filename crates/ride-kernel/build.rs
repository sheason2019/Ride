//! Embeds every wasm component `crates/ride-std/bundle.json` declares into
//! whatever binary links this crate, so a build carries its own engine
//! instead of hunting for files beside it.
//!
//! The bundle declares its modules each with a `wasm` file name; this script
//! reads the declaration, deduplicates the names in declared order, and
//! embeds every one of them, gzipped (a component is 12 MB and gzips to 3),
//! as `OUT_DIR/<name>.gz` plus a generated `embedded_std.rs` that names the
//! pairs. `host` inflates them once on first use. A build with a declared
//! component missing fails here, on every platform: a binary that reads
//! components off disk instead can pick up stale ones and fail at runtime
//! with a version mismatch, so there is no silent fallback to guard against.
//!
//! `RIDE_STD_WASM_DIR` names a directory that must hold every declared file.
//! `RIDE_STD_WASM`, the older override, names one exact file and can only
//! describe a bundle whose modules share it — with more than one declared
//! file it is refused. Without either, the workspace's own
//! `target/wasm32-wasip2/<profile>/<name>` is used.

use std::io::Write;
use std::path::{Path, PathBuf};

/// The one command that builds every module `bundle.json` declares, named in
/// every panic below so a reader who hits one is told what to run instead of
/// having to find it. `-p` per crate rather than a workspace build: these are
/// wasm-only members the default set excludes.
const BUILD_EVERY_MODULE: &str = "cargo build --release \
     -p ride-std-provider -p ride-std-agent -p ride-std-machine \
     -p ride-std-workspace -p ride-std-client --target wasm32-wasip2";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../ride-std/bundle.json");
    println!("cargo:rerun-if-env-changed=RIDE_STD_WASM");
    println!("cargo:rerun-if-env-changed=RIDE_STD_WASM_DIR");

    let names = declared_wasm_files();
    let sources = resolve(&names);
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR is set"));
    for (name, component) in &sources {
        println!("cargo:rerun-if-changed={}", component.display());
        println!("embedding {} into the binary", component.display());
        let wasm = std::fs::read(component).expect("the component reads");
        let gzipped = gzip(&wasm);
        std::fs::write(out.join(format!("{name}.gz")), &gzipped)
            .expect("the compressed component is written");
    }
    std::fs::write(out.join("embedded_std.rs"), generated_modules(&sources))
        .expect("the generated module list is written");
}

/// The wasm file names `crates/ride-std/bundle.json` declares, deduplicated,
/// in declared order. This list is what an engine is: a directory that holds
/// every one of these files, or this build's own embed of them.
fn declared_wasm_files() -> Vec<String> {
    let raw = include_str!("../ride-std/bundle.json");
    let manifest: serde_json::Value = serde_json::from_str(raw).expect("bundle.json parses");
    let declared = manifest["modules"]
        .as_array()
        .expect("bundle.json declares modules");
    let mut names: Vec<String> = Vec::new();
    for wasm in declared.iter().filter_map(|module| module["wasm"].as_str()) {
        if !names.iter().any(|declared| declared == wasm) {
            names.push(wasm.to_string());
        }
    }
    assert!(
        !names.is_empty(),
        "bundle.json declares no wasm file for any module"
    );
    names
}

/// Where each declared file is, best first, and the panic when one is not:
/// `RIDE_STD_WASM_DIR` is authoritative and falls back to nothing, then the
/// single-file `RIDE_STD_WASM` override (which only a one-file bundle can
/// mean), then a component built into this build's target directory,
/// release before debug.
fn resolve(names: &[String]) -> Vec<(String, PathBuf)> {
    if let Some(dir) = std::env::var_os("RIDE_STD_WASM_DIR") {
        let dir = PathBuf::from(dir);
        let missing: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|name| !dir.join(name).is_file())
            .collect();
        if !missing.is_empty() {
            panic!(
                "RIDE_STD_WASM_DIR names {}, which is missing the declared {missing:?}; \
                 build them with `{BUILD_EVERY_MODULE}`",
                dir.display()
            );
        }
        return names
            .iter()
            .map(|name| (name.clone(), dir.join(name)))
            .collect();
    }
    if let Some(explicit) = std::env::var_os("RIDE_STD_WASM") {
        if names.len() > 1 {
            panic!(
                "bundle.json declares {names:?}; `RIDE_STD_WASM` names one file and cannot \
                 say which is which: set `RIDE_STD_WASM_DIR` to the directory holding them instead"
            );
        }
        let path = PathBuf::from(explicit);
        // A name that points at nothing is a typo, not a machine without a
        // component: say so instead of quietly shipping a binary that reads
        // one off disk.
        if !path.is_file() {
            panic!(
                "RIDE_STD_WASM names {}, which is not a file",
                path.display()
            );
        }
        return vec![(names[0].clone(), path)];
    }
    let candidates = target_candidates();
    // Watch where components would appear, not just the components
    // themselves: a tree that builds them after this crate would otherwise
    // keep the cache from an earlier build that found nothing, and never
    // re-run this script once the components exist.
    let mut watched: Vec<&Path> = Vec::new();
    for dir in candidates.iter().filter_map(|path| path.parent()) {
        if !watched.contains(&dir) {
            watched.push(dir);
            println!("cargo:rerun-if-changed={}", dir.display());
        }
    }
    let mut sources = Vec::new();
    for name in names.iter().cloned() {
        let found = candidates
            .iter()
            .map(|dir| dir.join(&name))
            .find(|path| path.is_file());
        match found {
            Some(path) => sources.push((name, path)),
            None => panic!(
                "no {name} to embed; every build carries its own engine: \
                 build them with `{BUILD_EVERY_MODULE}`"
            ),
        }
    }
    sources
}

const WASM_IN_TARGET: [&str; 2] = ["wasm32-wasip2/release", "wasm32-wasip2/debug"];

/// Every target directory a component could be built into, release before
/// debug.
///
/// `cargo` puts this script's `OUT_DIR` inside the target directory this
/// build is using, so walking up from there finds components built for this
/// very build — even when the caller passed `--target-dir`, which is what
/// the client's build does.
///
/// The workspace's own target directory comes next, because the client
/// builds into a temporary one that never held a component: the components
/// were built into the checkout's target directory beforehand, and that is
/// what lets a phone build succeed with nothing exported.
fn target_candidates() -> Vec<PathBuf> {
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

/// The generated module list: one `(file name, gzipped bytes)` pair per
/// declared file, so `host` inflates exactly what the bundle declares, no
/// more and no fewer.
fn generated_modules(sources: &[(String, PathBuf)]) -> String {
    let mut generated = String::from(
        "/// Generated by `build.rs`: every wasm file `bundle.json` declares, gzipped.\n\
         pub(crate) fn embedded_std_modules() -> &'static [(&'static str, &'static [u8])] {\n    &[\n",
    );
    for (name, _) in sources {
        generated.push_str(&format!(
            "        (\"{name}\", include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{name}.gz\"))),\n"
        ));
    }
    generated.push_str("    ]\n}\n");
    generated
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(bytes).expect("the component compresses");
    encoder.finish().expect("the compressed component finishes")
}
