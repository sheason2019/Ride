//! Peer-side `/zenoh` WebSocket tunnel (supporting both `ws://` and `wss://`
//! via rustls) and authenticated HTTP `/blobs/{sha256}` download helper.

use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::AbortHandle;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, header};
use tokio_tungstenite::tungstenite::{Error as TungsteniteError, Message};
use tokio_tungstenite::{WebSocketStream, accept_async, client_async, connect_async};
use url::Url;

use crate::foundation::{KernelError, ensure_rustls_provider, is_valid_sha256_hex, sha256_hex};
use crate::locator::zenoh_ws_url;

const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

fn http_client() -> Result<&'static reqwest::Client, KernelError> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            ensure_rustls_provider();
            reqwest::Client::builder()
                .pool_max_idle_per_host(8)
                .build()
                .map_err(|err| err.to_string())
        })
        .as_ref()
        .map_err(|err| KernelError::Transport(format!("http client init failed: {err}")))
}

fn tls_connector() -> Result<TlsConnector, String> {
    ensure_rustls_provider();
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let cfg = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(cfg)))
}

/// Fetches a content-addressed `.wasm` blob from `GET <base_url>/blobs/<sha256>`
/// using `Authorization: Bearer <token>` and verifies its SHA-256 digest.
pub async fn fetch_verified_http_blob(
    base_url: &str,
    bearer_token: &str,
    sha256: &str,
    timeout: Duration,
) -> Result<Vec<u8>, KernelError> {
    if !is_valid_sha256_hex(sha256) {
        return Err(KernelError::invalid("invalid sha256 digest"));
    }
    let url = format!("{}/blobs/{sha256}", base_url.trim_end_matches('/'));
    let resp = http_client()?
        .get(&url)
        .bearer_auth(bearer_token)
        .timeout(timeout)
        .send()
        .await
        .map_err(|err| KernelError::Transport(format!("GET {url}: {err}")))?;
    match resp.status() {
        reqwest::StatusCode::OK => {}
        reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN => {
            return Err(KernelError::Unauthorized(format!(
                "central rejected blob request for {sha256}"
            )));
        }
        reqwest::StatusCode::NOT_FOUND => {
            return Err(KernelError::NotFound(format!("blob {sha256}")));
        }
        reqwest::StatusCode::BAD_REQUEST => {
            return Err(KernelError::Invalid(format!(
                "invalid blob request {sha256}"
            )));
        }
        status => {
            return Err(KernelError::Transport(format!(
                "GET {url} returned HTTP {status}"
            )));
        }
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|err| KernelError::Transport(format!("reading {url}: {err}")))?
        .to_vec();
    if sha256_hex(&bytes) != sha256 {
        return Err(KernelError::Internal(format!(
            "module blob {sha256} failed sha256 verification"
        )));
    }
    Ok(bytes)
}

/// Process-local loopback WebSocket bridge allowing Zenoh's built-in `ws/`
/// transport (which only dials plaintext root `ws://host:port/`) to connect
/// to `ws://.../zenoh` or TLS-protected `wss://.../zenoh` endpoints.
#[derive(Debug)]
pub struct WsZenohTunnel {
    local_locator: String,
    dial_tx: tokio::sync::watch::Sender<Option<u16>>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    accept_task: AbortHandle,
}

impl Drop for WsZenohTunnel {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        self.accept_task.abort();
    }
}

