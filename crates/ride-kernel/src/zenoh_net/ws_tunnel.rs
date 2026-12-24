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
use tokio_tungstenite::tungstenite::Message;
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
    accept_task: AbortHandle,
}

impl Drop for WsZenohTunnel {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

impl WsZenohTunnel {
    pub async fn start(base_http_url: &str) -> Result<Self, String> {
        let remote_ws_url = zenoh_ws_url(base_http_url)?;
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .map_err(|err| format!("bind local zenoh ws tunnel: {err}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|err| format!("local zenoh ws tunnel addr: {err}"))?;
        let local_locator = format!("ws/{local_addr}");
        let accept_task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let target = remote_ws_url.clone();
                tokio::spawn(async move {
                    let _ = handle_local_conn(stream, &target).await;
                });
            }
        })
        .abort_handle();
        Ok(Self {
            local_locator,
            accept_task,
        })
    }

    pub fn local_locator(&self) -> &str {
        &self.local_locator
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

async fn handle_local_conn(local_tcp: TcpStream, remote_ws_url: &str) -> Result<(), String> {
    let _ = local_tcp.set_nodelay(true);
    let parsed = Url::parse(remote_ws_url).map_err(|err| err.to_string())?;
    match parsed.scheme() {
        "ws" => {
            let (remote_ws, _) =
                tokio::time::timeout(WS_CONNECT_TIMEOUT, connect_async(remote_ws_url))
                    .await
                    .map_err(|_| "remote ws connect timed out".to_string())?
                    .map_err(|err| err.to_string())?;
            let local_ws = accept_async(local_tcp)
                .await
                .map_err(|err| err.to_string())?;
            bridge_ws_streams(local_ws, remote_ws).await;
            Ok(())
        }
        "wss" => {
            let tcp = connect_url_tcp(&parsed, WS_CONNECT_TIMEOUT).await?;
            let _ = tcp.set_nodelay(true);
            let connector = tls_connector()?;
            let server_name = resolve_tls_server_name(&parsed)?;
            let tls = tokio::time::timeout(WS_CONNECT_TIMEOUT, connector.connect(server_name, tcp))
                .await
                .map_err(|_| "remote wss tls handshake timed out".to_string())?
                .map_err(|err| err.to_string())?;
            let (remote_ws, _) =
                tokio::time::timeout(WS_CONNECT_TIMEOUT, client_async(remote_ws_url, tls))
                    .await
                    .map_err(|_| "remote wss handshake timed out".to_string())?
                    .map_err(|err| err.to_string())?;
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
}
