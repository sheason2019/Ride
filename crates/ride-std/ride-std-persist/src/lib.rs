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
pub(crate) mod network;
pub(crate) mod persist;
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
            server::project(event)
        }
        channels::CLIENT_CHANNEL => {
            let request: channels::ClientRequest =
                serde_json::from_str(&frame).map_err(|err| err.to_string())?;
            let answer = client::handle(request).await;
            ctx.set_value("response", response(answer).as_slice());
            Ok(())
        }
        channels::CORE_EXT_STATE => {
            let request: channels::ExtStateRequest =
                serde_json::from_str(&frame).map_err(|err| err.to_string())?;
            let value_json = server::ext_state(request)
                .await
                .map_err(|err| err.message)?;
            let bytes = serde_json::to_vec(&channels::ValueJsonResponse { value_json })
                .map_err(|err| err.to_string())?;
            ctx.set_value("response", bytes.as_slice());
            Ok(())
        }
        channels::CORE_AGENT_OPS => {
            let envelope: channels::AgentOpsReadPageEnvelope =
                serde_json::from_str(&frame).map_err(|err| err.to_string())?;
            let Some(op) = envelope.read_history_page else {
                ctx.next().await?;
                return Ok(());
            };
            let before = op
                .before
                .map(|id| {
                    id.parse::<uuid::Uuid>()
                        .map_err(|_| "before must be a record id".to_string())
                })
                .transpose()?;
            let records = server::read_history_page(&op.agent_id, before, op.limit)
                .await
                .map_err(|err| err.message)?;
            let entries: Vec<_> = records.iter().map(server::audit_entry).collect();
            let value_json = Some(serde_json::to_string(&entries).map_err(|err| err.to_string())?);
            let bytes = serde_json::to_vec(&channels::ValueJsonResponse { value_json })
                .map_err(|err| err.to_string())?;
            ctx.set_value("response", bytes.as_slice());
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
    #[derive(serde::Serialize)]
    struct ErrorEnvelope {
        error: wire::Failure,
    }
    match answer {
        Ok(reply) => match serde_json::to_vec(&reply) {
            Ok(bytes) => bytes,
            Err(err) => serde_json::to_vec(&ErrorEnvelope {
                error: wire::Failure::new("internal", err.to_string()),
            })
            .unwrap_or_default(),
        },
        Err(error) => serde_json::to_vec(&ErrorEnvelope { error }).unwrap_or_default(),
    }
}

/// A frame on `agent-events`: a subscribe opens a session, a typed frame is a
/// write for the session already open or a frame for this client's reader.
async fn agent_events(peer: &str, frame: &str) {
    #[derive(serde::Deserialize)]
    struct Peek<'a> {
        #[serde(default, borrow)]
        r#type: Option<&'a str>,
        #[serde(default, borrow)]
        id: Option<&'a str>,
        #[serde(default, borrow)]
        query: Option<&'a str>,
    }
    let Ok(parsed) = serde_json::from_str::<Peek<'_>>(frame) else {
        return;
    };
    if parsed.r#type.is_some() {
        if client::has_selected() {
            network::deliver(channels::AGENT_EVENTS, frame.to_string());
        } else {
            server::sessions::write(peer, frame.to_string());
        }
        return;
    }
    let Some(agent_id) = parsed.id else {
        return;
    };
    let query = parsed.query.unwrap_or_default().to_string();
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