impl WsZenohTunnel {
    pub async fn start(base_http_url: &str, bearer_token: String) -> Result<Self, String> {
        let remote_ws_url = zenoh_ws_url(base_http_url)?;
        let bearer_token: Arc<str> = Arc::from(bearer_token);
        let (dial_tx, _) = tokio::sync::watch::channel(None);
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .map_err(|err| format!("bind local zenoh ws tunnel: {err}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|err| format!("local zenoh ws tunnel addr: {err}"))?;
        let local_locator = format!("ws/{local_addr}");
        let status_sink = dial_tx.clone();
        let accept_task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let target = remote_ws_url.clone();
                let token = Arc::clone(&bearer_token);
                let status = status_sink.clone();
                let mut rx = shutdown_rx.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        _ = handle_local_conn(stream, &target, &token, &status) => {}
                        _ = rx.wait_for(|done| *done) => {}
                    }
                });
            }
        })
        .abort_handle();
        Ok(Self {
            local_locator,
            dial_tx,
            shutdown_tx,
            accept_task,
        })
    }

    pub fn local_locator(&self) -> &str {
        &self.local_locator
    }

    pub(crate) fn last_http_status(&self) -> Option<u16> {
        match *self.dial_tx.borrow() {
            Some(0 | 101) | None => None,
            Some(code) => Some(code),
        }
    }

    pub fn dial_status_watch(&self) -> tokio::sync::watch::Receiver<Option<u16>> {
        self.dial_tx.subscribe()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TcpTarget {
    Addr(SocketAddr),
    Domain(String, u16),
}

pub(crate) fn resolve_url_tcp_target(parsed: &Url) -> Result<TcpTarget, String> {
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| format!("missing port in URL `{parsed}`"))?;
    match parsed.host() {
        Some(url::Host::Ipv4(ip)) => Ok(TcpTarget::Addr(SocketAddr::new(
            std::net::IpAddr::V4(ip),
            port,
        ))),
        Some(url::Host::Ipv6(ip)) => Ok(TcpTarget::Addr(SocketAddr::new(
            std::net::IpAddr::V6(ip),
            port,
        ))),
        Some(url::Host::Domain(domain)) => Ok(TcpTarget::Domain(domain.to_string(), port)),
        None => Err(format!("missing host in URL `{parsed}`")),
    }
}

pub(crate) fn resolve_tls_server_name(
    parsed: &Url,
) -> Result<rustls::pki_types::ServerName<'static>, String> {
    match parsed.host() {
        Some(url::Host::Ipv4(ip)) => Ok(rustls::pki_types::ServerName::IpAddress(
            std::net::IpAddr::V4(ip).into(),
        )),
        Some(url::Host::Ipv6(ip)) => Ok(rustls::pki_types::ServerName::IpAddress(
            std::net::IpAddr::V6(ip).into(),
        )),
        Some(url::Host::Domain(domain)) => {
            rustls::pki_types::ServerName::try_from(domain.to_string())
                .map_err(|err| format!("invalid TLS server name `{domain}`: {err}"))
        }
        None => Err(format!("missing host in URL `{parsed}`")),
    }
}

pub(crate) async fn connect_url_tcp(parsed: &Url, timeout: Duration) -> Result<TcpStream, String> {
    let target = resolve_url_tcp_target(parsed)?;
    let fut = async {
        match target {
            TcpTarget::Addr(addr) => TcpStream::connect(addr).await,
            TcpTarget::Domain(domain, port) => TcpStream::connect((domain.as_str(), port)).await,
        }
    };
    tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| "tcp connect timed out".to_string())?
        .map_err(|err| err.to_string())
}

fn ws_client_request(
    remote_ws_url: &str,
    bearer_token: &str,
) -> Result<tokio_tungstenite::tungstenite::http::Request<()>, String> {
    let mut req = remote_ws_url
        .into_client_request()
        .map_err(|err| err.to_string())?;
    let auth =
        HeaderValue::from_str(&format!("Bearer {bearer_token}")).map_err(|err| err.to_string())?;
    req.headers_mut().insert(header::AUTHORIZATION, auth);
    Ok(req)
}

fn record_ws_connect_result<T>(
    res: Result<T, TungsteniteError>,
    dial_tx: &tokio::sync::watch::Sender<Option<u16>>,
) -> Result<T, String> {
    match res {
        Ok(value) => {
            let _ = dial_tx.send_replace(Some(101));
            Ok(value)
        }
        Err(TungsteniteError::Http(resp)) => {
            let _ = dial_tx.send_replace(Some(resp.status().as_u16()));
            Err(format!("remote ws rejected with HTTP {}", resp.status()))
        }
        Err(err) => {
            let _ = dial_tx.send_replace(Some(0));
            Err(err.to_string())
        }
    }
}

