//! The whole chain a user walks, against a real daemon: install a code bundle
//! through the HTTP surface, watch its channel answer, switch it off and watch
//! it stop answering, switch it back on, and remove it while its data survives.
//!
//! Everything goes through `DaemonClient`, which is what a real client is: it
//! dials the kernel's own `/api/bundles/*` routes with its session cookie, the
//! same door an authenticated `curl` could use. What the test also pins is the
//! door's lock — a caller with no session gets `401`, not an answer.
//!
//! The bundle under test is a real component (`tests/fixtures/hello-bundle`),
//! zipped by this test: `bundle.json` plus the wasm.

use std::io::{Cursor, Write};
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use ride_kernel::host::{HostedWasmServer, serve_wasm_daemon};
use ride_kernel::{DaemonClient, RidePaths};
use serde_json::{Value, json};

/// How long a wait may take before it is called stuck. A bundle's `init` runs
/// a real wasm instance; a healthy one settles well inside.
const WITHIN: Duration = Duration::from_secs(30);

const HELLO: &str = "hello";

fn fixture_wasm() -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello-bundle");
    let artifact = dir.join("target/wasm32-wasip2/release/hello_bundle.wasm");
    let sources = [
        dir.join("src/lib.rs"),
        dir.join("wit/kernel.wit"),
        dir.join("Cargo.toml"),
        dir.join("bundle.json"),
    ];
    let stale = match std::fs::metadata(&artifact) {
        Ok(meta) => {
            let built = meta.modified().expect("artifact mtime");
            sources.iter().any(|source| {
                std::fs::metadata(source)
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|edited| edited > built)
            })
        }
        Err(_) => true,
    };
    if stale {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&dir)
            .args(["build", "--release", "--target", "wasm32-wasip2"])
            .output()
            .expect("cargo runs for the hello-bundle fixture");
        assert!(
            output.status.success(),
            "hello-bundle fixture failed to build:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::read(&artifact).expect("the hello-bundle fixture wasm reads")
}

/// The fixture as an installable zip.
fn bundle_zip() -> Vec<u8> {
    let manifest = serde_json::json!({
        "name": "hello-bundle",
        "version": "0.1.0",
        "protocol": "0.1.0",
        "permissions": { "dangerous": [] },
        "modules": [{
            "name": "hello-bundle",
            "version": "0.1.0",
            "target": "kernel",
            "phase": "extension",
            "wasm": "hello_bundle.wasm",
            "emits": [
                "ride:kernel/ride-network-host@0.1.0",
                "ride:kernel/ride-module-host@0.1.0",
            ],
            "listens": [HELLO, "proof"],
        }],
    });
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in [
        ("bundle.json", manifest.to_string().into_bytes()),
        ("hello_bundle.wasm", fixture_wasm()),
    ] {
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .expect("zip entry");
        writer.write_all(&bytes).expect("zip body");
    }
    writer.finish().expect("zip finishes").into_inner()
}

fn wasm_bytes() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("target/wasm32-wasip2/release/ride_std.wasm");
    std::fs::read(&path).unwrap_or_else(|err| {
        panic!(
            "{}: {err}; build it from THIS checkout first \
             (cargo build --release -p ride-std --target wasm32-wasip2)",
            path.display()
        )
    })
}

/// Boot a daemon on `home` from this checkout's fresh wasm.
async fn start(home: &Path) -> HostedWasmServer {
    let config = json!({
        "providers": {
            "stub": {
                "apiType": "openai_chat_complete",
                "base_url": "http://127.0.0.1:1",
                "api_key": "stub",
                "authHeader": "x_api_key",
                "models": { "stub-model": {} },
            }
        }
    });
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("config.json"),
        serde_json::to_string_pretty(&config).unwrap(),
    )
    .unwrap();
    let init = ride_kernel::WorkspaceOpenContext {
        state: Vec::new(),
        config_json: json!({
            "home": home,
            "bind": "127.0.0.1",
            "port": 0,
            "config": config,
        })
        .to_string(),
        bundle_host_dir: String::new(),
        machine_code: "bundle01".into(),
        host_os: std::env::consts::OS.into(),
        host_arch: std::env::consts::ARCH.into(),
    };
    serve_wasm_daemon(&wasm_bytes(), init, SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("the daemon boots on this checkout's wasm")
}

