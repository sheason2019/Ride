//! Dispatch: the six machine tools and the road a call takes to one, compiled
//! into one isomorphic module across center and peer nodes.
//!
//! Shared (`machines`, `wire`, the tools): what a `machine` URL is and the
//! schema field it is placed as, the machines this instance can name, the
//! `dispatch` channel a call travels on, and `run_local` — the one road a
//! call takes on this machine whether it came from the agent here or from a
//! peer.
//!
//! Server (`server`, `listing`): the catalog with the URL placed in each tool,
//! each call routed to the machine it names, the calls out to a machine held
//! until their frames come back, the kernel's `machine::join` / `leave` kept
//! as the listing, and how the listing is shown.
//!
//! Client (`client`): where this machine is, for the prompt a client sends.

mod client;
mod instructions_host;
mod instructions_rules;
mod instructions_skills;
mod listing;
mod machines;
mod server;
#[path = "tools_mod.rs"]
mod tools;
mod wire;

use crate::ride::kernel::bus::{Delivery, ModuleContext};
use crate::ride::kernel::sys::NodeRole;
use crate::ride::std_agent::ext::{ToolExecuteRequest, ToolExecuteResponse};
use crate::ride::std_provider::types::{ContentBlock, ToolDisplayMeta, ToolDisplayStyle, ToolSpec};
use crate::ride::tauri::host as tauri_host;
use crate::ride::tauri::types::{I18nEntry, RoutePlacement, RouteSpec, WebSource};
use wit_bindgen::rt::async_support::spawn_local;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-ext-dispatch/dispatch-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

pub struct DispatchComponent;

impl exports::ride::kernel::module_guest::Guest for DispatchComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        let role = ctx.node_info().role;
        let channels: &[&str] = match role {
            NodeRole::Center => {
                machines::init();
                &[
                    "ghcr.io/sheason2019/ride-api/agent#ext/tool-catalog",
                    "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/@self",
                    "ghcr.io/sheason2019/ride-api/agent#ext/compaction-facts",
                    "ghcr.io/sheason2019/ride-api/agent#ext/instruction",
                    "host/kernel#ext/http",
                    "host/kernel#module/rpc",
                    machines::JOIN,
                    machines::LEAVE,
                    wire::CHANNEL,
                ]
            }
            NodeRole::Peer => &[
                "ghcr.io/sheason2019/ride-api/agent#ext/prompt-ingest",
                wire::CHANNEL,
            ],
        };
        for &ch in channels {
            let mut sub = ctx.subscribe(ch.to_string()).await?;
            let concurrent = !matches!(ch, machines::JOIN | machines::LEAVE);
            spawn_local(async move {
                while let Some(d) = sub.next().await {
                    if concurrent {
                        spawn_local(async move {
                            match handle_channel(ch, &d).await {
                                Ok(bytes) => d.reply(&bytes),
                                Err(err) => d.fail(&err),
                            }
                        });
                    } else {
                        match handle_channel(ch, &d).await {
                            Ok(bytes) => d.reply(&bytes),
                            Err(err) => d.fail(&err),
                        }
                    }
                }
            });
        }
        if role == NodeRole::Peer && ctx.has_extension("ride:tauri@0.1.2") {
            let machines_source = match option_env!("RIDE_STD_VITE_URL") {
                Some(base) if !base.trim().is_empty() => WebSource::Remote(format!(
                    "{}/entries/dispatch/index.html",
                    base.trim().trim_end_matches('/')
                )),
                _ => WebSource::Static("index.html".into()),
            };
            tauri_host::set_web_source(&machines_source)?;
            tauri_host::register_route(&RouteSpec {
                path: "/machines".into(),
                title: "Machines".into(),
                title_i18n: vec![I18nEntry {
                    lang: "zh".into(),
                    text: "执行机".into(),
                }],
                placement: RoutePlacement::SettingsTab,
                icon: Some("terminal".into()),
                order: 20,
                is_default: false,
            })?;
        }
        ctx.ready();
        ctx.wait_teardown().await;
        server::retire_every_caller();
        Ok(())
    }
}

