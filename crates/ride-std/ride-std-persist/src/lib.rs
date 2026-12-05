//! The ride persistence module: one agent's conversation — its event-projected
//! state, the `snapshot.json` file it is kept as, and the `agent-events` stream
//! that keeps server and client in sync.

pub(crate) mod channels;
pub(crate) mod client;
pub(crate) mod conversation;
pub(crate) mod network;
pub(crate) mod persist;
pub(crate) mod recovery;
pub(crate) mod server;
pub(crate) mod store;
pub(crate) mod types;
pub(crate) mod wire;

use std::sync::atomic::{AtomicBool, Ordering};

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

static IS_CLIENT: AtomicBool = AtomicBool::new(false);

fn is_client() -> bool {
    IS_CLIENT.load(Ordering::Relaxed)
}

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
        if is_client() {
            client::teardown().await;
        } else {
            // What this instance still owes the disk lands before it stops: a
            // successor's first open reads a settled conversation, not one cut
            // mid-write.
            server::flush_all().await;
            for (_, peer) in server::sessions::every() {
                server::goodbye_peer(&peer).await;
            }
            server::sessions::drop_all();
        }
        Ok(())
    }
}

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
            let answer = match server::handle(request).await {
                Ok(reply) => channels::ServerResponse::Ok(reply),
                Err(failure) => channels::ServerResponse::Err(failure),
            };
            ctx.set_value("response", response(&answer).as_slice());
            Ok(())
        }
        channels::RESOLVE_CONTEXT_CHANNEL => {
            use crate::ride::std_agent::agent::{ResolveContextRequest, ResolveContextResponse};
            let request: ResolveContextRequest =
                serde_json::from_str(&frame).map_err(|err| err.to_string())?;
            let reply = server::handle(channels::ServerRequest::Context(request.agent_id))
                .await
                .map_err(|err| err.message)?;
            let messages = reply.context.unwrap_or_default();
            let bytes = serde_json::to_vec(&ResolveContextResponse { messages })
                .map_err(|err| err.to_string())?;
            ctx.set_value("response", bytes.as_slice());
            Ok(())
        }
        channels::AGENT_EVENT_CHANNEL => {
            let event: channels::AgentEvent =
                serde_json::from_str(&frame).map_err(|err| err.to_string())?;
            server::project(event).await
        }
        channels::TOOL_OUTPUT_CHANNEL => {
            use crate::ride::std_workspace::ext::{
                ToolOutputDelta, ToolOutputEvent as ExtToolOutput,
            };
            let Ok(ev) = serde_json::from_str::<ExtToolOutput>(&frame) else {
                return Ok(());
            };
            let chunk = match ev.delta {
                ToolOutputDelta::Stdout(chunk) | ToolOutputDelta::Stderr(chunk) => chunk,
            };
            server::project(channels::AgentEvent::ToolOutput(
                channels::ToolOutputEvent {
                    agent_id: ev.agent_id,
                    call_id: ev.call_id,
                    chunk,
                },
            ))
            .await
        }
        channels::CLIENT_CHANNEL => {
            IS_CLIENT.store(true, Ordering::Relaxed);
            let request: channels::ClientRequest =
                serde_json::from_str(&frame).map_err(|err| err.to_string())?;
            let answer = match client::handle(request).await {
                Ok(reply) => channels::ClientResponse::Ok(reply),
                Err(failure) => channels::ClientResponse::Err(failure),
            };
            ctx.set_value("response", response(&answer).as_slice());
            Ok(())
        }
        channels::CORE_EXT_STATE => {
            let request: channels::ExtStateRequest =
                serde_json::from_str(&frame).map_err(|err| err.to_string())?;
            let value_json = server::ext_state(request)
                .await
                .map_err(|err| err.message)?;
            let bytes = serde_json::to_vec(&channels::ExtStateResponse { value_json })
                .map_err(|err| err.to_string())?;
            ctx.set_value("response", bytes.as_slice());
            Ok(())
        }
        channels::CORE_HISTORY => {
            use crate::ride::std_workspace::ext::{
                HistoryOpsRequest, HistoryOpsResponse, ReadHistoryPageOp,
            };
            let request: HistoryOpsRequest =
                serde_json::from_str(&frame).map_err(|err| err.to_string())?;
            let value_json = match request {
                HistoryOpsRequest::ReadPage(ReadHistoryPageOp {
                    agent_id,
                    before,
                    limit,
                }) => {
                    if let Some(id) = before.as_deref()
                        && id.parse::<uuid::Uuid>().is_err()
                    {
                        return Err("before must be a record id".to_string());
                    }
                    let reply = server::handle(channels::ServerRequest::Page(
                        crate::ride::std_persist::types::PageRead {
                            agent_id,
                            before,
                            limit,
                        },
                    ))
                    .await
                    .map_err(|err| err.message)?;
                    let records = reply.records.unwrap_or_default();
                    Some(serde_json::to_string(&records).map_err(|err| err.to_string())?)
                }
                HistoryOpsRequest::LastAnswer(agent_id) => {
                    server::handle(channels::ServerRequest::LastAnswer(agent_id))
                        .await
                        .map_err(|err| err.message)?
                        .text
                }
            };
            let bytes = serde_json::to_vec(&HistoryOpsResponse { value_json })
                .map_err(|err| err.to_string())?;
            ctx.set_value("response", bytes.as_slice());
            Ok(())
        }
        channels::AGENT_EVENTS => {
            agent_events(&peer, &frame).await;
            Ok(())
        }
        network::LINK_GONE => {
            if is_client() {
                network::drop_events();
            } else {
                server::sessions::drop_peer(&peer);
            }
            Ok(())
        }
        network::LINK_UP_CH => {
            IS_CLIENT.store(true, Ordering::Relaxed);
            network::link_up().notify_waiters();
            Ok(())
        }
        network::LINK_ERROR => {
            IS_CLIENT.store(true, Ordering::Relaxed);
            network::deliver_event(frame);
            Ok(())
        }
        other => Err(format!("ride-std-persist does not listen on `{other}`")),
    }
}

fn response<T: serde::Serialize>(answer: &T) -> Vec<u8> {
    serde_json::to_vec(answer).unwrap_or_default()
}

async fn agent_events(peer: &str, frame: &str) {
    if is_client() {
        network::deliver_event(frame.to_string());
        return;
    }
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
        server::sessions::write(peer, frame.to_string());
        return;
    }
    let Some(agent_id) = parsed.id else {
        return;
    };
    let query = parsed.query.unwrap_or_default().to_string();
    server::open_agent_events(agent_id, peer, query).await;
}

export!(PersistComponent);