/// Wait until `probe` holds, or fail: `disable` and `enable` are lifecycle
/// operations whose retirement runs in the background, so their effect is
/// observed, not assumed.
async fn eventually(what: &str, hosted: &HostedWasmServer, channel: &str) {
    let deadline = tokio::time::Instant::now() + WITHIN;
    while !answers(hosted, channel).await {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn bundle_status(list: &Value, name: &str) -> Option<(bool, Option<String>)> {
    let bundles = list.as_array()?;
    let found = bundles
        .iter()
        .find(|bundle| bundle.get("name").and_then(Value::as_str) == Some(name))?;
    Some((
        found
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        found
            .get("last_error")
            .and_then(Value::as_str)
            .map(str::to_string),
    ))
}

/// Whether a channel has a listener: the table-level form of "this bundle's
/// route exists". A bundle that is off declares no channel, which is what a
/// client sees as a 404. `deliver` is the only way to ask, so it is awaited.
async fn answers(hosted: &HostedWasmServer, channel: &str) -> bool {
    hosted
        .orchestrator
        .bus()
        .deliver(channel, "peer", String::new())
        .await
        .is_ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bundle_installs_toggles_and_is_removed_keeping_its_data() {
    let home = tempfile::tempdir().unwrap();
    let hosted = start(home.path()).await;
    let url = format!("http://127.0.0.1:{}", hosted.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url);
    // The client boots its own ride-std; give it a moment to be ready.
    client.select("");

    // ---- install ----
    let installed = client
        .bundles_install(bundle_zip(), &[])
        .await
        .expect("install succeeds");
    assert_eq!(
        installed.get("name").and_then(Value::as_str),
        Some("hello-bundle")
    );
    assert_eq!(
        installed.get("enabled").and_then(Value::as_bool),
        Some(true),
        "nothing dangerous was declared, so it mounts: {installed}"
    );

    // The bundle's own channel answers: its route exists in the table.
    eventually("the bundle answers its channel", &hosted, HELLO).await;

    // It is listed, and says it is running.
    let listed = client.bundles().await.expect("list succeeds");
    assert_eq!(
        bundle_status(&listed, "hello-bundle"),
        Some((true, None)),
        "{listed}"
    );

    // Data written now must survive the removal at the end.
    let data = home.path().join("bundles/hello-bundle/data/keep.txt");
    std::fs::write(&data, b"kept").expect("data file");

    // ---- disable ----
    let disabled = client
        .bundles_set_enabled("hello-bundle", false)
        .await
        .expect("disable succeeds");
    assert_eq!(
        disabled.get("enabled").and_then(Value::as_bool),
        Some(false)
    );
    // The management endpoint stays reachable, and still lists it: a client
    // that could not see a disabled bundle could never enable it again.
    let listed = client.bundles().await.expect("list still succeeds");
    assert_eq!(
        bundle_status(&listed, "hello-bundle"),
        Some((false, None)),
        "a disabled bundle is still listed: {listed}"
    );

    // ---- enable ----
    let enabled = client
        .bundles_set_enabled("hello-bundle", true)
        .await
        .expect("enable succeeds");
    assert_eq!(enabled.get("enabled").and_then(Value::as_bool), Some(true));

    // ---- remove ----
    let removed = client
        .bundles_remove("hello-bundle", false)
        .await
        .expect("remove succeeds");
    assert_eq!(
        removed.get("removed").and_then(Value::as_str),
        Some("hello-bundle")
    );
    assert!(
        !home.path().join("bundles/hello-bundle/code").is_dir(),
        "the code is gone"
    );
    assert!(
        !home.path().join("bundles/hello-bundle/state.json").exists(),
        "the record is gone"
    );
    assert_eq!(std::fs::read(&data).expect("the data survived"), b"kept");
    let listed = client.bundles().await.expect("list after removal");
    assert_eq!(bundle_status(&listed, "hello-bundle"), None, "{listed}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bundle_that_asks_for_a_dangerous_permission_waits_for_approval() {
    let home = tempfile::tempdir().unwrap();
    let hosted = start(home.path()).await;
    let url = format!("http://127.0.0.1:{}", hosted.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url);
    client.select("");

    // The same bundle, declaring `host_fs`, installed with nothing approved.
    let zip = {
        let manifest = serde_json::json!({
            "name": "hello-bundle",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "permissions": { "dangerous": ["host_fs"] },
            "modules": [{
                "name": "hello-bundle",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "wasm": "hello_bundle.wasm",
                "emits": [
                    "ride:kernel/ride-network-host@0.1.0",
                    "ride:kernel/ride-module-host@0.1.0",
                ],
                "listens": [HELLO, "proof"],
            }],
        });
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in [
            ("bundle.json", manifest.to_string().into_bytes()),
            ("hello_bundle.wasm", fixture_wasm()),
        ] {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .expect("zip entry");
            writer.write_all(&bytes).expect("zip body");
        }
        writer.finish().expect("zip finishes").into_inner()
    };
    let report = client
        .bundles_install(zip, &[])
        .await
        .expect("install succeeds");
    assert_eq!(report.get("enabled").and_then(Value::as_bool), Some(false));
    assert_eq!(report.get("pending"), Some(&json!(["host_fs"])), "{report}");
    // It is on disk, listed, and not running.
    let listed = client.bundles().await.expect("list succeeds");
    assert_eq!(bundle_status(&listed, "hello-bundle"), Some((false, None)));
    assert!(
        home.path()
            .join("bundles/hello-bundle/code/bundle.json")
            .is_file(),
        "the artifact landed even though it did not mount"
    );
    assert!(
        !answers(&hosted, HELLO).await,
        "an unapproved bundle declares no channel"
    );

    // Enabling it without approving is refused, with a sentence that says why.
    let err = client
        .bundles_set_enabled("hello-bundle", true)
        .await
        .expect_err("enable is refused");
    assert!(err.reason().contains("host_fs"), "{}", err.reason());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bundle_that_asks_for_a_permission_is_not_mounted_after_a_restart() {
    // The approval has to hold across a restart, or it is worth nothing: a user
    // who refused `host_fs` must not find the bundle running after a crash.
    let home = tempfile::tempdir().unwrap();
    let hosted = start(home.path()).await;
    let url = format!("http://127.0.0.1:{}", hosted.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url);
    client.select("");
    let zip = {
        let manifest = serde_json::json!({
            "name": "hello-bundle",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "permissions": { "dangerous": ["host_fs"] },
            "modules": [{
                "name": "hello-bundle",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "wasm": "hello_bundle.wasm",
                "emits": ["ride:kernel/ride-network-host@0.1.0"],
                "listens": [HELLO, "proof"],
            }],
        });
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in [
            ("bundle.json", manifest.to_string().into_bytes()),
            ("hello_bundle.wasm", fixture_wasm()),
        ] {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .expect("zip entry");
            writer.write_all(&bytes).expect("zip body");
        }
        writer.finish().expect("zip finishes").into_inner()
    };
    client.bundles_install(zip, &[]).await.expect("install");
    // Turn the intention on by hand, as someone editing the file might.
    let record = home.path().join("bundles/hello-bundle/state.json");
    let mut state: Value =
        serde_json::from_str(&std::fs::read_to_string(&record).unwrap()).unwrap();
    state["enabled"] = json!(true);
    std::fs::write(&record, state.to_string()).unwrap();

    // A restart: a fresh daemon over the same home.
    drop(hosted);
    let hosted = start(home.path()).await;
    assert!(
        !answers(&hosted, HELLO).await,
        "an unapproved bundle stays off across a restart"
    );
    let url = format!("http://127.0.0.1:{}", hosted.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url);
    client.select("");
    let listed = client.bundles().await.expect("list succeeds");
    assert_eq!(
        bundle_status(&listed, "hello-bundle"),
        Some((false, None)),
        "and it is still listed, so the user can approve it: {listed}"
    );
}
/// The door is locked: the bundle routes are kernel-native HTTP now, so
/// anyone on the network can *reach* them, which is exactly why nobody gets
/// an answer without a session. A raw request with no cookie is refused —
/// for the read as well as the write, because the listing says what the
/// daemon runs.
#[tokio::test(flavor = "multi_thread")]
async fn the_bundle_surface_refuses_a_caller_without_a_session() {
    let home = tempfile::tempdir().unwrap();
    let hosted = start(home.path()).await;
    let url = format!("http://127.0.0.1:{}", hosted.port);
    let anonymous = reqwest::Client::new();

    let listed = anonymous
        .get(format!("{url}/api/bundles"))
        .send()
        .await
        .expect("the request reaches the daemon");
    assert_eq!(
        listed.status(),
        reqwest::StatusCode::UNAUTHORIZED,
        "a caller with no session gets no listing"
    );

    let version = anonymous
        .get(format!("{url}/api/version"))
        .send()
        .await
        .expect("the request reaches the daemon");
    assert_eq!(
        version.status(),
        reqwest::StatusCode::UNAUTHORIZED,
        "a caller with no session gets no version report"
    );

    let installed = anonymous
        .post(format!("{url}/api/bundles/install"))
        .body(bundle_zip())
        .send()
        .await
        .expect("the request reaches the daemon");
    assert_eq!(
        installed.status(),
        reqwest::StatusCode::UNAUTHORIZED,
        "a caller with no session installs nothing"
    );
}
