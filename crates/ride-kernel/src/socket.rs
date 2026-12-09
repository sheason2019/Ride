//! The client's own HTTP and WebSocket dialer.
//!
//! What reaches a daemon from here: one request, and one socket. Both are
//! text and bytes on the wire and nothing else — what a socket carries, who
//! it belongs to, and when it is redialed are [`crate::hub::ConnectionHub`]'s,
//! and how a live socket's halves are wired is [`crate::hub::write_half`]'s,
//! the same wiring the daemon's side of a link runs.

use std::time::Duration;

use futures::stream::{BoxStream, StreamExt, TryStreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

use crate::hub::{CONNECT_TIMEOUT, MAX_SOCKET_FRAME_BYTES, QUIET_AFTER, write_half};

#[derive(Clone, Copy, Default)]
pub struct ClientSocket;

fn build_reqwest_client(no_proxy: bool) -> reqwest::Client {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut builder = reqwest::Client::builder();
    if no_proxy {
        builder = builder.no_proxy();
    }
    #[cfg(target_os = "android")]
    {
        let certs = webpki_root_certs::TLS_SERVER_ROOT_CERTS
            .iter()
            .filter_map(|cert| reqwest::Certificate::from_der(cert.as_ref()).ok());
        builder = builder.tls_certs_only(certs);
    }
    builder.build().expect("reqwest client")
}

pub(crate) fn http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| build_reqwest_client(false))
}

pub(crate) fn http_client_for(url: &str) -> &'static reqwest::Client {
    if crate::host::is_loopback(url) {
        static NO_PROXY: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
        return NO_PROXY.get_or_init(|| build_reqwest_client(true));
    }
    http_client()
}

impl ClientSocket {
    pub fn new() -> Self {
        Self
    }

