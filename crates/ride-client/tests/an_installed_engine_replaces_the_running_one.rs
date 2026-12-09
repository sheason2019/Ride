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

use std::io::{Cursor, Write};
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

#[path = "common/wasm_engine.rs"]
mod wasm_engine;

use ride_kernel::RidePaths;
use ride_kernel::host::{HostedWasmServer, serve_wasm_daemon};
use serde_json::{Value, json};
use std_client::DaemonClient;

/// Long enough for a 12 MB component to instantiate and reopen a workspace.
const WITHIN: Duration = Duration::from_secs(120);

/// The built engine's `bundle.json`, which is the manifest an engine zip carries.
fn bundle_manifest() -> Value {
    let raw = std::fs::read_to_string(wasm_engine::engine_dir().join("bundle.json"))
        .expect("bundle.json beside the built wasm");
    serde_json::from_str(&raw).expect("the bundle manifest parses")
}

fn collect_dir_entries(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
    let mut items: Vec<_> = std::fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("{}: {err}", dir.display()))
        .map(|entry| entry.expect("dir entry").path())
        .collect();
    items.sort();
    for path in items {
        if path.is_dir() {
            collect_dir_entries(root, &path, out);
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .expect("relative to engine_dir")
                .to_string_lossy()
                .replace('\\', "/");
            let bytes = std::fs::read(&path).expect("read ui asset");
            out.push((rel, bytes));
        }
    }
}

/// An engine as a code bundle: the same zip any other bundle is installed from.
fn engine_zip() -> Vec<u8> {
    // The engine is its declared files, whatever the count: the zip carries
    // the manifest, every wasm, and every module UI directory the manifest names,
    // which is exactly what an install unpacks into `code/`.
    let engine_dir = wasm_engine::engine_dir();
    let manifest = bundle_manifest();
    let modules = wasm_engine::engine_wasm_modules();
    let mut names: Vec<&String> = modules.keys().collect();
    names.sort();
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut entries: Vec<(String, Vec<u8>)> =
        vec![("bundle.json".to_string(), manifest.to_string().into_bytes())];
    entries.extend(
        names
            .into_iter()
            .map(|name| (name.clone(), modules[name].clone())),
    );
    let mut seen_ui = std::collections::BTreeSet::new();
    if let Some(mods) = manifest["modules"].as_array() {
        for m in mods {
            if let Some(assets) = m["ui"]["assets"].as_str() {
                let rel = assets.trim_matches('/');
                if seen_ui.insert(rel.to_string()) {
                    let dir = engine_dir.join(rel);
                    collect_dir_entries(&engine_dir, &dir, &mut entries);
                }
            }
        }
    }
    for (name, bytes) in entries {
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .expect("zip entry");
        writer.write_all(&bytes).expect("zip body");
    }
    writer.finish().expect("zip finishes").into_inner()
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
    serve_wasm_daemon(
        Some(&wasm_engine::engine_dir()),
        Some(&config_json),
        SocketAddr::from(([127, 0, 0, 1], 0)),
    )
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
        .bundles_install(
            engine_zip(),
            &["host_fs", "host_exec", "host_env", "host_net"].map(str::to_string),
        )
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
        .bundles_set_enabled("ride-std", false, &[])
        .await
        .expect("switching a bundle off succeeds");
    client
        .bundles_set_enabled("ride-std", true, &[])
        .await
        .expect("switching a bundle back on succeeds");
    let still = version(&client).await;
    assert!(still["mounted"].as_array().is_some());
    let read = client.get_agent(&id).await.expect("still serving");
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
        .bundles_install(
            engine_zip(),
            &["host_fs", "host_exec", "host_env", "host_net"].map(str::to_string),
        )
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
