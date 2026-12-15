//! The ride persistence module: one agent's conversation — its event-projected
//! state, the `snapshot.json` file it is kept as, and the `agent-events` stream
//! that keeps server and client in sync.

pub(crate) mod channels;
pub(crate) mod client;
pub(crate) mod conversation;
pub(crate) mod db;
pub(crate) mod network;
pub(crate) mod persist;
pub(crate) mod project;
pub(crate) mod recovery;
pub(crate) mod server;
pub(crate) mod store;
pub(crate) mod types;
pub(crate) mod wire;

use crate::ride::kernel::bus::{Context, ModuleContext};
use crate::ride::kernel::sys::NodeRole;
use wit_bindgen::rt::async_support::spawn_local;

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

impl exports::ride::kernel::module_guest::Guest for PersistComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        let role = ctx.node_info().role;
        let channels: &[&str] = match role {
            NodeRole::Center => &[
                channels::SERVER_CHANNEL,
                channels::RESOLVE_CONTEXT_CHANNEL,
                channels::AGENT_EVENT_CHANNEL,
                channels::TOOL_OUTPUT_CHANNEL,
                channels::CORE_EXT_STATE,
                channels::AGENT_EVENTS,
                network::LINK_GONE,
            ],
            NodeRole::Peer => &[
                channels::CLIENT_CHANNEL,
                channels::AGENT_EVENTS,
                network::LINK_UP_CH,
                network::LINK_GONE,
                network::LINK_ERROR,
            ],
        };
        for &ch in channels {
            let mut sub = ctx.subscribe(ch.to_string()).await?;
            let concurrent = matches!(
                ch,
                channels::SERVER_CHANNEL
                    | channels::RESOLVE_CONTEXT_CHANNEL
                    | channels::CORE_EXT_STATE
                    | channels::CLIENT_CHANNEL
            ) || (ch == channels::AGENT_EVENTS && role == NodeRole::Center);
            spawn_local(async move {
                while let Some(c) = sub.next().await {
                    if concurrent {
                        spawn_local(async move {
                            finish_route(route(role, ch, &c).await, &c);
                        });
                    } else {
                        finish_route(route(role, ch, &c).await, &c);
                    }
                }
            });
        }
        ctx.ready();
        ctx.wait_teardown().await;
        match role {
            NodeRole::Peer => client::teardown().await,
            NodeRole::Center => {
                // What this instance still owes the disk lands before it stops: a
                // successor's first open reads a settled conversation, not one cut
                // mid-write.
                server::flush_all().await;
                for (_, peer) in server::sessions::every() {
                    server::goodbye_peer(&peer).await;
                }
                server::sessions::drop_all();
            }
        }
        Ok(())
    }
}

fn finish_route(res: Result<(), String>, ctx: &Context) {
    match res {
        Ok(()) => ctx.finish(),
        Err(err) => ctx.fail(&err),
    }
}

