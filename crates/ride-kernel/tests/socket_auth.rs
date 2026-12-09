//! Authentication happens at the host's socket boundary, before any request
//! can reach a Wasm module.

use std::time::Duration;

use ride_kernel::auth::TokenIssuer;
use ride_kernel::{Daemon, DaemonConfig, RidePaths};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

#[tokio::test]
async fn socket_auth_rejects_unauthenticated_upgrades_at_host_gateway() {
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(DaemonConfig {
        home: home.path().to_path_buf(),
        port: 0,
        ..DaemonConfig::default()
    })
    .await
    .expect("daemon boots");

    let url = format!("ws://127.0.0.1:{}/api/models/events", daemon.port);
    let refused = tokio_tungstenite::connect_async(url.clone())
        .await
        .expect_err("an unauthenticated upgrade is refused");
    match refused {
        tokio_tungstenite::tungstenite::Error::Http(response) => {
            assert_eq!(response.status(), 401);
        }
        other => panic!("expected HTTP 401, got {other:?}"),
    }

    let issuer =
        TokenIssuer::load(&RidePaths::new(home.path()).jwt_key()).expect("this home signs a token");
    let token = issuer
        .issue_access(Duration::from_secs(60))
        .expect("token issues");
    let mut request = url.into_client_request().expect("a websocket request");
    request.headers_mut().insert(
        "cookie",
        HeaderValue::from_str(&format!("{}={token}", ride_kernel::SESSION_COOKIE))
            .expect("a header value"),
    );
    request.headers_mut().insert(
        "x-ride-connect-uid",
        HeaderValue::from_static("test-machine@testconn"),
    );
    let (socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("a signed-in upgrade opens");
    drop(socket);
}
