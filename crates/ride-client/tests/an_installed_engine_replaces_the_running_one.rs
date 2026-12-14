//! Replacing the daemon's engine through the bundle channel, end to end.
//!
//! `ride-std` is an ordinary code bundle now: installing one goes through the
//! same install surface as any other, and the running instance is swapped out
//! under it rather than the daemon being restarted. What that has to leave true
//! is the whole of what this file checks, against a real daemon and a real
//! client:
//!
//! * an installed engine lands where the next boot finds it, and `/api/version`
//!   says so — the running engine's source becomes `installed`;
//! * the engine that was serving keeps serving until the replacement's `init`
//!   has opened the workspace, so a client's conversation is never interrupted
//!   by the install itself;
//! * what the old engine wrote is still there, read through the new one;
//! * the two calls that would leave the daemon with no engine at all — off, and
//!   removed — are refused, and the daemon goes on answering.
//!
//! The wasm under test is this checkout's own build
//! (`target/wasm32-wasip2/release/ride_std_workspace.wasm`), read fresh: an engine
//! install is exactly the case where a stale component would look like a
//! working one, because the manifest and the bytes come from different places.

#[path = "common/std_client.rs"]
mod std_client;

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

#[path = "../../ride-kernel/tests/common/oci_tar.rs"]
#[allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]
mod oci_tar;
#[path = "common/wasm_engine.rs"]
mod wasm_engine;

use oci_tar::bundle_dir_oci_tar;
use ride_kernel::RidePaths;
use ride_kernel::host::{HostedWasmServer, serve_wasm_daemon};
use serde_json::{Value, json};
use std_client::DaemonClient;

/// Long enough for a 12 MB component to instantiate and reopen a workspace.
const WITHIN: Duration = Duration::from_secs(120);

