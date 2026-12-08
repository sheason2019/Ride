//! A prepared replacement of one engine module, in the same sandbox as the
//! running one: the data carries over, which is the whole point of a rebuild.
//! Kept beside `common` because only the tests that swap a module include it
//! — a helper unused by a test that includes it would be a warning, and a
//! warning is a gate.

use std::path::Path;
use std::sync::Arc;

use ride_kernel::{
    BundleContext, BundleManifest, BundlePermissions, ModuleManifest, ModuleTarget, RidePaths,
    WasmModule, WasmRuntime,
};

/// The kernel-target entry of this checkout's bundle.json named `name`, with
/// the bundle's permissions. Replaces the old test's `bundle` and
/// `std_manifest` with one read: the swap needs both the wasm the module names
/// and the permissions its replacement runs under.
fn manifest_of(name: &str) -> (ModuleManifest, BundlePermissions) {
    let raw = std::fs::read_to_string(super::wasm_engine::engine_dir().join("bundle.json"))
        .expect("bundle.json beside the built wasm");
    let bundle: BundleManifest = BundleManifest::parse(&raw).expect("the bundle manifest parses");
    let manifest = bundle
        .modules
        .iter()
        .find(|module| module.target == ModuleTarget::Kernel && module.name == name)
        .unwrap_or_else(|| panic!("the kernel module {name}"))
        .clone();
    let permissions = bundle.module_permissions(&manifest, &bundle.permissions.dangerous);
    (manifest, permissions)
}

/// A prepared replacement of the engine module `name`, in the same sandbox:
/// the data carries over, which is the whole point of the rebuild.
pub fn replacement(home: &Path, name: &str) -> Arc<WasmModule> {
    let (manifest, permissions) = manifest_of(name);
    let wasm_file = manifest.wasm.clone().expect("the module names its wasm");
    let bytes = super::wasm_engine::engine_wasm_modules();
    let bytes = bytes
        .get(&wasm_file)
        .expect("the component this checkout built");
    let paths = RidePaths::new(home);
    let runtime = WasmRuntime::new().expect("a runtime for the replacement");
    let context = BundleContext::new(
        "ride-std",
        paths.module_sandbox("ride-std", name),
        permissions,
    )
    .with_module_name(name)
    .with_paths(paths);
    Arc::new(
        runtime
            .prepare_module(manifest, context, bytes)
            .expect("the replacement prepares"),
    )
}
