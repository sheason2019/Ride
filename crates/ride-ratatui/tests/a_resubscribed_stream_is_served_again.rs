//! A peer that names the conversation it already had, on the link it holds now.
//!
//! The stream a daemon keeps per peer is fed by the link that client reads, and
//! that link can go without the daemon noticing: it only finds out when a frame
//! it writes fails to arrive, and a quiet conversation writes none. So the
//! stream kept may be an orphan whose reader is gone.
//!
//! A client redials and names the same conversation from the connection id it
//! always uses. Reusing the orphan swallows that subscribe — it is not a write,
//! so nothing is applied, and nothing opens in place of the stream that stopped
//! — and the client waits on frames nobody will send. That is the silence a
//! resumed phone sat in until it picked a different agent, whose id was a
//! different key.
//!
//! What has to be true: a second subscribe for the same conversation arrives on
//! a fresh stream, and the frames it carries reach the subscriber that asked.

use std::net::SocketAddr;
use std::time::Duration;

use base64::Engine;
use futures::{SinkExt, StreamExt};
use ride_kernel::{ClientCredential, Daemon, DaemonConfig, RidePaths};
use ride_ratatui::engine::DaemonClient;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

const WITHIN: Duration = Duration::from_secs(20);

/// A websocket on `/api/agents/{id}/events`, signed in as `uid`.
async fn connect(home: &std::path::Path, port: u16, agent: &str, uid: &str) -> Ws {
    let paths = RidePaths::new(home.to_path_buf());
    let token = ClientCredential::key(&paths)
        .expect("this home's signing key")
        .token()
        .expect("a token");
    let url = format!("ws://127.0.0.1:{port}/api/agents/{agent}/events");
    let mut request = url.into_client_request().expect("a websocket request");
    request.headers_mut().insert(
        "cookie",
        HeaderValue::from_str(&format!("ride_session={token}")).expect("a header value"),
    );
    request.headers_mut().insert(
        "x-ride-connect-uid",
        HeaderValue::from_str(uid).expect("a uid"),
    );
    let (socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("a signed-in upgrade opens");
    Ws {
        socket,
        uid: uid.to_string(),
        doc: loro::LoroDoc::new(),
    }
}

struct Ws {
    socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    /// The connection id this peer always uses, which is what a redial keeps.
    uid: String,
    /// Everything this subscriber has been sent, accumulated the way a client
    /// accumulates it: a delta only means something on top of its opening.
    doc: loro::LoroDoc,
}

impl Ws {
    /// Asks for `agent`'s conversation, which is what a client sends when it
    /// opens or reopens its stream.
    async fn subscribe(&mut self, agent: &str, vv: Option<String>) {
        let query = match &vv {
            Some(vv) => format!("vv={vv}&chunks=1"),
            None => "chunks=1".to_string(),
        };
        let frame = json!({
            "channel": "agent-events",
            "source": self.uid,
            "value": json!({ "id": agent, "query": query }).to_string(),
        });
        self.socket
            .send(tokio_tungstenite::tungstenite::Message::Text(
                frame.to_string().into(),
            ))
            .await
            .expect("the subscribe is written");
    }

    /// The next text frame the daemon wrote, with its updates applied, or None
    /// when the socket ended.
    async fn next_frame(&mut self) -> Option<Value> {
        loop {
            let frame = self.socket.next().await?;
            let text = match frame {
                // A ping is the heartbeat, and says nothing about the
                // conversation.
                Ok(tokio_tungstenite::tungstenite::Message::Text(text)) => text.to_string(),
                Ok(tokio_tungstenite::tungstenite::Message::Close(_)) | Err(_) => return None,
                Ok(_) => continue,
            };
            let Some(inner) = inner_frame(&text) else {
                continue;
            };
            if let Some(bytes) = inner["update"].as_str().and_then(|update| {
                base64::engine::general_purpose::STANDARD
                    .decode(update)
                    .ok()
            }) {
                let _ = self.doc.import(&bytes);
            }
            return Some(inner);
        }
    }

    /// Reads until the stream announces itself with `ready`.
    async fn until_ready(&mut self, within: Duration) -> bool {
        tokio::time::timeout(within, async {
            while let Some(frame) = self.next_frame().await {
                if frame["type"] == "ready" {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false)
    }

    /// What this subscriber has accumulated, whole: a message that no model
    /// takes in stays in the inbox, and it is still something the stream has to
    /// carry.
    fn held(&self) -> String {
        Value::from(self.doc.get_deep_value()).to_string()
    }

    /// Reads until the conversation this subscriber accumulated holds `needle`.
    async fn until_record(&mut self, needle: &str, within: Duration) -> bool {
        if self.held().contains(needle) {
            return true;
        }
        let deadline = tokio::time::Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return false;
            }
            if tokio::time::timeout(left, self.next_frame()).await.is_err() {
                return false;
            }
            if self.held().contains(needle) {
                return true;
            }
        }
    }
}

/// The `value` of a frame the host wrapped: the daemon's own JSON.
fn inner_frame(text: &str) -> Option<Value> {
    let outer: Value = serde_json::from_str(text).ok()?;
    serde_json::from_str(outer["value"].as_str()?).ok()
}

async fn start_daemon(home: &std::path::Path) -> (SocketAddr, Daemon) {
    let daemon = Daemon::new(DaemonConfig {
        home: home.to_path_buf(),
        port: 0,
        ..DaemonConfig::default()
    })
    .await
    .expect("daemon");
    (SocketAddr::from(([127, 0, 0, 1], daemon.port)), daemon)
}

/// The daemon serves a conversation again to the peer that names it again, and
/// what it sends reaches the subscriber that asked the second time.
#[tokio::test]
async fn a_conversation_named_again_is_served_again() {
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start_daemon(home.path()).await;

    // A client writes the conversation, so there is something to be served.
    let writer = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    let created = writer.create_agent("alice", None, None).await.unwrap();
    let id = created.id;
    writer.select(&id);
    tokio::time::timeout(WITHIN, async {
        loop {
            if writer.conversation().borrow().is_some() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the writer holds a copy");

    // One peer, one connection id — the id a client keeps for its whole life.
    let uid = "machine@resubscribe";
    let mut stream = connect(home.path(), addr.port(), &id, uid).await;
    stream.subscribe(&id, None).await;
    assert!(
        stream.until_ready(WITHIN).await,
        "the first subscribe is served"
    );

    // The same peer names the same conversation again, as a client that
    // redialed does. It is served on a fresh stream, and the frames it carries
    // reach this subscriber.
    stream.subscribe(&id, None).await;
    assert!(
        stream.until_ready(WITHIN).await,
        "naming the conversation again is served again"
    );

    // Something new is written: it has to reach the stream that asked second.
    writer
        .send_chat(&id, "written after the second subscribe", &[])
        .await
        .expect("the send");
    assert!(
        stream
            .until_record("written after the second subscribe", WITHIN)
            .await,
        "the frames after a second subscribe reach the subscriber that asked"
    );
}
