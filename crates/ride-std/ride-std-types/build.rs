//! Stage the bundle manifest beside the built wasm so dev/test boots can load
//! the engine from the workspace target directory without an install. The
//! kernel and client only read that directory at runtime; no crate writes it
//! from an accessor. This is build-time artifact preparation, not a runtime
//! side effect, and it carries no wasm bytes — just the small JSON manifest.
fn main() {
    println!("cargo:rerun-if-changed=../bundle.json");
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../bundle.json");
    let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/wasm32-wasip2/release");
    if target.is_dir()
        && let Ok(raw) = std::fs::read(&manifest)
    {
        let staged = target.join("bundle.json");
        // Only replace when it differs, to avoid needless rebuilds.
        if std::fs::read(&staged).ok().as_deref() != Some(raw.as_slice()) {
            let tmp = target.join(format!("bundle.json.tmp-{}", std::process::id()));
            if std::fs::write(&tmp, &raw).is_ok() {
                let _ = std::fs::rename(&tmp, staged);
            }
        }
    }
}
