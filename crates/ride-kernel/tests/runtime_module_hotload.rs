//! End-to-end: a plain module directory packed with the kernel's production
//! packer installs into a running central and reaches a connected peer with
//! no restart.

use std::path::Path;
use std::time::Duration;

use ride_kernel::module::pack_module_dir_to_oci_tar;
use ride_kernel::{
    KernelConfig, KernelRuntime, ModuleRpcExt, ModulesUpdated, RidePaths, SyncReason,
    VIRTUAL_HOST_FS,
};

fn http_echo_fixture_wasm() -> Vec<u8> {
    static WASM: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    WASM.get_or_init(|| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/http-echo");
        let artifact = dir.join("target/wasm32-wasip3/release/http_echo.wasm");
        if !artifact.is_file() {
            let output = std::process::Command::new(env!("CARGO"))
                .current_dir(&dir)
                .env("CARGO_TARGET_DIR", dir.join("target"))
                .args(["build", "--release", "--target", "wasm32-wasip3"])
                .output()
                .expect("cargo runs for http-echo");
            assert!(
                output.status.success(),
                "http-echo failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::fs::read(&artifact).expect("read http_echo.wasm")
    })
    .clone()
}

fn write_plain_module(dir: &Path, id: &str, entry_content: &[u8], virtual_channels: &[&str]) {
    std::fs::create_dir_all(dir.join("ui")).unwrap();
    let mut ch_map = serde_json::Map::new();
    let mut op_map = serde_json::Map::new();
    for (i, &ch) in virtual_channels.iter().enumerate() {
        let key = format!("c{i}");
        ch_map.insert(key.clone(), serde_json::json!({ "address": ch }));
        op_map.insert(
            format!("o{i}"),
            serde_json::json!({
                "action": "send",
                "channel": { "$ref": format!("#/channels/{key}") },
                "x-mode": "virtual",
            }),
        );
    }
    let manifest = serde_json::json!({
        "id": id,
        "version": "0.2.0",
        "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
        "wasm": "mod.wasm",
        "assets": "ui",
        "asyncapi": {
            "asyncapi": "3.0.0",
            "info": { "title": id, "version": "0.2.0" },
            "channels": ch_map,
            "operations": op_map,
        }
    });
    std::fs::write(dir.join("module.json"), manifest.to_string()).unwrap();
    std::fs::write(dir.join("mod.wasm"), http_echo_fixture_wasm()).unwrap();
    std::fs::write(dir.join("ui/index.txt"), entry_content).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn runtime_installed_pure_ui_module_syncs_without_restart_and_respects_approval() {
    let central_home = tempfile::tempdir().unwrap();
    let peer_home = tempfile::tempdir().unwrap();
    let work_dir = tempfile::tempdir().unwrap();
    let plain_dir = work_dir.path().join("plain");
    let central_paths = RidePaths::new(central_home.path());
    let peer_paths = RidePaths::new(peer_home.path());

    let hosted = KernelRuntime::start(
        KernelConfig::central(central_home.path()).with_bind("127.0.0.1:0".parse().unwrap()),
    )
    .await
    .expect("central starts");
    central_paths
        .copy_local_auth_to(&peer_paths)
        .expect("copy local auth");

    let peer = KernelRuntime::start(
        KernelConfig::peer(format!("http://127.0.0.1:{}", hosted.port().unwrap()))
            .with_paths(peer_paths.clone()),
    )
    .await
    .expect("peer starts");

    // A brand-new UI package appears on the peer with no restart.
    write_plain_module(
        &plain_dir,
        "local/hello",
        b"export function mount() { return 'v1'; }",
        &[],
    );
    let report = peer
        .modules_install(pack_module_dir_to_oci_tar(&plain_dir).expect("pack"), &[])
        .await
        .expect("install pure ui module");
    assert!(report.enabled, "no install permissions: {report:?}");
    assert!(report.pending.is_empty(), "{report:?}");

    peer.sync_modules().await.expect("sync after install");
    let mods = peer.current_modules();
    let hello = mods
        .iter()
        .find(|m| m.id == "local/hello")
        .expect("hello module synced from runtime install");
    let first_sha = hello.assets_sha256.clone().expect("hello has assets sha");
    let base_url = hello
        .peer_origin_url
        .clone()
        .expect("hello has Peer HTTP origin_url");
    let v1_body = reqwest::get(format!("{base_url}/asset-text"))
        .await
        .expect("GET v1 /asset-text")
        .bytes()
        .await
        .unwrap();
    assert_eq!(
        v1_body.as_ref(),
        b"export function mount() { return 'v1'; }"
    );

    // Editing the plain directory and reinstalling hot-swaps the served assets.
    std::fs::write(
        plain_dir.join("ui/index.txt"),
        b"export function mount() { return 'v2'; }",
    )
    .unwrap();
    let report = peer
        .modules_install(pack_module_dir_to_oci_tar(&plain_dir).expect("repack"), &[])
        .await
        .expect("reinstall");
    assert!(report.enabled, "{report:?}");
    peer.sync_modules().await.expect("sync after reinstall");
    let mods = peer.current_modules();
    let hello = mods
        .iter()
        .find(|m| m.id == "local/hello")
        .expect("hello still synced");
    assert_ne!(
        hello.assets_sha256.as_deref(),
        Some(first_sha.as_str()),
        "assets content change must move the cache key"
    );
    let base_url = hello
        .peer_origin_url
        .clone()
        .expect("hello peer origin url");
    let v2_body = reqwest::get(format!("{base_url}/asset-text"))
        .await
        .expect("GET v2 /asset-text")
        .bytes()
        .await
        .unwrap();
    assert_eq!(
        v2_body.as_ref(),
        b"export function mount() { return 'v2'; }"
    );

    // A package declaring install-approval permissions installs disabled and never
    // reaches the peer without explicit approval.
    let risky_dir = work_dir.path().join("risky");
    write_plain_module(
        &risky_dir,
        "local/risky",
        b"export function mount() {}",
        &[VIRTUAL_HOST_FS],
    );
    let report = peer
        .modules_install(
            pack_module_dir_to_oci_tar(&risky_dir).expect("pack risky"),
            &[],
        )
        .await
        .expect("install risky module");
    assert!(
        !report.enabled,
        "unapproved module must not run: {report:?}"
    );
    assert_eq!(report.pending, vec![VIRTUAL_HOST_FS.to_string()]);
    peer.sync_modules().await.expect("sync after risky install");
    assert!(
        !peer.current_modules().iter().any(|m| m.id == "local/risky"),
        "pending module must not sync to the peer"
    );
}

/// The production loop: an independent peer installs into the central and
/// an already-online `KernelRuntime` learns about it purely from the sync loop's
/// `Changed` handling — no manual `sync_modules()` call.
#[tokio::test(flavor = "multi_thread")]
async fn external_install_reaches_online_peer_via_hot_reload_event() {
    let central_home = tempfile::tempdir().unwrap();
    let peer_home = tempfile::tempdir().unwrap();
    let work_dir = tempfile::tempdir().unwrap();
    let plain_dir = work_dir.path().join("plain");
    let central_paths = RidePaths::new(central_home.path());
    let peer_paths = RidePaths::new(peer_home.path());

    let hosted = KernelRuntime::start(
        KernelConfig::central(central_home.path()).with_bind("127.0.0.1:0".parse().unwrap()),
    )
    .await
    .expect("central starts");
    central_paths
        .copy_local_auth_to(&peer_paths)
        .expect("copy local auth");
    let url = format!("http://127.0.0.1:{}", hosted.port().unwrap());

    let peer = KernelRuntime::start(KernelConfig::peer(url.clone()).with_paths(peer_paths.clone()))
        .await
        .expect("peer starts");
    peer.sync_modules().await.expect("initial sync");
    let mut updates = peer.modules_updated();

    let installer =
        ride_kernel::ZenohRpc::for_home(Some(url), &peer_paths).expect("installer builds");
    write_plain_module(
        &plain_dir,
        "local/pushed",
        b"export function mount() { return 'pushed'; }",
        &[],
    );
    let report = installer
        .install(pack_module_dir_to_oci_tar(&plain_dir).expect("pack"), &[])
        .await
        .expect("external install");
    assert!(report.enabled, "{report:?}");

    let event = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let notice = updates.recv().await.expect("modules_updated stays open");
            if notice.reason == SyncReason::HotReload
                && notice.modules.iter().any(|m| m.id == "local/pushed")
            {
                return notice;
            }
        }
    })
    .await
    .expect("online peer receives passive HotReload without manual sync");
    let pushed = event
        .modules
        .iter()
        .find(|m| m.id == "local/pushed")
        .expect("event carries pushed module");
    let pushed_url = pushed
        .peer_origin_url
        .clone()
        .expect("pushed peer_origin_url");
    let sha_v1 = pushed.assets_sha256.clone().expect("pushed assets sha v1");
    let pushed_body = reqwest::get(format!("{pushed_url}/asset-text"))
        .await
        .expect("GET pushed /asset-text")
        .text()
        .await
        .unwrap();
    assert_eq!(pushed_body, "export function mount() { return 'pushed'; }");
    assert!(
        peer.current_modules()
            .iter()
            .any(|m| m.id == "local/pushed"),
        "peer inventory updated passively"
    );

    write_plain_module(
        &plain_dir,
        "local/pushed",
        b"export function mount() { return 'pushed-v2'; }",
        &[],
    );
    installer
        .install(
            pack_module_dir_to_oci_tar(&plain_dir).expect("pack v2"),
            &[],
        )
        .await
        .expect("external upgrade");
    let upgraded = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let notice = updates.recv().await.expect("modules_updated stays open");
            if notice.reason == SyncReason::HotReload
                && notice.generation > event.generation
                && let Some(m) = notice.modules.iter().find(|m| m.id == "local/pushed")
            {
                return m.clone();
            }
        }
    })
    .await
    .expect("online peer receives passive HotReload on upgrade");
    assert_ne!(upgraded.assets_sha256.as_deref(), Some(sha_v1.as_str()));
    assert!(peer.connection_ready());
}

