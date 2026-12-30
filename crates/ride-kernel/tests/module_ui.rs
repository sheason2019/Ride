#[path = "common/oci_tar.rs"]
#[allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]
mod oci_tar;

use std::sync::Arc;

use oci_tar::{assets_layer, oci_tar_bytes, wasm_layer};
use ride_kernel::module::ModuleLoader;
use ride_kernel::wasm::{ModuleManifest, PROTOCOL_VERSION};
use ride_kernel::{NodeRole, Orchestrator, RidePaths, WasmRuntime};

fn fixture_wasm() -> Vec<u8> {
    static WASM: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    WASM.get_or_init(|| {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello-module");
        let artifact = dir.join("target/wasm32-wasip3/release/hello_module.wasm");
        if !artifact.is_file() {
            let output = std::process::Command::new(env!("CARGO"))
                .current_dir(&dir)
                .env("CARGO_TARGET_DIR", dir.join("target"))
                .args(["build", "--release", "--target", "wasm32-wasip3"])
                .output()
                .expect("cargo runs for hello-module");
            assert!(
                output.status.success(),
                "hello-module failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::fs::read(&artifact).expect("hello_module.wasm")
    })
    .clone()
}

#[test]
fn assets_manifest_validation_enforces_relative_confinement() {
    let valid = serde_json::json!({
        "id": "local/notes",
        "version": "0.2.0",
        "protocol": PROTOCOL_VERSION,
        "wasm": "notes.wasm",
        "assets": "assets/notes",
        "asyncapi": {
            "asyncapi": "3.0.0",
            "info": { "title": "notes", "version": "0.2.0" },
            "channels": {
                "cfg": { "address": "kernel/config/notes" },
                "st": { "address": "kernel/state/read" }
            },
            "operations": {
                "readCfg": {
                    "action": "send",
                    "channel": { "$ref": "#/channels/cfg" },
                    "x-mode": "request"
                },
                "readSt": {
                    "action": "send",
                    "channel": { "$ref": "#/channels/st" },
                    "x-mode": "request"
                }
            }
        }
    })
    .to_string();
    let parsed = ModuleManifest::parse(&valid).expect("valid assets manifest");
    assert_eq!(parsed.assets.as_deref(), Some("assets/notes"));
    assert!(parsed.declares_external_channel("kernel/config/notes"));
    assert!(parsed.declares_external_channel("kernel/state/read"));

    for bad in [
        // parent traversal
        serde_json::json!({
            "id": "local/bad",
            "version": "0.2.0",
            "protocol": PROTOCOL_VERSION,
            "wasm": "m.wasm",
            "assets": "../ui"
        }),
        // absolute path
        serde_json::json!({
            "id": "local/bad",
            "version": "0.2.0",
            "protocol": PROTOCOL_VERSION,
            "wasm": "m.wasm",
            "assets": "/etc/passwd"
        }),
        // empty assets
        serde_json::json!({
            "id": "local/bad",
            "version": "0.2.0",
            "protocol": PROTOCOL_VERSION,
            "wasm": "m.wasm",
            "assets": ""
        }),
    ] {
        assert!(
            ModuleManifest::parse(&bad.to_string()).is_err(),
            "expected err for {bad}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn install_checks_assets_and_distributes_deterministic_peer_blobs() {
    let home = tempfile::tempdir().expect("temp home");
    let paths = RidePaths::new(home.path().join(".ride"));
    let runtime = WasmRuntime::new().expect("runtime");
    let loader = Arc::new(ModuleLoader::new(ride_kernel::module::LoaderContext::new(
        runtime,
        paths,
        NodeRole::Central,
    )));
    let orch = Orchestrator::new();
    ride_kernel::mount_module_loader(&orch, Arc::clone(&loader));
    let bus = orch.bus();

    let missing_assets_manifest = serde_json::json!({
        "id": "local/ui-mod",
        "version": "0.2.0",
        "protocol": PROTOCOL_VERSION,
        "wasm": "hello_module.wasm",
        "assets": "ui"
    })
    .to_string();

    let missing_assets_archive = oci_tar_bytes(
        &missing_assets_manifest,
        &[wasm_layer("hello_module.wasm", &fixture_wasm())],
    );
    let err = loader
        .install(&bus, &missing_assets_archive, &[])
        .await
        .expect_err("missing declared assets dir must fail");
    assert!(err.contains("assets") || err.contains("ui"), "{err}");

    let wasm = fixture_wasm();
    let ui_manifest = serde_json::json!({
        "id": "local/ui-mod",
        "version": "0.2.0",
        "protocol": PROTOCOL_VERSION,
        "wasm": "hello_module.wasm",
        "assets": "ui"
    })
    .to_string();
    let ui_archive = oci_tar_bytes(
        &ui_manifest,
        &[
            wasm_layer("hello_module.wasm", &wasm),
            assets_layer(
                "ui",
                &[
                    (
                        "index.html",
                        b"<!doctype html><html><body>hi</body></html>".as_slice(),
                    ),
                    ("assets/app.js", b"console.log('ok');".as_slice()),
                ],
            ),
        ],
    );
    let report = loader
        .install(&bus, &ui_archive, &[])
        .await
        .expect("ui install succeeds");
    assert!(report.enabled);

    let headless_manifest = serde_json::json!({
        "id": "local/headless-mod",
        "version": "0.2.0",
        "protocol": PROTOCOL_VERSION,
        "wasm": "headless.wasm"
    })
    .to_string();
    let headless_archive = oci_tar_bytes(&headless_manifest, &[wasm_layer("headless.wasm", &wasm)]);
    loader
        .install(&bus, &headless_archive, &[])
        .await
        .expect("headless install succeeds");

    let peer_manifest = loader.peer_manifest().expect("peer manifest");
    assert_eq!(peer_manifest.modules.len(), 2);
    let ui_entry = peer_manifest
        .modules
        .iter()
        .find(|m| m.id == "local/ui-mod")
        .expect("local/ui-mod distributed");
    assert!(!ui_entry.wasm_sha256.is_empty());
    assert!(ui_entry.wasm_size > 0);
    let assets_sha = ui_entry
        .assets_sha256
        .as_ref()
        .expect("assets_sha256 present");
    assert_eq!(assets_sha.len(), 64);

    let headless_entry = peer_manifest
        .modules
        .iter()
        .find(|m| m.id == "local/headless-mod")
        .expect("local/headless-mod distributed");
    assert!(headless_entry.assets_sha256.is_none());
}

#[cfg(unix)]
#[test]
fn seed_module_from_dir_copies_assets_and_rejects_symlinks() {
    use ride_kernel::module::{seed_module_from_dir, storage_key};
    let tmp = tempfile::tempdir().expect("temp");
    let src = tmp.path().join("src-module");
    std::fs::create_dir_all(src.join("ui/assets")).unwrap();
    std::fs::write(src.join("mod.wasm"), b"fake-wasm").unwrap();
    std::fs::write(tmp.path().join("secret.txt"), b"secret").unwrap();
    std::fs::write(
        src.join("module.json"),
        serde_json::json!({
            "id": "local/seeded-mod",
            "version": "0.2.0",
            "protocol": PROTOCOL_VERSION,
            "wasm": "mod.wasm",
            "assets": "ui"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(src.join("ui/entry.js"), b"export function mount(){}").unwrap();
    std::fs::write(src.join("ui/assets/style.css"), b"body{}").unwrap();

    let home = tmp.path().join("home");
    let paths = RidePaths::new(&home);
    seed_module_from_dir(&paths, &src).expect("seed succeeds");
    let sk = storage_key("local/seeded-mod");
    assert!(
        paths
            .root()
            .join(format!("modules/{sk}/code/ui/entry.js"))
            .is_file()
    );
    assert!(
        paths
            .root()
            .join(format!("modules/{sk}/code/ui/assets/style.css"))
            .is_file()
    );

    // Symlink inside assets must be rejected.
    let bad_src = tmp.path().join("bad-module");
    std::fs::create_dir_all(bad_src.join("ui")).unwrap();
    std::fs::write(bad_src.join("mod.wasm"), b"fake-wasm").unwrap();
    std::fs::write(
        bad_src.join("module.json"),
        serde_json::json!({
            "id": "local/bad-mod",
            "version": "0.2.0",
            "protocol": PROTOCOL_VERSION,
            "wasm": "mod.wasm",
            "assets": "ui"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(bad_src.join("ui/entry.js"), b"export function mount(){}").unwrap();
    std::os::unix::fs::symlink(tmp.path().join("secret.txt"), bad_src.join("ui/leak.txt")).unwrap();

    let err = seed_module_from_dir(&paths, &bad_src).expect_err("symlink must be refused");
    assert!(err.contains("symlink"), "{err}");
}
