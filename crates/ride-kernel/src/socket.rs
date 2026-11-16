//! The client's own HTTP and WebSocket dialer.
//!
//! What reaches a daemon from here: one request, and one socket. Both are
//! text and bytes on the wire and nothing else — what a socket carries, who
//! it belongs to, and when it is redialed are [`crate::host::ConnectionHub`]'s.

use futures::SinkExt;
use futures::stream::{BoxStream, StreamExt, TryStreamExt};
use tokio::sync::mpsc;

use crate::host::{MAX_SOCKET_FRAME_BYTES, PING_EVERY, QUIET_AFTER};

#[derive(Clone)]
pub struct ClientSocket {
    http: reqwest::Client,
}

impl Default for ClientSocket {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientSocket {
    pub fn new() -> Self {
        Self {
            http: reqwest::Client::new(),
        }
    }

    pub async fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<Vec<u8>>,
    ) -> Result<(u16, Vec<(String, String)>, Vec<u8>), String> {
        let method = reqwest::Method::from_bytes(method.as_bytes()).map_err(|e| e.to_string())?;
        let mut req = self.http.request(method, url);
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

    pub async fn connect_ws(
        &self,
        ws_url: &str,
        headers: &[(String, String)],
    ) -> Result<
        (
            BoxStream<'static, Result<String, String>>,
            mpsc::Sender<String>,
        ),
        (Option<u16>, String),
    > {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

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
        let (frames, _) =
            tokio_tungstenite::connect_async_tls_with_config(request, Some(config), true, None)
                .await
                .map_err(|err| {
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
                })?;

        let (mut sink, input) = frames.split();
        let (egress, mut outgoing) = mpsc::channel::<String>(256);
        let (closed_tx, mut closed_rx) = tokio::sync::oneshot::channel::<()>();

        tokio::spawn(async move {
            let mut beat = tokio::time::interval(PING_EVERY);
            beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = &mut closed_rx => break,
                    _ = beat.tick() => {
                        if sink
                            .send(tokio_tungstenite::tungstenite::Message::Ping(Vec::new().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Some(text) = outgoing.recv() => {
                        if sink
                            .send(tokio_tungstenite::tungstenite::Message::Text(text.into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
            let _ = sink.close().await;
        });

        let stream = async_stream::try_stream! {
            let _closed = closed_tx;
            tokio::pin!(input);
            let mut deadline = Box::pin(tokio::time::sleep(QUIET_AFTER));
            loop {
                let outcome = tokio::select! {
                    _ = &mut deadline => Err(format!("stream silent for {}s", QUIET_AFTER.as_secs())),
                    next = input.next() => Ok(next),
                };
                let Some(frame) = outcome? else { break };
                deadline.as_mut().reset(tokio::time::Instant::now() + QUIET_AFTER);
                match frame.map_err(|e| format!("socket: {e}"))? {
                    tokio_tungstenite::tungstenite::Message::Text(text) => {
                        yield text.to_string();
                    }
                    tokio_tungstenite::tungstenite::Message::Close(_) => break,
                    _ => {}
                }
            }
        };

        Ok((Box::pin(stream.map_err(|e: String| e)), egress))
    }
}