    pub async fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<Vec<u8>>,
    ) -> Result<(u16, Vec<(String, String)>, Vec<u8>), String> {
        let method = reqwest::Method::from_bytes(method.as_bytes()).map_err(|e| e.to_string())?;
        let mut req = http_client_for(url).request(method, url);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        if let Some(b) = body {
            req = req.body(b);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let out_headers = resp
            .headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
            .collect();
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
        Ok((status, out_headers, bytes))
    }

    /// The dial answers with the link's two halves and the uid the daemon
    /// named itself by in the handshake — the key its end of the link is
    /// registered under, so a frame addressed to it reaches it.
    pub async fn connect_ws(
        &self,
        ws_url: &str,
        headers: &[(String, String)],
    ) -> Result<
        (
            BoxStream<'static, Result<String, String>>,
            mpsc::Sender<String>,
            Option<String>,
        ),
        (Option<u16>, String),
    > {
        Self::dial(ws_url, headers, CONNECT_TIMEOUT).await
    }

    /// The dial, with the handshake's patience spelled out: a peer that takes
    /// the wire but never answers the upgrade fails the dial in `timeout`,
    /// instead of holding the caller in the TCP dark until the OS gives up.
    /// (`timeout` is a parameter for the same reason it is spelled at all: a
    /// test that proves the failure needs it short.)
    async fn dial(
        ws_url: &str,
        headers: &[(String, String)],
        timeout: Duration,
    ) -> Result<
        (
            BoxStream<'static, Result<String, String>>,
            mpsc::Sender<String>,
            Option<String>,
        ),
        (Option<u16>, String),
    > {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut request = ws_url
            .into_client_request()
            .map_err(|e| (None, format!("socket: {e}")))?;
        for (name, value) in headers {
            if let (Ok(hname), Ok(hval)) = (
                tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(name.as_bytes()),
                tokio_tungstenite::tungstenite::http::HeaderValue::from_str(value),
            ) {
                request.headers_mut().insert(hname, hval);
            }
        }
        let mut config = WebSocketConfig::default();
        config.max_message_size = Some(MAX_SOCKET_FRAME_BYTES);
        config.max_frame_size = Some(MAX_SOCKET_FRAME_BYTES);
        let handshake =
            tokio_tungstenite::connect_async_tls_with_config(request, Some(config), true, None);
        let (frames, answer) = match tokio::time::timeout(timeout, handshake).await {
            Ok(Ok(value)) => value,
            Ok(Err(err)) => return Err(Self::handshake_error(err)),
            Err(_) => {
                return Err((
                    None,
                    format!(
                        "socket: the handshake got no answer in {}s",
                        timeout.as_secs()
                    ),
                ));
            }
        };
        let remote = answer
            .headers()
            .get(crate::hub::CONNECT_UID_HEADER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let (inbound, egress) = Self::loops(frames);
        Ok((inbound, egress, remote))
    }

    /// A handshake refusal as the caller reads it: a status the daemon's gate
    /// gave, with its body; a transport failure with the transport's words.
    fn handshake_error(err: tokio_tungstenite::tungstenite::Error) -> (Option<u16>, String) {
        if let tokio_tungstenite::tungstenite::Error::Http(resp) = &err {
            let status = resp.status().as_u16();
            let body = resp
                .body()
                .as_deref()
                .and_then(|b| std::str::from_utf8(b).ok())
                .unwrap_or_default()
                .to_string();
            return (Some(status), body);
        }
        (None, format!("socket: {err}"))
    }

    /// Wire a live socket's halves, and return what the rest of the client
    /// works with: a stream of text frames in, and the sender the hub holds.
    ///
    /// The write half runs in its own task (see [`write_half`]); the read half
    /// is the stream below. Each ends the other: dropping the stream takes the
    /// writer with it, and a writer that gave up — a send that timed out or
    /// failed — ends the stream at once, before its silence window would.
    fn loops<S>(
        frames: tokio_tungstenite::WebSocketStream<S>,
    ) -> (
        BoxStream<'static, Result<String, String>>,
        mpsc::Sender<String>,
    )
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (sink, input) = frames.split();
        let (egress, outgoing) = mpsc::channel::<String>(256);
        // The reader's death takes the writer with it; the writer's death
        // takes the reader: `broke`.
        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel::<()>();
        let (broke_tx, broke_rx) = tokio::sync::oneshot::channel::<()>();
        let (flush_tx, flush_rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let stop = async move {
                let _ = closed_rx.await;
            };
            write_half(sink, outgoing, flush_rx, stop, Some(broke_tx)).await;
        });

        let stream = async_stream::try_stream! {
            let _closed = closed_tx;
            let flush = flush_tx;
            let mut broke = std::pin::pin!(broke_rx);
            tokio::pin!(input);
            let mut deadline = Box::pin(tokio::time::sleep(QUIET_AFTER));
            loop {
                let outcome = tokio::select! {
                    _ = &mut deadline => Err(format!("stream silent for {}s", QUIET_AFTER.as_secs())),
                    // The writer gave up on this socket — a send that failed
                    // or outran its patience. The wire may still read fine,
                    // so the reader ends here instead of waiting out its
                    // silence on a link nobody can write to any more.
                    _ = &mut broke => Err("socket: the write half stopped".to_string()),
                    next = input.next() => Ok(next),
                };
                let Some(frame) = outcome? else { break };
                deadline.as_mut().reset(tokio::time::Instant::now() + QUIET_AFTER);
                match frame.map_err(|e| format!("socket: {e}"))? {
                    tokio_tungstenite::tungstenite::Message::Text(text) => {
                        yield text.to_string();
                    }
                    // The pong the wire queued on this ping leaves now, not
                    // with whatever frame happens to be written next.
                    tokio_tungstenite::tungstenite::Message::Ping(_) => {
                        let _ = flush.send(());
                    }
                    tokio_tungstenite::tungstenite::Message::Close(_) => break,
                    _ => {}
                }
            }
        };

        let mapped: BoxStream<'static, Result<String, String>> =
            Box::pin(stream.map_err(|e: String| e));
        (mapped, egress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio_tungstenite::tungstenite::protocol::Role;

    /// A duplex end whose writes fail once `poison` trips, reads forwarding
    /// as ever: the wire stays readable while the client's sends break, which
    /// is just what a peer that stopped reading looks like to the client.
    struct Poison<S> {
        inner: S,
        poison: Arc<AtomicBool>,
    }

    impl<S: AsyncRead + Unpin> AsyncRead for Poison<S> {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
        }
    }

    impl<S: AsyncWrite + Unpin> AsyncWrite for Poison<S> {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            let this = self.get_mut();
            if this.poison.load(Ordering::SeqCst) {
                return std::task::Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "the peer stopped reading",
                )));
            }
            std::pin::Pin::new(&mut this.inner).poll_write(cx, buf)
        }

        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.get_mut().inner).poll_flush(cx)
        }

        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
        }
    }

    /// A peer that takes the wire but never answers the upgrade is a dial
    /// that fails in the handshake's timeout — with the dialer's own words,
    /// and no daemon status to mistake it for — not one that holds the
    /// caller in the TCP dark until the OS gives up.
    #[tokio::test]
    async fn connect_ws_times_out_on_unresponsive_peer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a local port binds");
        let addr = listener.local_addr().expect("the port has an address");
        // Accept, and say nothing: the SYN is answered by the kernel, the
        // upgrade by nobody.
        tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.expect("the dial arrives");
            std::future::pending::<()>().await;
        });
        let outcome =
            ClientSocket::dial(&format!("ws://{addr}"), &[], Duration::from_millis(200)).await;
        let Err((status, message)) = outcome else {
            panic!("an unresponsive peer fails the dial");
        };
        assert!(
            status.is_none(),
            "the refusal is the dialer's, not a daemon's: {status:?}"
        );
        assert!(
            message.contains("handshake"),
            "the message says what timed out: {message}"
        );
    }

    /// A write half that gave up ends the read half at once. A peer that
    /// stopped reading leaves the wire readable and the sends breaking — the
    /// worst case is a reader that only watches its own silence, which sits
    /// out the whole quiet window mourning a link it could have left at
    /// once. The writer's `broke` is what ends it.
    #[tokio::test]
    async fn writer_failure_ends_reader_immediately() {
        let (client_io, server_io) = tokio::io::duplex(4096);
        let poison = Arc::new(AtomicBool::new(false));
        let client_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
            Poison {
                inner: client_io,
                poison: Arc::clone(&poison),
            },
            Role::Client,
            None,
        )
        .await;
        // The other end of the conversation: reads what the client writes,
        // writes nothing, and is never closed by the test — the client's
        // reader has only one way out, the writer's failure.
        let mut server_ws =
            tokio_tungstenite::WebSocketStream::from_raw_socket(server_io, Role::Server, None)
                .await;
        let (mut reader, egress) = ClientSocket::loops(client_ws);

        // A first frame the server does take: the wire works until it breaks.
        egress
            .send("hello".to_string())
            .await
            .expect("the frame is queued");
        let frame = server_ws
            .next()
            .await
            .expect("the server reads")
            .expect("it reads cleanly");
        assert_eq!(
            frame.into_text().expect("a text frame").as_str(),
            "hello",
            "the wire carried the frame"
        );
        // Then the peer stops reading: the client's next send fails, and that
        // — not any silence — is what the reader must hear.
        poison.store(true, Ordering::SeqCst);

        let outcome = tokio::time::timeout(Duration::from_secs(5), async {
            egress
                .send("goodbye".to_string())
                .await
                .expect("the frame is queued; its write is what fails");
            while let Some(item) = reader.next().await {
                item.expect_err("the reader ends with the writer's refusal");
            }
        })
        .await;
        assert!(
            outcome.is_ok(),
            "the reader ends on the writer's failure, within seconds"
        );
    }
}
