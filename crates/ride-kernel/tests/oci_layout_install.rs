//! Phase 1 verification: OCI Image Layout directory and `.oci.tar` /
//! `.oci.tar.gz` installation (path and bytes), plus strict
//! manifest/config/layer/tar.gz validation.

use std::io::Write as _;
use std::sync::Arc;

use flate2::Compression;
use flate2::write::GzEncoder;
use ride_kernel::bundle::{BundleSource, ModuleLoader, sha256_hex};
use ride_kernel::{DangerousPermission, ModuleTarget, Orchestrator, RidePaths, WasmRuntime};
use serde_json::json;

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
    std::fs::read(&artifact).expect("read hello_bundle.wasm")
}

fn build_ui_tar_gz(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut gz_buf = Vec::new();
    {
        let gz = GzEncoder::new(&mut gz_buf, Compression::default());
        let mut builder = tar::Builder::new(gz);
        for (rel, data) in files {
            let mut hdr = tar::Header::new_ustar();
            hdr.set_size(data.len() as u64);
            hdr.set_mode(0o644);
            hdr.set_cksum();
            builder.append_data(&mut hdr, *rel, *data).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
    }
    gz_buf
}

fn write_oci_layout(
    layout_dir: &std::path::Path,
    protocol: &str,
    include_extra_layer: bool,
) -> String {
    let wasm = fixture_wasm();
    let ui_gz = build_ui_tar_gz(&[("entry.js", b"export function mount() { return () => {}; }")]);
    let config_json = json!({
        "name": "hello-oci",
        "version": "0.1.0",
        "protocol": protocol,
        "modules": [{
            "name": "hello-oci-mod",
            "version": "0.1.0",
            "target": "kernel",
            "phase": "extension",
            "permissions": { "dangerous": ["host_fs"] },
            "wasm": "hello.wasm",
            "ui": {
                "trust": "sandboxed",
                "mode": "esm",
                "assets": "ui/hello",
                "entry": "ui/hello/entry.js",
                "routes": [{ "path": "/hello", "title": "Hello" }]
            }
        }]
    });
    let config_bytes = serde_json::to_vec_pretty(&config_json).unwrap();

    let blobs_dir = layout_dir.join("blobs/sha256");
    std::fs::create_dir_all(&blobs_dir).unwrap();

    let cfg_sha = sha256_hex(&config_bytes);
    let wasm_sha = sha256_hex(&wasm);
    let ui_sha = sha256_hex(&ui_gz);
    std::fs::write(blobs_dir.join(&cfg_sha), &config_bytes).unwrap();
    std::fs::write(blobs_dir.join(&wasm_sha), &wasm).unwrap();
    std::fs::write(blobs_dir.join(&ui_sha), &ui_gz).unwrap();

    let mut layers = vec![
        json!({
            "mediaType": "application/wasm",
            "digest": format!("sha256:{wasm_sha}"),
            "size": wasm.len(),
            "annotations": {
                "org.opencontainers.image.title": "hello.wasm",
                "dev.ride.role": "module-wasm",
                "dev.ride.targets": "kernel",
                "dev.ride.modules": "hello-oci-mod"
            }
        }),
        json!({
            "mediaType": "application/vnd.ride.ui.v1.tar+gzip",
            "digest": format!("sha256:{ui_sha}"),
            "size": ui_gz.len(),
            "annotations": {
                "org.opencontainers.image.title": "ui/hello.tar.gz",
                "dev.ride.role": "module-ui",
                "dev.ride.targets": "ui",
                "dev.ride.modules": "hello-oci-mod",
                "dev.ride.ui.prefix": "ui/hello"
            }
        }),
    ];
    if include_extra_layer {
        let extra = b"sneaky";
        let extra_sha = sha256_hex(extra);
        std::fs::write(blobs_dir.join(&extra_sha), extra).unwrap();
        layers.push(json!({
            "mediaType": "application/wasm",
            "digest": format!("sha256:{extra_sha}"),
            "size": extra.len(),
            "annotations": {
                "org.opencontainers.image.title": "extra.wasm",
                "dev.ride.role": "module-wasm",
                "dev.ride.targets": "kernel",
                "dev.ride.modules": "sneaky-mod"
            }
        }));
    }

    let manifest = json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "artifactType": "application/vnd.ride.bundle.v1",
        "config": {
            "mediaType": "application/vnd.ride.bundle.config.v1+json",
            "digest": format!("sha256:{cfg_sha}"),
            "size": config_bytes.len()
        },
        "layers": layers,
        "annotations": {
            "org.opencontainers.image.title": "hello-oci",
            "org.opencontainers.image.version": "0.1.0",
            "dev.ride.bundle.name": "hello-oci",
            "dev.ride.protocol": protocol
        }
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();
    let manifest_sha = sha256_hex(&manifest_bytes);
    std::fs::write(blobs_dir.join(&manifest_sha), &manifest_bytes).unwrap();
    std::fs::write(
        layout_dir.join("oci-layout"),
        r#"{"imageLayoutVersion":"1.0.0"}"#,
    )
    .unwrap();
    let index = json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.index.v1+json",
        "manifests": [{
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "digest": format!("sha256:{manifest_sha}"),
            "size": manifest_bytes.len()
        }]
    });
    std::fs::write(
        layout_dir.join("index.json"),
        serde_json::to_vec_pretty(&index).unwrap(),
    )
    .unwrap();
    manifest_sha
}