async fn handle_local_conn(
    local_tcp: TcpStream,
    remote_ws_url: &str,
    bearer_token: &str,
    dial_tx: &tokio::sync::watch::Sender<Option<u16>>,
) -> Result<(), String> {
    let _ = local_tcp.set_nodelay(true);
    let parsed = Url::parse(remote_ws_url).map_err(|err| err.to_string())?;
    match parsed.scheme() {
        "ws" => {
            let req = ws_client_request(remote_ws_url, bearer_token)?;
            let connect_res = tokio::time::timeout(WS_CONNECT_TIMEOUT, connect_async(req))
                .await
                .map_err(|_| {
                    let _ = dial_tx.send_replace(Some(0));
                    "remote ws connect timed out".to_string()
                })?;
            let (remote_ws, _) = record_ws_connect_result(connect_res, dial_tx)?;
            let local_ws = accept_async(local_tcp)
                .await
                .map_err(|err| err.to_string())?;
            bridge_ws_streams(local_ws, remote_ws).await;
            Ok(())
        }
        "wss" => {
            let tcp = connect_url_tcp(&parsed, WS_CONNECT_TIMEOUT)
                .await
                .inspect_err(|_| {
                    let _ = dial_tx.send_replace(Some(0));
                })?;
            let _ = tcp.set_nodelay(true);
            let connector = tls_connector()?;
            let server_name = resolve_tls_server_name(&parsed)?;
            let tls = tokio::time::timeout(WS_CONNECT_TIMEOUT, connector.connect(server_name, tcp))
                .await
                .map_err(|_| {
                    let _ = dial_tx.send_replace(Some(0));
                    "remote wss tls handshake timed out".to_string()
                })?
                .map_err(|err| {
                    let _ = dial_tx.send_replace(Some(0));
                    err.to_string()
                })?;
            let req = ws_client_request(remote_ws_url, bearer_token)?;
            let connect_res = tokio::time::timeout(WS_CONNECT_TIMEOUT, client_async(req, tls))
                .await
                .map_err(|_| {
                    let _ = dial_tx.send_replace(Some(0));
                    "remote wss handshake timed out".to_string()
                })?;
            let (remote_ws, _) = record_ws_connect_result(connect_res, dial_tx)?;
            let local_ws = accept_async(local_tcp)
                .await
                .map_err(|err| err.to_string())?;
            bridge_ws_streams(local_ws, remote_ws).await;
            Ok(())
        }
        other => Err(format!("unsupported ws scheme `{other}`")),
    }
}

