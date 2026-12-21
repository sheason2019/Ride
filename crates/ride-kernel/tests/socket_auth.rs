//! Authentication happens at the host's Zenoh TLS 1.3 + `auth_usrpwd`
//! transport gateway boundary, before any request can reach a Wasm module.

use ride_kernel::auth::ClientCredential;
use ride_kernel::zenoh_net::protocol::build_client_config;
use ride_kernel::{KernelConfig, KernelRuntime, RidePaths};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn socket_auth_rejects_unauthenticated_requests_at_host_gateway() {
    let home = tempfile::tempdir().unwrap();
    let paths = RidePaths::new(home.path());
    let daemon = KernelRuntime::start(KernelConfig::center(home.path()).with_port(0))
        .await
        .expect("daemon boots");

    let locator = format!("tls/127.0.0.1:{}", daemon.port().unwrap());
    let empty_refused = ride_kernel::probe(&locator, Some(""))
        .await
        .expect_err("an empty token is refused");
    assert_eq!(empty_refused.status(), Some(401), "{empty_refused:?}");

    let bad_refused = ride_kernel::probe(&locator, Some("bad-token"))
        .await
        .expect_err("an invalid token is refused");
    assert_eq!(bad_refused.status(), Some(401), "{bad_refused:?}");

    // Direct raw Zenoh client trusting the daemon's CA cert but presenting a
    // wrong usrpwd password MUST be rejected during link establishment.
    let mut tls = ClientCredential::key(&paths)
        .unwrap()
        .client_tls_auth()
        .unwrap();
    tls.password = "wrong-password".to_string();
    let cfg = build_client_config(&locator, &tls, 0, true, 100, 500).unwrap();
    assert!(
        zenoh::open(cfg).await.is_err(),
        "raw Zenoh client with wrong usrpwd must be rejected at gateway"
    );

    let token = std::fs::read_to_string(paths.auth_secret())
        .unwrap()
        .trim()
        .to_string();
    let wrong_user = ride_kernel::probe(&locator, Some(&token)).await;
    assert!(
        wrong_user.is_err_and(|e| e.is_unauthorized()),
        "home secret is only valid as user=local, never remote token"
    );

    let client = ride_kernel::ZenohRpcClient::for_home(Some(locator), &paths).unwrap();
    let raw = client
        .request(
            "host/kernel#bundles",
            serde_json::to_vec(&serde_json::json!({ "op": "list" })).unwrap(),
            std::time::Duration::from_secs(5),
        )
        .await
        .expect("authenticated home client reaches daemon");
    assert!(!raw.is_empty());
}