async fn handle_channel(channel: &str, d: &Delivery) -> Result<Vec<u8>, String> {
    let payload = || d.payload();
    let peer = || d.meta().peer.unwrap_or_default();
    match channel {
        "ghcr.io/sheason2019/ride-api/agent#ext/tool-catalog" => server::catalog(d).await,
        "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/@self" => server::execute(d).await,
        "ghcr.io/sheason2019/ride-api/agent#ext/compaction-facts" => server::facts(d).await,
        "ghcr.io/sheason2019/ride-api/agent#ext/instruction" => listing::instruction(d).await,
        "host/kernel#ext/http" => listing::http(d).await,
        "host/kernel#module/rpc" => listing::rpc(),
        machines::JOIN => {
            machines::joined(&peer(), &payload());
            Ok(Vec::new())
        }
        machines::LEAVE => {
            machines::left(&peer());
            server::fail_owed(&peer(), "the machine left");
            Ok(Vec::new())
        }
        "ghcr.io/sheason2019/ride-api/agent#ext/prompt-ingest" => client::prompt_ingest(d).await,
        wire::CHANNEL => server::serve(&peer(), d).await.map(|()| Vec::new()),
        other => Err(format!(
            "ride-std-ext-dispatch does not listen on `{other}`"
        )),
    }
}

export!(DispatchComponent);

/// The tools that take a machine URL, by name.
pub const CLAIMED: [&str; 6] = ["bash", "read", "write", "edit", "grep", "glob"];

/// The six tools' specs as the catalog offers them, before the machine URL is
/// placed in each.
pub fn specs() -> Vec<ToolSpec> {
    tools::specs()
}

/// The six tools' presentation metadata, spelled once. `summary_key` names the
/// argument that makes a one-line card; `location_key` names the path shown
/// beside it; `tail_preview` says a long output is read from its end.
pub fn display_for(name: &str) -> ToolDisplayMeta {
    use ToolDisplayStyle::{Code, Path};
    let (verb, style, tail, summary, location): (
        &str,
        ToolDisplayStyle,
        bool,
        Option<&str>,
        Option<&str>,
    ) = match name {
        "bash" => ("run", Code, true, Some("command"), None),
        "read" => ("read", Path, false, Some("path"), Some("path")),
        "write" => ("write", Path, false, Some("path"), Some("path")),
        "edit" => ("edit", Path, false, Some("path"), Some("path")),
        "grep" | "glob" => ("search", Code, false, Some("pattern"), Some("path")),
        _ => (name, Code, false, None, None),
    };
    ToolDisplayMeta {
        verb: Some(verb.into()),
        style,
        tail_preview: tail,
        summary_key: summary.map(str::to_string),
        location_key: location.map(str::to_string),
    }
}

/// A call as it ended: `answer` as the content.
pub fn answered(answer: Result<Vec<ContentBlock>, String>) -> ToolExecuteResponse {
    let (content, is_error) = match answer {
        Ok(blocks) => (blocks, false),
        Err(reason) => (vec![ContentBlock::Text(reason)], true),
    };
    ToolExecuteResponse {
        content_json: serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
        is_error,
    }
}

/// Run one of the six tools here, streaming what it prints to the caller's
/// sink when it named one; the response comes back as it ended.
pub async fn run_local(
    request: ToolExecuteRequest,
    cwd: Option<String>,
    remote_peer: Option<&str>,
) -> ToolExecuteResponse {
    tools::execute(request, cwd.map(std::path::PathBuf::from), remote_peer).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_response_that_failed_before_a_tool_ran_is_an_error_answer() {
        let failed = answered(Err("no such machine".to_string()));
        assert!(failed.is_error);
        let content: Vec<ContentBlock> = serde_json::from_str(&failed.content_json).unwrap();
        assert_eq!(content, vec![ContentBlock::Text("no such machine".into())]);
    }

    #[test]
    fn a_tool_is_shown_by_its_own_verb_and_its_own_path() {
        let bash = display_for("bash");
        assert_eq!(bash.verb.as_deref(), Some("run"));
        assert_eq!(bash.summary_key.as_deref(), Some("command"));
        assert!(bash.tail_preview, "a long output is read from its end");
        let read = display_for("read");
        assert_eq!(read.verb.as_deref(), Some("read"));
        assert_eq!(read.location_key.as_deref(), Some("path"));
        assert!(!read.tail_preview);
        let grep = display_for("grep");
        assert_eq!(grep.verb.as_deref(), Some("search"));
        assert_eq!(grep.summary_key.as_deref(), Some("pattern"));
        assert_eq!(grep.location_key.as_deref(), Some("path"));
    }

    #[test]
    fn a_tool_that_is_not_ours_is_shown_by_its_name() {
        let other = display_for("machines");
        assert_eq!(other.verb.as_deref(), Some("machines"));
        assert!(other.summary_key.is_none());
    }
}
