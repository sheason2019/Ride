//! The ride persistence module: one agent's conversation — its Loro document,
//! the snapshot file it is kept as, and the `agent-events` stream that keeps
//! two copies of it one.
//!
//! One wasm is mounted twice, as `ride-std-persist-server` on the kernel table
//! and `ride-std-persist-client` on a client's, and each instance hears only the
//! channels its own `listens` declares. A caller above it — the workspace on the
//! daemon's side, the client on a screen's — asks in the records it already
//! understands and never sees a document byte: the document crosses a link
//! whole or not at all, and here it does not.

pub(crate) mod channels;
pub(crate) mod client;
pub(crate) mod doc;
pub(crate) mod ext;
pub(crate) mod media;
pub(crate) mod network;
pub(crate) mod persist;
pub(crate) mod platform;
pub(crate) mod server;
pub(crate) mod types;
pub(crate) mod wire;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-persist/persist-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

pub struct PersistComponent;

impl exports::ride::kernel::ride_network_guest::Guest for PersistComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        route(&channel, ctx).await
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for PersistComponent {
    async fn init() -> Result<(), String> {
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
        // What this instance still owes the disk lands before it stops: a
        // successor's first open reads a settled conversation, not one cut
        // mid-write.
        server::flush_all().await;
        for (_, peer) in server::sessions::every() {
            server::goodbye_peer(&peer).await;
        }
        server::sessions::drop_all();
        Ok(())
    }
}

/// What a frame on `channel` is: a request to answer, a stream to open, a write
/// for a stream already open, or a link's notice.
async fn route(
    channel: &str,
    ctx: &crate::ride::kernel::ride_network_host::Context,
) -> Result<(), String> {
    let frame = network::frame_of(ctx);
    let peer = network::peer_of(ctx);
    match channel {
        channels::SERVER_CHANNEL => {
            let request: channels::ServerRequest =
                serde_json::from_str(&frame).map_err(|err| err.to_string())?;
            let answer = server::handle(request).await;
            ctx.set_value("response", response(answer).as_slice());
            Ok(())
        }
        channels::AGENT_EVENT_CHANNEL => {
            let event: channels::AgentEvent =
                serde_json::from_str(&frame).map_err(|err| err.to_string())?;
            server::project::apply(event)
        }
        channels::CLIENT_CHANNEL => {
            let request: channels::ClientRequest =
                serde_json::from_str(&frame).map_err(|err| err.to_string())?;
            let answer = client::handle(request).await;
            ctx.set_value("response", response(answer).as_slice());
            Ok(())
        }
        channels::AGENT_EVENTS => {
            agent_events(&peer, &frame).await;
            Ok(())
        }
        network::LINK_GONE => {
            server::sessions::drop_peer(&peer);
            network::drop_streams(&[network::LINK_UP_CH]);
            Ok(())
        }
        network::LINK_UP_CH => {
            network::link_up().notify_waiters();
            Ok(())
        }
        // A refused write: the transport names the frame the daemon or the
        // link gave, and a reader waiting on the stream is the one that acts
        // on it.
        network::LINK_ERROR => {
            network::deliver(channels::AGENT_EVENTS, frame);
            Ok(())
        }
        other => Err(format!("ride-std-persist does not listen on `{other}`")),
    }
}

/// The frame an answered request writes back: the reply, or the refusal.
fn response<T: serde::Serialize>(answer: Result<T, wire::Failure>) -> Vec<u8> {
    let value = match answer {
        Ok(reply) => match serde_json::to_value(reply) {
            Ok(value) => value,
            Err(err) => refused(wire::Failure::new("internal", err.to_string())),
        },
        Err(refusal) => refused(refusal),
    };
    serde_json::to_vec(&value).unwrap_or_default()
}

fn refused(failure: wire::Failure) -> serde_json::Value {
    serde_json::json!({ "error": failure })
}

/// A frame on `agent-events`: a subscribe opens a session, a typed frame is a
/// write for the session already open.
///
/// The one channel both ends hear. On the daemon's side a typed frame is a
/// write for the session its peer holds and a subscribe opens one; on a
/// client's side nothing is servable, and what arrives is the conversation
/// moving, which its reader takes. Each side's half is a no-op on the other,
/// so both calls are made and neither needs to know which side it is.
async fn agent_events(peer: &str, frame: &str) {
    let parsed: serde_json::Value = match serde_json::from_str(frame) {
        Ok(value) => value,
        Err(_) => return,
    };
    if parsed.get("type").is_some() {
        // A frame from the far end: a write for the daemon's session, and a
        // conversation moving for a client's reader.
        server::sessions::write(peer, frame.to_string());
        network::deliver(channels::AGENT_EVENTS, frame.to_string());
        return;
    }
    let Some(agent_id) = parsed.get("id").and_then(|id| id.as_str()) else {
        return;
    };
    let query = parsed
        .get("query")
        .and_then(|query| query.as_str())
        .unwrap_or_default()
        .to_string();
    let (inbound, incoming) = tokio::sync::mpsc::unbounded_channel();
    let agent_id = agent_id.to_string();
    let opened = server::agent_events(agent_id.clone(), query, incoming).await;
    match opened {
        Ok(frames) => server::sessions::open(&agent_id, peer, frames, inbound),
        Err(failure) => {
            if let Ok(text) = serde_json::to_string(&wire::SyncFrame::Error { failure }) {
                let _ = network::emit(channels::AGENT_EVENTS, Some(peer), text).await;
            }
        }
    }
}

export!(PersistComponent);
