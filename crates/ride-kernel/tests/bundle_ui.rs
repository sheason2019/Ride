#[path = "common/oci_tar.rs"]
#[allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]
mod oci_tar;

use std::sync::Arc;

use oci_tar::{assets_layer, oci_tar_bytes, read_tar_gz_entries, wasm_layer};
use ride_kernel::bundle::{ModuleLoader, seed_bundle_from_dir};
use ride_kernel::wasm::BundleManifest;
use ride_kernel::{NodeRole, Orchestrator, RidePaths, WasmRuntime};

fn fixture_wasm() -> Vec<u8> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello-bundle");
    let artifact = dir.join("target/wasm32-wasip2/release/hello_bundle.wasm");
    if !artifact.is_file() {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&dir)
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip2"])
            .output()
            .expect("cargo runs for hello-bundle");
        assert!(
            output.status.success(),
            "hello-bundle failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::read(&artifact).expect("hello_bundle.wasm")
}

#[test]
fn assets_manifest_validation_enforces_relative_confinement() {
    let valid = serde_json::json!({
        "name": "persona-bundle",
        "version": "0.2.0",
        "protocol": "0.2.0",
        "modules": [{
            "name": "persona",
            "version": "0.2.0",
            "phase": "extension",
            "wasm": "persona.wasm",
            "assets": "assets/persona",
            "capabilities": ["agent.read", "ext.http:persona"]
        }]
    })
    .to_string();
    let parsed = BundleManifest::parse(&valid).expect("valid assets manifest");
    assert_eq!(parsed.modules[0].assets.as_deref(), Some("assets/persona"));
    assert_eq!(
        parsed.modules[0].capabilities,
        vec!["agent.read", "ext.http:persona"]
    );

    for bad in [
        // parent traversal
        serde_json::json!({
            "name": "bad",
            "version": "0.2.0",
            "protocol": "0.2.0",
            "modules": [{
                "name": "m",
                "version": "0.2.0",
                "phase": "extension",
                "wasm": "m.wasm",
                "assets": "../ui"
            }]
        }),
        // absolute path
        serde_json::json!({
            "name": "bad",
            "version": "0.2.0",
            "protocol": "0.2.0",
            "modules": [{
                "name": "m",
                "version": "0.2.0",
                "phase": "extension",
                "wasm": "m.wasm",
                "assets": "/etc/passwd"
            }]
        }),
        // empty assets
        serde_json::json!({
            "name": "bad",
            "version": "0.2.0",
            "protocol": "0.2.0",
            "modules": [{
                "name": "m",
                "version": "0.2.0",
                "phase": "extension",
                "wasm": "m.wasm",
                "assets": ""
            }]
        }),
    ] {
        assert!(
            BundleManifest::parse(&bad.to_string()).is_err(),
            "expected err for {bad}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn install_checks_assets_and_distributes_deterministic_peer_blobs() {
    let home = tempfile::tempdir().expect("temp home");
    let paths = RidePaths::new(home.path().join(".ride"));
    let runtime = WasmRuntime::new().expect("runtime");
    let loader = Arc::new(ModuleLoader::new(ride_kernel::bundle::LoaderContext::new(
        runtime,
        paths,
        NodeRole::Center,
    )));
    let orch = Orchestrator::new().with_loader(Arc::clone(&loader));
    let bus = orch.bus();

    let missing_assets_manifest = serde_json::json!({
        "name": "assets-bundle",
        "version": "0.2.0",
        "protocol": "0.2.0",
        "modules": [{
            "name": "ui-mod",
            "version": "0.2.0",
            "phase": "extension",
            "wasm": "hello_bundle.wasm",
            "assets": "ui"
        }]
    })
    .to_string();

    let missing_assets_archive = oci_tar_bytes(
        &missing_assets_manifest,
        &[wasm_layer("hello_bundle.wasm", &fixture_wasm(), "ui-mod")],
    );
    let err = loader
        .install(&bus, &missing_assets_archive, &Default::default())
        .await
        .expect_err("missing declared assets dir must fail");
    assert!(err.contains("assets") || err.contains("ui"), "{err}");

    let good_manifest = serde_json::json!({
        "name": "assets-bundle",
        "version": "0.2.0",
        "protocol": "0.2.0",
        "modules": [{
            "name": "ui-mod",
            "version": "0.2.0",
            "phase": "extension",
            "wasm": "hello_bundle.wasm",
            "assets": "ui",
            "capabilities": ["agent.read"]
        }, {
            "name": "headless-mod",
            "version": "0.2.0",
            "phase": "extension",
            "wasm": "headless.wasm"
        }]
    })
    .to_string();

    let wasm = fixture_wasm();
    let good_archive = oci_tar_bytes(
        &good_manifest,
        &[
            wasm_layer("hello_bundle.wasm", &wasm, "ui-mod"),
            wasm_layer("headless.wasm", &wasm, "headless-mod"),
            assets_layer(
                "ui",
                &[
                    (
                        "index.html",
                        b"<!doctype html><html><body>hi</body></html>".as_slice(),
                    ),
                    ("assets/app.js", b"console.log('ok');".as_slice()),
                ],
                "ui-mod",
            ),
        ],
    );
    let report = loader
        .install(&bus, &good_archive, &Default::default())
        .await
        .expect("install succeeds");
    assert!(report.enabled);

    let peer_manifest = loader.peer_manifest().expect("peer manifest");
    assert_eq!(peer_manifest.modules.len(), 2);
    let ui_entry = peer_manifest
        .modules
        .iter()
        .find(|m| m.manifest.name == "ui-mod")
        .expect("ui-mod distributed");
    assert!(!ui_entry.wasm_sha256.is_empty());
    assert!(ui_entry.wasm_size > 0);
    let assets_sha = ui_entry
        .assets_sha256
        .as_ref()
        .expect("assets_sha256 present");
    assert!(ui_entry.assets_size.unwrap_or(0) > 0);

    let blob = loader
        .peer_blob(assets_sha)
        .expect("peer_blob succeeds")
        .expect("assets blob found");
    assert!(blob.starts_with(b"\x1f\x8b"), "assets blob is a tar.gz");
    let entries = read_tar_gz_entries(&blob);
    let names: Vec<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, vec!["assets/app.js", "index.html"]);

    let headless_entry = peer_manifest
        .modules
        .iter()
        .find(|m| m.manifest.name == "headless-mod")
        .expect("headless-mod distributed");
    assert!(headless_entry.assets_sha256.is_none());
}

#[cfg(unix)]
#[test]
fn seed_bundle_from_dir_copies_assets_and_rejects_symlinks() {
    let tmp = tempfile::tempdir().expect("temp");
    let src = tmp.path().join("src-bundle");
    std::fs::create_dir_all(src.join("ui/assets")).unwrap();
    std::fs::write(src.join("mod.wasm"), b"fake-wasm").unwrap();
    std::fs::write(tmp.path().join("secret.txt"), b"secret").unwrap();
    std::fs::write(
        src.join("bundle.json"),
        serde_json::json!({
            "name": "seeded-ui",
            "version": "0.2.0",
            "protocol": "0.2.0",
            "modules": [{
                "name": "seeded-mod",
                "version": "0.2.0",
                "phase": "extension",
                "wasm": "mod.wasm",
                "assets": "ui"
            }]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(src.join("ui/entry.js"), b"export function mount(){}").unwrap();
    std::fs::write(src.join("ui/assets/style.css"), b"body{}").unwrap();

    let home = tmp.path().join("home");
    let paths = RidePaths::new(&home);
    seed_bundle_from_dir(&paths, &src).expect("seed succeeds");
    assert!(
        paths
            .root()
            .join("bundles/seeded-ui/code/ui/entry.js")
            .is_file()
    );
    assert!(
        paths
            .root()
            .join("bundles/seeded-ui/code/ui/assets/style.css")
            .is_file()
    );

    // Symlink inside assets must be rejected.
    let bad_src = tmp.path().join("bad-bundle");
    std::fs::create_dir_all(bad_src.join("ui")).unwrap();
    std::fs::write(bad_src.join("mod.wasm"), b"fake-wasm").unwrap();
    std::fs::write(
        bad_src.join("bundle.json"),
        serde_json::json!({
            "name": "bad-ui",
            "version": "0.2.0",
            "protocol": "0.2.0",
            "modules": [{
                "name": "bad-mod",
                "version": "0.2.0",
                "phase": "extension",
                "wasm": "mod.wasm",
                "assets": "ui"
            }]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(bad_src.join("ui/entry.js"), b"export function mount(){}").unwrap();
    std::os::unix::fs::symlink(tmp.path().join("secret.txt"), bad_src.join("ui/leak.txt")).unwrap();

    let err = seed_bundle_from_dir(&paths, &bad_src).expect_err("symlink must be refused");
    assert!(err.contains("symlink"), "{err}");
}