async fn start_central_and_peer() -> (
    tempfile::TempDir,
    tempfile::TempDir,
    KernelRuntime,
    KernelRuntime,
    String,
) {
    let central_home = tempfile::tempdir().unwrap();
    let peer_home = tempfile::tempdir().unwrap();
    let central_paths = RidePaths::new(central_home.path());
    let peer_paths = RidePaths::new(peer_home.path());
    let hosted = KernelRuntime::start(
        KernelConfig::central(central_home.path()).with_bind("127.0.0.1:0".parse().unwrap()),
    )
    .await
    .expect("central starts");
    central_paths
        .copy_local_auth_to(&peer_paths)
        .expect("copy local auth");
    let url = format!("http://127.0.0.1:{}", hosted.port().unwrap());
    let peer = KernelRuntime::start(KernelConfig::peer(url.clone()).with_paths(peer_paths))
        .await
        .expect("peer starts");
    (central_home, peer_home, hosted, peer, url)
}

async fn wait_for_module_presence(
    updates: &mut tokio::sync::broadcast::Receiver<ModulesUpdated>,
    id: &str,
    present: bool,
) -> ModulesUpdated {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let notice = updates.recv().await.expect("modules_updated stays open");
            let has_module = notice.modules.iter().any(|m| m.id == id);
            if notice.reason == SyncReason::HotReload && has_module == present {
                return notice;
            }
        }
    })
    .await
    .expect("online peer receives a passive HotReload")
}