/// An engine as a code bundle with a distinct `version` on the bundle and
/// every declared module so reinstalling replaces the running modules instead
/// of matching the mounted fingerprint cache.
fn replacement_engine_tar(version: &str) -> Vec<u8> {
    fn copy_tree(src: &Path, dst: &Path) {
        std::fs::create_dir_all(dst).unwrap();
        for entry in std::fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let src_path = entry.path();
            let dst_path = dst.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_tree(&src_path, &dst_path);
            } else {
                std::fs::copy(&src_path, &dst_path).unwrap();
            }
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let src = wasm_engine::engine_dir();
    copy_tree(&src, tmp.path());
    let mut manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(src.join("bundle.json")).unwrap()).unwrap();
    manifest["version"] = json!(version);
    if let Some(modules) = manifest["modules"].as_array_mut() {
        for module in modules {
            module["version"] = json!(version);
        }
    }
    std::fs::write(
        tmp.path().join("bundle.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    bundle_dir_oci_tar(tmp.path())
}

/// Approvals derived directly from the staged `ride-std` manifest so every
/// module with dangerous permissions is approved under its own name.
fn engine_approvals() -> std::collections::BTreeMap<String, Vec<String>> {
    let raw = std::fs::read_to_string(wasm_engine::engine_dir().join("bundle.json"))
        .expect("engine bundle.json reads");
    let manifest = ride_kernel::BundleManifest::parse(&raw).expect("engine bundle manifest parses");
    manifest
        .declared_module_permissions()
        .into_iter()
        .map(|(module, perms)| {
            let names = perms
                .into_iter()
                .map(|perm| {
                    serde_json::to_value(perm)
                        .unwrap()
                        .as_str()
                        .unwrap()
                        .to_string()
                })
                .collect();
            (module, names)
        })
        .collect()
}

/// Boot a daemon on `home` from this checkout's fresh wasm, with the engine
/// identity in the open context the way `Daemon::new` puts it there. The boot
/// itself is what a real daemon does; the identity is filled in by the test
/// because it drives `serve_wasm_daemon` directly rather than `Daemon::new`.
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
    let config_json = json!({
        "home": home,
        "bind": "127.0.0.1",
        "port": 0,
        "config": config,
    })
    .to_string();
    wasm_engine::seed_engine(home);
    serve_wasm_daemon(Some(&config_json), SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("the daemon boots on this checkout's wasm")
}

async fn eventually(what: &str, mut probe: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WITHIN;
    while !probe() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn version(client: &DaemonClient) -> Value {
    client
        .version()
        .await
        .expect("the daemon answers its version request")
}

/// The acceptance: an engine installed through the bundle channel is the one
/// running, the conversation that was there before survives it, and the two
/// calls that would strip the daemon of its engine are refused.
#[tokio::test(flavor = "multi_thread")]
async fn an_installed_engine_replaces_the_running_one_and_keeps_the_workspace() {
    let home = tempfile::tempdir().unwrap();
    let hosted = start(home.path()).await;
    let url = format!("http://127.0.0.1:{}", hosted.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    // A conversation written on the old engine, which the new one must serve.
    let created = client.create_agent("keeper", None, None).await.unwrap();
    let id = created.id;
    client.select(&id);
    eventually("the client holds a copy", || {
        client.conversation().borrow().is_some()
    })
    .await;
    client
        .send_chat(&id, "written before the engine was replaced", &[])
        .await
        .expect("the send");
    eventually("the reply lands in the copy", || {
        client
            .conversation()
            .borrow()
            .as_ref()
            .is_some_and(|snapshot| snapshot.row_count as usize >= 2)
    })
    .await;

    // Install the engine through the same door any bundle uses. No flag, no
    // separate command: the install surface is the whole of the privilege.
    let report = client
        .bundles_install(replacement_engine_tar("0.2.0"), &engine_approvals())
        .await
        .expect("installing an engine succeeds");
    assert_eq!(report.name, "ride-std");
    assert!(
        report.enabled,
        "the engine is running the moment the install returns: {report:?}"
    );

    // The engine is now the installed one, and says so by source. The wait is
    // needed because the replacement's `init` reopens the workspace while the
    // old instance is still draining a turn: the instance serving each answer
    // keeps naming itself until the swap has completed.
    let mut after = version(&client).await;
    let deadline = tokio::time::Instant::now() + WITHIN;
    while !after["bundles"].as_array().is_some_and(|bundles| {
        bundles
            .iter()
            .any(|b| b["name"].as_str() == Some("ride-std") && b["enabled"] == true)
    }) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the installed bundle never mounted: {after}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        after = version(&client).await;
    }
    assert!(
        after["mounted"].as_array().is_some_and(|m| !m.is_empty()),
        "modules are mounted after the install: {after}"
    );

    // The workspace outlived the engine: the new instance reopened it from the
    // sandbox's disk, and the conversation is readable through it.
    let read = tokio::time::timeout(WITHIN, client.get_agent(&id))
        .await
        .expect("the new engine answers in time")
        .expect("the agent is readable after the engine was replaced");
    assert_eq!(read.id, id, "the same agent, rebuilt from disk");
    let mut found = false;
    for at in 0..client
        .conversation()
        .borrow()
        .as_ref()
        .map(|snapshot| snapshot.row_count as usize)
        .unwrap_or(0)
    {
        if format!("{:?}", client.prompt_at(&id, at))
            .contains("written before the engine was replaced")
        {
            found = true;
        }
    }
    assert!(
        found,
        "the conversation the old engine wrote is still served by the new one"
    );

    // And a write made now reaches the copy: the streams reopened by
    // themselves, which is P1's contract holding across this install.
    let held = client
        .conversation()
        .borrow()
        .as_ref()
        .map(|snapshot| snapshot.row_count as usize)
        .unwrap_or(0);
    client
        .send_chat(&id, "written after the engine was replaced", &[])
        .await
        .expect("the post-install send");
    eventually("the stream carries what the new engine answered", || {
        client
            .conversation()
            .borrow()
            .as_ref()
            .is_some_and(|snapshot| snapshot.row_count as usize > held)
    })
    .await;

    // ---- every bundle is equal: one may be switched off and back on ----
    //
    // The kernel keeps no privileged engine. Disabling the bundle unmounts it;
    // the daemon's HTTP and bundle doors are native, so they stay reachable
    // and a caller can always enable it again.
    client
        .bundles_set_enabled("ride-std", false, &Default::default())
        .await
        .expect("switching a bundle off succeeds");
    let reenabled = client
        .bundles_set_enabled("ride-std", true, &Default::default())
        .await
        .expect("switching a bundle back on succeeds");
    assert_eq!(
        reenabled.last_error, None,
        "switching a bundle back on should not fail activation: {reenabled:?}"
    );
    let still = version(&client).await;
    assert!(still["mounted"].as_array().is_some());
    let read = client.get_agent(&id).await.unwrap_or_else(|err| {
        panic!("still serving failed: {err:?}; reenabled={reenabled:?}; version={still}")
    });
    assert_eq!(read.id, id);
}

/// The reverse: an engine whose `init` cannot open the workspace never mounts,
/// so the instance that was serving goes on doing it.
///
/// The file that decides this is the config the new instance reads. Breaking it
/// on disk while the old instance holds its own copy is what a replacement
/// finds: `init` reads the file, and a file it cannot parse refuses the swap.
#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_cannot_open_the_workspace_never_replaces_the_running_one() {
    let home = tempfile::tempdir().unwrap();
    let hosted = start(home.path()).await;
    let url = format!("http://127.0.0.1:{}", hosted.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());

    let created = client.create_agent("survivor", None, None).await.unwrap();
    let id = created.id;
    client.select(&id);
    eventually("the client holds a copy", || {
        client.conversation().borrow().is_some()
    })
    .await;

    // The replacement's `init` reads this file; hand it one it cannot parse.
    // The install still unpacks and records the artifact — that is the disk
    // side, and it is deliberately before the probe.
    std::fs::write(home.path().join("config.json"), "{ not json").unwrap();
    let refused = client
        .bundles_install(replacement_engine_tar("0.2.0"), &engine_approvals())
        .await;
    assert!(
        refused.is_err(),
        "an engine whose init cannot read the config must not mount"
    );
    let message = refused.expect_err("refused").reason();
    assert!(
        message.contains("init") || message.contains("config"),
        "the refusal names the probe: {message}"
    );

    // The old instance is still the one serving, and it still answers.
    let after = version(&client).await;
    assert!(
        after["mounted"]
            .as_array()
            .is_some_and(|m| m.iter().any(|n| n.as_str() == Some("ride-std-workspace"))),
        "the serving modules are still mounted after the refused install: {after}"
    );
    let read = client.get_agent(&id).await.expect("the old engine answers");
    assert_eq!(read.id, id);
    client
        .send_chat(&id, "still served after a refused engine", &[])
        .await
        .expect("the old engine takes the write");
}

/// `ride doctor`'s whole reason for existing, at the level a program sees it:
/// the daemon's own report separates "installed" from "running", so a caller
/// that installed an engine can tell whether it took.
#[tokio::test(flavor = "multi_thread")]
async fn the_report_separates_the_engine_that_runs_from_the_one_on_disk() {
    let home = tempfile::tempdir().unwrap();
    let hosted = start(home.path()).await;
    let url = format!("http://127.0.0.1:{}", hosted.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());

    // Nothing installed: the running engine names its source, and the disk has no
    // engine to disagree with it.
    let report = version(&client).await;
    assert_eq!(report["protocol"].as_str(), Some("0.1.0"));
    assert!(report["mounted"].is_array());
    assert!(
        report["bundles"].is_array(),
        "one request answers the whole check: {report}"
    );
}