/// Forwards strictly binary frames between local `zenoh-link-ws` and the remote
/// central `/zenoh` WebSocket. `Ping`/`Pong` frames from proxies or peers are
/// answered locally and never forwarded into `zenoh-link-ws`, which rejects
/// non-binary frames.
async fn bridge_ws_streams<R>(local_ws: WebSocketStream<TcpStream>, remote_ws: WebSocketStream<R>)
where
    R: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut local_tx, mut local_rx) = local_ws.split();
    let (mut remote_tx, mut remote_rx) = remote_ws.split();

    let (pong_tx, mut pong_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(8);

    let l2r = async {
        loop {
            tokio::select! {
                Some(payload) = pong_rx.recv() => {
                    if remote_tx.send(Message::Pong(payload)).await.is_err() {
                        break;
                    }
                }
                next = local_rx.next() => match next {
                    Some(Ok(Message::Binary(data))) => {
                        if remote_tx.send(Message::Binary(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(frame))) => {
                        let _ = remote_tx.send(Message::Close(frame)).await;
                        break;
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => break,
                }
            }
        }
        let _ = remote_tx.close().await;
    };

    let r2l = async {
        while let Some(msg) = remote_rx.next().await {
            match msg {
                Ok(Message::Binary(data)) => {
                    if local_tx.send(Message::Binary(data)).await.is_err() {
                        break;
                    }
                }
                Ok(Message::Ping(payload)) => {
                    let _ = pong_tx.try_send(payload);
                }
                Ok(Message::Close(frame)) => {
                    let _ = local_tx.send(Message::Close(frame)).await;
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        let _ = local_tx.close().await;
    };

    tokio::select! {
        _ = l2r => {}
        _ = r2l => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcp_target_and_tls_server_name_handle_ipv6_ipv4_and_domain() {
        let v6 = Url::parse("wss://[::1]:8443/zenoh").unwrap();
        assert_eq!(
            resolve_url_tcp_target(&v6).unwrap(),
            TcpTarget::Addr("[::1]:8443".parse().unwrap())
        );
        assert_eq!(
            resolve_tls_server_name(&v6).unwrap(),
            rustls::pki_types::ServerName::IpAddress(
                std::net::IpAddr::V6("::1".parse().unwrap()).into()
            )
        );

        let v6_http = Url::parse("http://[::1]:17433").unwrap();
        assert_eq!(
            resolve_url_tcp_target(&v6_http).unwrap(),
            TcpTarget::Addr("[::1]:17433".parse().unwrap())
        );

        let v4 = Url::parse("wss://127.0.0.1:8443/zenoh").unwrap();
        assert_eq!(
            resolve_url_tcp_target(&v4).unwrap(),
            TcpTarget::Addr("127.0.0.1:8443".parse().unwrap())
        );
        assert_eq!(
            resolve_tls_server_name(&v4).unwrap(),
            rustls::pki_types::ServerName::IpAddress(
                std::net::IpAddr::V4("127.0.0.1".parse().unwrap()).into()
            )
        );

        let domain = Url::parse("wss://ride.example.com/zenoh").unwrap();
        assert_eq!(
            resolve_url_tcp_target(&domain).unwrap(),
            TcpTarget::Domain("ride.example.com".to_string(), 443)
        );
        assert_eq!(
            resolve_tls_server_name(&domain).unwrap(),
            rustls::pki_types::ServerName::try_from("ride.example.com").unwrap()
        );
    }

    async fn spawn_status_server(status: axum::http::StatusCode) -> (String, AbortHandle) {
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().fallback(move || async move { status });
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        })
        .abort_handle();
        (format!("http://{addr}"), handle)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ws_tunnel_records_http_rejection_status_and_classifies_503_vs_401() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = crate::host::RidePaths::new(tmp.path());
        let cred = crate::auth::PeerCredential::key(&paths).unwrap();
        let token = cred.bearer_token().unwrap();

        // 1. Upstream /zenoh returning 503 Service Unavailable must classify as Transport (retryable),
        // NOT Unauthorized, even though TCP is immediately reachable on localhost.
        let (url_503, srv_503) =
            spawn_status_server(axum::http::StatusCode::SERVICE_UNAVAILABLE).await;
        let tunnel_503 = WsZenohTunnel::start(&url_503, token.clone()).await.unwrap();
        let local_addr: SocketAddr = tunnel_503
            .local_locator()
            .strip_prefix("ws/")
            .unwrap()
            .parse()
            .unwrap();
        let _ = connect_async(format!("ws://{local_addr}/")).await;
        assert_eq!(tunnel_503.last_http_status(), Some(503));

        let err_503 =
            crate::zenoh_net::rpc::open_oneshot_peer(&url_503, &cred, Duration::from_secs(3))
                .await
                .expect_err("503 fails oneshot connect");
        assert!(
            matches!(err_503, KernelError::Transport(_)),
            "503 on reachable /zenoh must classify as Transport, got {err_503:?}"
        );
        srv_503.abort();

        // 2. Upstream /zenoh returning 401 Unauthorized must classify as Unauthorized.
        let (url_401, srv_401) = spawn_status_server(axum::http::StatusCode::UNAUTHORIZED).await;
        let tunnel_401 = WsZenohTunnel::start(&url_401, token).await.unwrap();
        let local_addr: SocketAddr = tunnel_401
            .local_locator()
            .strip_prefix("ws/")
            .unwrap()
            .parse()
            .unwrap();
        let _ = connect_async(format!("ws://{local_addr}/")).await;
        assert_eq!(tunnel_401.last_http_status(), Some(401));

        let err_401 =
            crate::zenoh_net::rpc::open_oneshot_peer(&url_401, &cred, Duration::from_secs(3))
                .await
                .expect_err("401 fails oneshot connect");
        assert!(
            err_401.is_unauthorized(),
            "401 on /zenoh must classify as Unauthorized, got {err_401:?}"
        );
        srv_401.abort();
    }
}
