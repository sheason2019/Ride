#[path = "common/oci_tar.rs"]
#[allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]
mod oci_tar;

use std::sync::Arc;

use oci_tar::{oci_tar_bytes, read_tar_gz_entries, ui_layer, wasm_layer};
use ride_kernel::bundle::{ModuleLoader, seed_bundle_from_dir};
use ride_kernel::wasm::BundleManifest;
use ride_kernel::{ModuleTarget, Orchestrator, RidePaths, WasmRuntime};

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
fn ui_manifest_validation_enforces_paths_modes_and_routes() {
    let valid_esm = serde_json::json!({
        "name": "persona-bundle",
        "version": "0.1.0",
        "protocol": "0.1.0",
        "modules": [{
            "name": "persona-ui",
            "version": "0.1.0",
            "target": "kernel",
            "phase": "extension",
            "ui": {
                "trust": "trusted",
                "mode": "esm",
                "assets": "ui",
                "entry": "ui/entry.js",
                "capabilities": ["agent.read", "ext.http:persona"],
                "routes": [{
                    "path": "/persona",
                    "title": "Persona",
                    "placement": "agent_action",
                    "icon": "person"
                }],
                "devUrl": "http://localhost:5174/entry.js"
            }
        }]
    })
    .to_string();
    let parsed = BundleManifest::parse(&valid_esm).expect("valid esm ui manifest");
    let ui = parsed.modules[0].ui.as_ref().unwrap();
    assert_eq!(ui.entry_rel_to_assets(), "entry.js");
    assert_eq!(
        ui.dev_url.as_deref(),
        Some("http://localhost:5174/entry.js")
    );

    for bad in [
        // entry outside assets
        serde_json::json!({
            "name": "bad",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "modules": [{
                "name": "m",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "ui": { "trust": "trusted", "mode": "esm", "assets": "ui", "entry": "other/entry.js" }
            }]
        }),
        // traversal
        serde_json::json!({
            "name": "bad",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "modules": [{
                "name": "m",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "ui": { "trust": "sandboxed", "mode": "iframe", "assets": "../ui", "entry": "../ui/index.html" }
            }]
        }),
        // esm mode with .html entry
        serde_json::json!({
            "name": "bad",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "modules": [{
                "name": "m",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "ui": { "trust": "trusted", "mode": "esm", "assets": "ui", "entry": "ui/index.html" }
            }]
        }),
        // iframe mode with .js entry
        serde_json::json!({
            "name": "bad",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "modules": [{
                "name": "m",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "ui": { "trust": "sandboxed", "mode": "iframe", "assets": "ui", "entry": "ui/entry.js" }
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
async fn install_checks_ui_entry_and_distributes_deterministic_ui_blob() {
    let home = tempfile::tempdir().expect("temp home");
    let paths = RidePaths::new(home.path().join(".ride"));
    let runtime = WasmRuntime::new().expect("runtime");
    let loader = Arc::new(ModuleLoader::new(ride_kernel::bundle::LoaderContext::new(
        runtime,
        paths,
        ModuleTarget::Kernel,
    )));
    let orch = Orchestrator::new().with_loader(Arc::clone(&loader));
    let bus = orch.bus();

    let bad_manifest = serde_json::json!({
        "name": "ui-bundle",
        "version": "0.1.0",
        "protocol": "0.1.0",
        "modules": [{
            "name": "ui-mod",
            "version": "0.1.0",
            "target": "kernel",
            "phase": "extension",
            "ui": {
                "trust": "sandboxed",
                "mode": "iframe",
                "assets": "ui",
                "entry": "ui/index.html",
                "routes": [{ "path": "/main", "title": "Main", "placement": "sidebar" }]
            }
        }]
    })
    .to_string();

    let missing_entry_archive = oci_tar_bytes(
        &bad_manifest,
        &[ui_layer(
            "ui",
            &[("other.html", b"<html></html>".as_slice())],
            "ui-mod",
        )],
    );
    let err = loader
        .install(&bus, &missing_entry_archive, &[])
        .await
        .expect_err("missing ui.entry must fail");
    assert!(err.contains("declared entry"), "{err}");

    let good_manifest = serde_json::json!({
        "name": "ui-bundle",
        "version": "0.1.0",
        "protocol": "0.1.0",
        "modules": [{
            "name": "ui-mod",
            "version": "0.1.0",
            "target": "kernel",
            "phase": "extension",
            "ui": {
                "trust": "sandboxed",
                "mode": "iframe",
                "assets": "ui",
                "entry": "ui/index.html",
                "capabilities": ["agent.read"],
                "routes": [{ "path": "/main", "title": "Main", "placement": "sidebar" }]
            }
        }, {
            "name": "legacy-backend",
            "version": "0.1.0",
            "target": "kernel",
            "phase": "extension",
            "wasm": "hello_bundle.wasm"
        }]
    })
    .to_string();

    let good_archive = oci_tar_bytes(
        &good_manifest,
        &[
            wasm_layer(
                "hello_bundle.wasm",
                &fixture_wasm(),
                "kernel",
                "legacy-backend",
            ),
            ui_layer(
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
        .install(&bus, &good_archive, &[])
        .await
        .expect("install succeeds");
    assert!(report.enabled);

    let client_manifest = loader.client_manifest().expect("client manifest");
    assert_eq!(client_manifest.modules.len(), 1);
    let entry = &client_manifest.modules[0];
    assert_eq!(entry.manifest.name, "ui-mod");
    assert_eq!(entry.sha256, "");
    assert_eq!(entry.size, 0);
    let ui_sha = entry.ui_sha256.as_ref().expect("ui_sha256 present");
    assert!(entry.ui_size.unwrap_or(0) > 0);
    assert_eq!(entry.ui_routes.len(), 1);
    assert_eq!(entry.ui_routes[0].path, "/main");
    assert_eq!(entry.ui_routes[0].order, 100);
    assert!(!entry.ui_routes[0].is_default);
    assert!(entry.ui_routes[0].title_i18n.is_none());

    let blob = loader
        .client_blob(ui_sha)
        .expect("client_blob succeeds")
        .expect("ui blob found");
    assert!(blob.starts_with(b"\x1f\x8b"), "ui blob is a tar.gz");
    let entries = read_tar_gz_entries(&blob);
    let names: Vec<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, vec!["assets/app.js", "index.html"]);
}

#[cfg(unix)]
#[test]
fn seed_bundle_from_dir_copies_ui_and_rejects_symlinks() {
    let tmp = tempfile::tempdir().expect("temp");
    let src = tmp.path().join("src-bundle");
    std::fs::create_dir_all(src.join("ui/assets")).unwrap();
    std::fs::write(tmp.path().join("secret.txt"), b"secret").unwrap();
    std::fs::write(
        src.join("bundle.json"),
        serde_json::json!({
            "name": "seeded-ui",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "modules": [{
                "name": "seeded-mod",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "ui": {
                    "trust": "trusted",
                    "mode": "esm",
                    "assets": "ui",
                    "entry": "ui/entry.js"
                }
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

    // Symlink inside ui must be rejected.
    let bad_src = tmp.path().join("bad-bundle");
    std::fs::create_dir_all(bad_src.join("ui")).unwrap();
    std::fs::write(
        bad_src.join("bundle.json"),
        serde_json::json!({
            "name": "bad-ui",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "modules": [{
                "name": "bad-mod",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "ui": {
                    "trust": "trusted",
                    "mode": "esm",
                    "assets": "ui",
                    "entry": "ui/entry.js"
                }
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

#[test]
fn ui_manifest_parses_extended_route_slot_and_context_metadata_with_defaults() {
    use ride_kernel::ModuleUiPlacement;

    let raw = serde_json::json!({
        "name": "ext-notes",
        "version": "0.1.0",
        "protocol": "0.1.0",
        "modules": [{
            "name": "notes-ui",
            "version": "0.1.0",
            "target": "kernel",
            "phase": "extension",
            "ui": {
                "trust": "sandboxed",
                "mode": "iframe",
                "assets": "ui",
                "entry": "ui/index.html",
                "shared_context_topics": ["agent.selected", "workspace.cwd"],
                "routes": [
                    {
                        "path": "/notes",
                        "title": "Notes",
                        "title_i18n": { "zh": "笔记", "en": "Notes" },
                        "placement": "sidebar",
                        "icon": "file-text",
                        "order": 10,
                        "is_default": true
                    },
                    {
                        "path": "/slot-panel",
                        "title": "Slot Panel",
                        "placement": "slot"
                    },
                    {
                        "path": "/internal",
                        "title": "Internal",
                        "placement": "hidden"
                    }
                ],
                "slots": [
                    {
                        "slot_id": "sidebar.footer",
                        "title": "Quick Note",
                        "title_i18n": { "zh": "随手记" },
                        "icon": "sticky-note",
                        "route": "/slot-panel",
                        "order": 5
                    }
                ]
            }
        }]
    })
    .to_string();

    let parsed = BundleManifest::parse(&raw).expect("extended ui manifest parses");
    let ui = parsed.modules[0].ui.as_ref().unwrap();
    assert_eq!(
        ui.shared_context_topics,
        vec!["agent.selected", "workspace.cwd"]
    );
    assert_eq!(ui.routes.len(), 3);
    assert_eq!(ui.routes[0].order, 10);
    assert!(ui.routes[0].is_default);
    assert_eq!(
        ui.routes[0]
            .title_i18n
            .as_ref()
            .and_then(|m| m.get("zh"))
            .map(String::as_str),
        Some("笔记")
    );
    assert_eq!(ui.routes[1].placement, ModuleUiPlacement::Slot);
    assert_eq!(ui.routes[1].order, 100);
    assert!(!ui.routes[1].is_default);
    assert_eq!(ui.routes[2].placement, ModuleUiPlacement::Hidden);
    assert_eq!(ui.slots.len(), 1);
    assert_eq!(ui.slots[0].slot_id, "sidebar.footer");
    assert_eq!(ui.slots[0].order, 5);
    assert_eq!(ui.slots[0].route, "/slot-panel");

    // Invalid slot must fail validation.
    let bad_slot = serde_json::json!({
        "name": "bad-slot",
        "version": "0.1.0",
        "protocol": "0.1.0",
        "modules": [{
            "name": "m",
            "version": "0.1.0",
            "target": "kernel",
            "phase": "extension",
            "ui": {
                "mode": "iframe",
                "assets": "ui",
                "entry": "ui/index.html",
                "slots": [{ "slot_id": "s1", "title": "Bad", "route": "relative/path" }]
            }
        }]
    })
    .to_string();
    assert!(BundleManifest::parse(&bad_slot).is_err());
}