/// Disabling one package hot-syncs away without affecting sibling packages, and
/// re-enabling returns it from the same CAS cache entry.
#[tokio::test(flavor = "multi_thread")]
async fn disabling_one_ui_module_hot_syncs_removal_and_return_without_restart() {
    let work_dir = tempfile::tempdir().unwrap();
    let dir_a = work_dir.path().join("mod-a");
    let dir_b = work_dir.path().join("mod-b");
    let (_central_home, peer_home, _hosted, peer, url) = start_central_and_peer().await;
    let peer_paths = RidePaths::new(peer_home.path());
    peer.sync_modules().await.expect("initial sync");
    let mut updates = peer.modules_updated();
    let mut modules_watch = peer.module_channel().expect("peer").watch();
    let installer =
        ride_kernel::ZenohRpc::for_home(Some(url), &peer_paths).expect("installer builds");

    write_plain_module(
        &dir_a,
        "local/mod-a",
        b"export function mount() { return 'a'; }",
        &[],
    );
    write_plain_module(
        &dir_b,
        "local/mod-b",
        b"export function mount() { return 'b'; }",
        &[],
    );
    installer
        .install(pack_module_dir_to_oci_tar(&dir_a).expect("pack a"), &[])
        .await
        .expect("install mod-a");
    installer
        .install(pack_module_dir_to_oci_tar(&dir_b).expect("pack b"), &[])
        .await
        .expect("install mod-b");

    let notice = wait_for_module_presence(&mut updates, "local/mod-b", true).await;
    let mod_a = notice
        .modules
        .iter()
        .find(|m| m.id == "local/mod-a")
        .expect("mod-a synced");
    let sha_before = mod_a
        .assets_sha256
        .clone()
        .expect("mod-a has an assets sha");
    let url_before = mod_a
        .peer_origin_url
        .clone()
        .expect("mod-a has Peer HTTP origin_url");

    let report = installer
        .set_enabled("local/mod-a", false, &[])
        .await
        .expect("disable mod-a");
    assert!(!report.enabled, "{report:?}");
    let notice = wait_for_module_presence(&mut updates, "local/mod-a", false).await;
    assert!(
        notice.modules.iter().any(|m| m.id == "local/mod-b"),
        "the sibling package survives the hot sync"
    );
    assert!(
        peer.current_modules().iter().all(|m| m.id != "local/mod-a"),
        "mod-a is gone from the peer inventory"
    );
    let disabled_resp = reqwest::get(format!("{url_before}/asset-text"))
        .await
        .expect("GET disabled module");
    assert_eq!(
        disabled_resp.status(),
        reqwest::StatusCode::NOT_FOUND,
        "disabled module assets must immediately return 404"
    );
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            {
                let current = modules_watch.borrow();
                if let Some(list) = &*current
                    && let Some(view) = list.iter().find(|view| view.id == "local/mod-a")
                    && view.disabled
                {
                    assert!(!view.enabled, "{view:?}");
                    return;
                }
            }
            modules_watch
                .changed()
                .await
                .expect("modules watch stays open");
        }
    })
    .await
    .expect("modules stream announces the disabled package");

    installer
        .set_enabled("local/mod-a", true, &[])
        .await
        .expect("module can be turned back on independently");
    let restored_notice = wait_for_module_presence(&mut updates, "local/mod-a", true).await;
    let restored = restored_notice
        .modules
        .iter()
        .find(|m| m.id == "local/mod-a")
        .expect("mod-a is back");
    assert_eq!(restored.assets_sha256.as_deref(), Some(sha_before.as_str()));
    assert_eq!(
        restored.peer_origin_url.as_deref(),
        Some(url_before.as_str())
    );
    let restored_resp = reqwest::get(format!("{url_before}/asset-text"))
        .await
        .expect("GET restored module");
    assert_eq!(restored_resp.status(), reqwest::StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn zero_perm_module_syncs_while_risky_sibling_waits_and_approves_inline() {
    let work_dir = tempfile::tempdir().unwrap();
    let safe_dir = work_dir.path().join("safe");
    let risky_dir = work_dir.path().join("risky");
    let (_central_home, peer_home, _hosted, peer, url) = start_central_and_peer().await;
    let peer_paths = RidePaths::new(peer_home.path());
    peer.sync_modules().await.expect("initial sync");
    let mut updates = peer.modules_updated();
    let installer =
        ride_kernel::ZenohRpc::for_home(Some(url), &peer_paths).expect("installer builds");

    write_plain_module(
        &safe_dir,
        "local/safe-mod",
        b"export function mount() { return 'safe'; }",
        &[],
    );
    write_plain_module(
        &risky_dir,
        "local/risky-mod",
        b"export function mount() { return 'risky'; }",
        &[VIRTUAL_HOST_FS],
    );
    let safe_report = installer
        .install(
            pack_module_dir_to_oci_tar(&safe_dir).expect("pack safe"),
            &[],
        )
        .await
        .expect("safe install");
    assert!(safe_report.enabled, "{safe_report:?}");
    let risky_report = installer
        .install(
            pack_module_dir_to_oci_tar(&risky_dir).expect("pack risky"),
            &[],
        )
        .await
        .expect("risky pending install");
    assert!(!risky_report.enabled, "{risky_report:?}");
    assert_eq!(risky_report.pending, vec![VIRTUAL_HOST_FS.to_string()]);

    wait_for_module_presence(&mut updates, "local/safe-mod", true).await;
    assert!(
        peer.current_modules()
            .iter()
            .all(|m| m.id != "local/risky-mod"),
        "risky-mod stays pending and unsynced"
    );
    let inline_approved = installer
        .set_enabled("local/risky-mod", true, &[VIRTUAL_HOST_FS.to_string()])
        .await
        .expect("inline package approve succeeds");
    assert!(inline_approved.pending.is_empty(), "{inline_approved:?}");
    wait_for_module_presence(&mut updates, "local/risky-mod", true).await;
}