fn archive_dir_to_tar(src_dir: &std::path::Path, tar_path: &std::path::Path) {
    let file = std::fs::File::create(tar_path).unwrap();
    let mut builder = tar::Builder::new(file);
    builder.append_dir_all(".", src_dir).unwrap();
    builder.finish().unwrap();
}

#[tokio::test]
async fn installs_from_oci_layout_dir_and_oci_tar() {
    let tmp = tempfile::tempdir().unwrap();
    let layout_dir = tmp.path().join("hello.oci");
    let manifest_sha = write_oci_layout(&layout_dir, ride_kernel::wasm::PROTOCOL_VERSION, false);

    let home1 = tmp.path().join("home1");
    let paths1 = RidePaths::new(&home1);
    let runtime = WasmRuntime::new().unwrap();
    let loader1 = Arc::new(ModuleLoader::new(ride_kernel::bundle::LoaderContext::new(
        runtime.clone(),
        paths1.clone(),
        ModuleTarget::Kernel,
    )));
    let orch1 = Orchestrator::new();
    let approve = std::collections::BTreeMap::from([(
        "hello-oci-mod".to_string(),
        vec![DangerousPermission::HostFs],
    )]);
    let report = loader1
        .install_oci_layout(&orch1.bus(), &layout_dir, &approve)
        .await
        .expect("install from oci dir");
    assert!(report.installed && report.enabled);
    assert!(
        home1
            .join("bundles/hello-oci/code/ui/hello/entry.js")
            .is_file()
    );
    let views = loader1.list_views().unwrap();
    assert!(matches!(
        &views[0].source,
        BundleSource::Oci { digest, .. } if digest == &format!("sha256:{manifest_sha}")
    ));

    // Also verify `.oci.tar` install path.
    let tar_path = tmp.path().join("hello-oci-0.1.0.oci.tar");
    archive_dir_to_tar(&layout_dir, &tar_path);
    let home2 = tmp.path().join("home2");
    let loader2 = Arc::new(ModuleLoader::new(ride_kernel::bundle::LoaderContext::new(
        runtime,
        RidePaths::new(&home2),
        ModuleTarget::Kernel,
    )));
    let orch2 = Orchestrator::new();
    let approve2 = std::collections::BTreeMap::from([(
        "hello-oci-mod".to_string(),
        vec![DangerousPermission::HostFs],
    )]);
    let report2 = loader2
        .install_path(&orch2.bus(), &tar_path, &approve2)
        .await
        .expect("install from .oci.tar");
    assert!(report2.installed && report2.enabled);
    assert!(
        home2
            .join("bundles/hello-oci/code/ui/hello/entry.js")
            .is_file()
    );
}