async fn route(role: NodeRole, channel: &str, ctx: &Context) -> Result<(), String> {
    let frame = network::frame_of(ctx);
    let peer = network::peer_of(ctx);
    match channel {
        channels::SERVER_CHANNEL => {
            let request: channels::ServerRequest =
                serde_json::from_str(&frame).map_err(|err| err.to_string())?;
            let include_bytes = ctx.get_value("include_bytes").as_deref() == Some(b"1");
            let mut staging_tmp: Option<std::path::PathBuf> = None;
            let request = match request {
                channels::ServerRequest::ImportSnapshot(mut req) => {
                    if let Some(bytes) = ctx.get_value("bytes") {
                        let tmp_dir = std::path::PathBuf::from("/bundle/tmp");
                        std::fs::create_dir_all(&tmp_dir).map_err(|err| err.to_string())?;
                        let tmp_path =
                            tmp_dir.join(format!("import-{}.staging", uuid::Uuid::new_v4()));
                        std::fs::write(&tmp_path, &bytes).map_err(|err| err.to_string())?;
                        req.path = tmp_path.display().to_string();
                        staging_tmp = Some(tmp_path);
                    }
                    channels::ServerRequest::ImportSnapshot(req)
                }
                other => other,
            };
            let result = server::handle(request).await;
            if let Some(tmp_path) = staging_tmp {
                let _ = std::fs::remove_file(tmp_path);
            }
            let answer = match result {
                Ok(channels::ServerReply::Path(path)) if include_bytes => {
                    match std::fs::read(&path) {
                        Ok(bytes) => {
                            ctx.set_value("bytes", bytes.as_slice());
                            channels::ServerResponse::Ok(channels::ServerReply::Path(path))
                        }
                        Err(err) => channels::ServerResponse::Err(crate::wire::Failure::new(
                            "io",
                            format!("{path}: {err}"),
                        )),
                    }
                }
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
            let messages = server::context(&request.agent_id)
                .await
                .map_err(|err| err.message)?;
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
            let mut request: channels::ExtStateRequest =
                serde_json::from_str(&frame).map_err(|err| err.to_string())?;
            scope_ext_request(ctx, &mut request)?;
            let value_json = server::ext_state(request)
                .await
                .map_err(|err| err.message)?;
            let bytes = serde_json::to_vec(&channels::ExtStateResponse { value_json })
                .map_err(|err| err.to_string())?;
            ctx.set_value("response", bytes.as_slice());
            Ok(())
        }
        channels::AGENT_EVENTS => {
            agent_events(role, &peer, &frame).await;
            Ok(())
        }
        network::LINK_GONE => {
            if role == NodeRole::Peer {
                network::drop_events();
            } else {
                server::sessions::drop_peer(&peer);
            }
            Ok(())
        }
        network::LINK_UP_CH => {
            network::link_up().notify_waiters();
            Ok(())
        }
        network::LINK_ERROR => {
            network::deliver_event(frame);
            Ok(())
        }
        other => Err(format!("ride-std-persist does not listen on `{other}`")),
    }
}

fn scope_ext_namespace_parts(
    bundle: Option<&str>,
    module: Option<&str>,
    namespace: &str,
) -> Result<String, String> {
    let bundle = bundle
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "ext_state requires host-stamped caller_bundle".to_string())?;
    let module = module
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "ext_state requires host-stamped caller_module".to_string())?;
    let trimmed = namespace.trim();
    if trimmed.is_empty() {
        return Err("ext_state namespace must not be empty".to_string());
    }
    Ok(format!("{bundle}/{module}::{trimmed}"))
}

fn scope_ext_request(ctx: &Context, request: &mut channels::ExtStateRequest) -> Result<(), String> {
    let bundle = ctx
        .get_value("caller_bundle")
        .and_then(|bytes| String::from_utf8(bytes).ok());
    let module = ctx
        .get_value("caller_module")
        .and_then(|bytes| String::from_utf8(bytes).ok());
    match request {
        channels::ExtStateRequest::Get(key) => {
            key.namespace =
                scope_ext_namespace_parts(bundle.as_deref(), module.as_deref(), &key.namespace)?;
        }
        channels::ExtStateRequest::Set(write) => {
            write.namespace =
                scope_ext_namespace_parts(bundle.as_deref(), module.as_deref(), &write.namespace)?;
        }
    }
    Ok(())
}

fn response<T: serde::Serialize>(answer: &T) -> Vec<u8> {
    serde_json::to_vec(answer).unwrap_or_default()
}

async fn agent_events(role: NodeRole, peer: &str, frame: &str) {
    if role == NodeRole::Peer {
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

#[cfg(test)]
mod tests {
    use super::scope_ext_namespace_parts;

    #[test]
    fn caller_identity_prefixes_and_isolates_ext_state_namespaces() {
        let a = scope_ext_namespace_parts(Some("ride-std"), Some("ride-std-persona"), "persona")
            .unwrap();
        let b =
            scope_ext_namespace_parts(Some("third-party"), Some("evil-mod"), "persona").unwrap();
        assert_ne!(a, b);
        assert!(a.starts_with("ride-std/ride-std-persona::"));
        assert!(scope_ext_namespace_parts(None, Some("m"), "persona").is_err());
        assert!(scope_ext_namespace_parts(Some("b"), Some(""), "persona").is_err());
        assert!(scope_ext_namespace_parts(Some("b"), Some("m"), "  ").is_err());
    }
}
