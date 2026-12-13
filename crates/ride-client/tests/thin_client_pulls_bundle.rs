use std::path::PathBuf;

use ride_client::{Client, ModuleAddress};
use ride_kernel::RidePaths;

#[tokio::test(flavor = "multi_thread")]
async fn thin_client_pulls_and_mounts_release_bundle_from_daemon() {
    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    let release_dir = target_dir.join("wasm32-wasip2/release");
    if !release_dir.join("bundle.json").is_file()
        || !release_dir.join("ride_std_client.wasm").is_file()
    {
        return;
    }
    let stamp = format!(
        "{}-{}",
        std::process::id(),
        ride_kernel::bundle::sha256_hex(b"pull-release")
    );
    let daemon_home = std::env::temp_dir().join(format!("ride-daemon-pull-{stamp}"));
    let client_home = std::env::temp_dir().join(format!("ride-client-pull-{stamp}"));
    let _ = std::fs::remove_dir_all(&daemon_home);
    let _ = std::fs::remove_dir_all(&client_home);
    std::fs::create_dir_all(&daemon_home).expect("daemon home");
    std::fs::create_dir_all(&client_home).expect("client home");
    let daemon_paths = RidePaths::new(&daemon_home);
    let client_paths = RidePaths::new(&client_home);
    ride_kernel::bundle::seed_bundle_from_dir(&daemon_paths, &release_dir)
        .expect("seed daemon bundle");

    let cfg = serde_json::json!({ "home": daemon_home.display().to_string() }).to_string();
    let hosted = ride_kernel::host::serve_wasm_daemon(
        Some(&cfg),
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .await
    .expect("daemon starts");
    std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");

    let client = Client::with_files(client_paths, format!("http://127.0.0.1:{}", hosted.port));
    let ready = client.sync_bundles().await.expect("pull sync succeeds");
    assert!(
        matches!(ready, ride_client::BundleSyncState::Ready { .. }),
        "thin client must mark bundles ready after pull sync: {ready:?}"
    );
    let meta = client
        .module_rpc(
            &ModuleAddress::host(),
            &ModuleAddress::new("ride-std", "ride-std-client"),
            "kernel::module_rpc",
            serde_json::json!({ "op": "meta" }),
        )
        .await
        .expect("ride-std-client answers meta");
    assert!(
        meta["default_api_type"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert!(meta["efforts"].as_array().is_some_and(|e| !e.is_empty()));

    if release_dir.join("ui/persona/entry.js").is_file() {
        let ui_mods = client.current_ui_modules();
        let persona = ui_mods
            .iter()
            .find(|m| m.module == "ride-std-persona")
            .expect("ride-std-persona UI module synced from ride-std bundle");
        let cache_dir = persona
            .cache_dir
            .as_ref()
            .expect("persona UI unpacked to client cache");
        assert!(cache_dir.join("entry.js").is_file());
    }

    client.flush().await;
    client.reconnect();

    drop(client);
    drop(hosted);
    let _ = std::fs::remove_dir_all(&daemon_home);
    let _ = std::fs::remove_dir_all(&client_home);
}