#[tokio::test]
async fn rejects_incompatible_protocol_unreferenced_layers_and_corrupt_blobs() {
    let tmp = tempfile::tempdir().unwrap();
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    let loader = Arc::new(ModuleLoader::new(ride_kernel::bundle::LoaderContext::new(
        runtime,
        RidePaths::new(tmp.path().join("home")),
        ModuleTarget::Kernel,
    )));

    let bad_proto = tmp.path().join("bad-proto.oci");
    write_oci_layout(&bad_proto, "99.0.0", false);
    let err = loader
        .install_oci_layout(&orch.bus(), &bad_proto, &Default::default())
        .await
        .unwrap_err();
    assert!(err.contains("99.0.0"), "{err}");

    let extra_layer = tmp.path().join("extra.oci");
    write_oci_layout(&extra_layer, ride_kernel::wasm::PROTOCOL_VERSION, true);
    let err = loader
        .install_oci_layout(&orch.bus(), &extra_layer, &Default::default())
        .await
        .unwrap_err();
    assert!(err.contains("unreferenced layer"), "{err}");

    let corrupt = tmp.path().join("corrupt.oci");
    let manifest_sha = write_oci_layout(&corrupt, ride_kernel::wasm::PROTOCOL_VERSION, false);
    let manifest_path = corrupt.join("blobs/sha256").join(&manifest_sha);
    let mut bytes = std::fs::read(&manifest_path).unwrap();
    bytes.push(b' ');
    std::fs::write(&manifest_path, bytes).unwrap();
    let err = loader
        .install_oci_layout(&orch.bus(), &corrupt, &Default::default())
        .await
        .unwrap_err();
    assert!(
        err.contains("digest mismatch") || err.contains("size mismatch"),
        "{err}"
    );
}

#[tokio::test]
async fn installs_from_oci_tar_and_tar_gz_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let layout_dir = tmp.path().join("hello.oci");
    write_oci_layout(&layout_dir, ride_kernel::wasm::PROTOCOL_VERSION, false);
    let tar_path = tmp.path().join("hello-oci.oci.tar");
    archive_dir_to_tar(&layout_dir, &tar_path);
    let tar_bytes = std::fs::read(&tar_path).unwrap();

    let gz_bytes = {
        let mut gz = Vec::new();
        {
            let mut encoder = GzEncoder::new(&mut gz, Compression::default());
            encoder.write_all(&tar_bytes).unwrap();
            encoder.finish().unwrap();
        }
        gz
    };
    assert!(gz_bytes.starts_with(&[0x1f, 0x8b]));

    for (label, bytes) in [
        ("tar", tar_bytes.as_slice()),
        ("tar.gz", gz_bytes.as_slice()),
    ] {
        let home = tmp.path().join(label);
        let loader = Arc::new(ModuleLoader::new(ride_kernel::bundle::LoaderContext::new(
            WasmRuntime::new().unwrap(),
            RidePaths::new(&home),
            ModuleTarget::Kernel,
        )));
        let orch = Orchestrator::new();
        let approve = std::collections::BTreeMap::from([(
            "hello-oci-mod".to_string(),
            vec![DangerousPermission::HostFs],
        )]);
        let report = loader
            .install(&orch.bus(), bytes, &approve)
            .await
            .unwrap_or_else(|err| panic!("install {label} bytes: {err}"));
        assert!(report.installed && report.enabled, "{label}: {report:?}");
        assert!(
            home.join("bundles/hello-oci/code/ui/hello/entry.js")
                .is_file()
        );
    }
}

#[tokio::test]
async fn rejects_zip_and_garbage_install_payloads() {
    let tmp = tempfile::tempdir().unwrap();
    let loader = Arc::new(ModuleLoader::new(ride_kernel::bundle::LoaderContext::new(
        WasmRuntime::new().unwrap(),
        RidePaths::new(tmp.path().join("home")),
        ModuleTarget::Kernel,
    )));
    let orch = Orchestrator::new();

    let zip_bytes = b"PK\x03\x04not-an-oci-archive";
    let err = loader
        .install(&orch.bus(), zip_bytes, &Default::default())
        .await
        .unwrap_err();
    assert!(err.contains("got a zip archive"), "{err}");

    let err = loader
        .install(&orch.bus(), b"not an archive at all", &Default::default())
        .await
        .unwrap_err();
    assert!(!err.is_empty());

    let zip_path = tmp.path().join("hello-bundle.zip");
    std::fs::write(&zip_path, zip_bytes).unwrap();
    let err = loader
        .install_path(&orch.bus(), &zip_path, &Default::default())
        .await
        .unwrap_err();
    assert!(err.contains("is not an OCI bundle"), "{err}");
    assert!(err.contains(".oci.tar"), "{err}");
}
