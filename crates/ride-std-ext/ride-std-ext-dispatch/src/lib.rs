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

use crate::ride::kernel::bus::{
    self, CongestionControl, Delivery, ModuleContext, Priority, PublishOptions, PublishTarget,
    RequestNode, RequestOptions,
};
use crate::ride::kernel::sys::NodeRole;
use crate::ride::std_agent::ext::{ToolExecuteRequest, ToolExecuteResponse};
use crate::ride::std_provider::types::{
    ContentBlock, I18nLabel, ToolDisplayMeta, ToolDisplayStyle, ToolSpec,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use wit_bindgen::rt::async_support::spawn_local;

const CHAT_EXT_CHROME: &str = "ghcr.io/sheason2019/ride-api/chat#ext/chrome";
const CHAT_EXT_PASTE: &str = "ghcr.io/sheason2019/ride-api/chat#ext/paste";
const CHAT_EXT_DECORATE_ROW: &str = "ghcr.io/sheason2019/ride-api/chat#ext/decorate-row";
const CHAT_EXT_CHANGED: &str = "ghcr.io/sheason2019/ride-api/chat#ext/changed";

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
                let live =
                    bus::subscribe_liveliness(machines::PRESENCE_CHANNEL.to_string(), true).await?;
                spawn_center_presence(live);
                &[
                    "ghcr.io/sheason2019/ride-api/agent#ext/tool-catalog",
                    "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/@self",
                    "ghcr.io/sheason2019/ride-api/agent#ext/compaction-facts",
                    "ghcr.io/sheason2019/ride-api/agent#ext/instruction",
                ]
            }
            NodeRole::Peer => &[
                "ghcr.io/sheason2019/ride-api/agent#ext/prompt-ingest",
                CHAT_EXT_CHROME,
                CHAT_EXT_PASTE,
                CHAT_EXT_DECORATE_ROW,
                wire::EXECUTE_CHANNEL,
                wire::IDENTITY_CHANNEL,
            ],
        };
        let mut tasks = Vec::with_capacity(channels.len());
        for &ch in channels {
            let mut sub = ctx.subscribe(ch.to_string()).await?;
            tasks.push(spawn_local(async move {
                while let Some(d) = sub.next().await {
                    if ch == wire::EXECUTE_CHANNEL {
                        spawn_local(wire::serve_execute(d));
                        continue;
                    }
                    spawn_local(async move {
                        match handle_channel(ch, &d).await {
                            Ok(bytes) => d.reply(&bytes),
                            Err(err) => d.fail(&err),
                        }
                    });
                }
            }));
        }
        ctx.ready();
        let presence =
            if role == NodeRole::Peer && !machines::own().identity.machine_code.trim().is_empty() {
                Some(bus::declare_liveliness(machines::PRESENCE_CHANNEL.to_string()).await?)
            } else {
                None
            };
        if role == NodeRole::Peer {
            let _ = bus::publish(
                CHAT_EXT_CHANGED.to_string(),
                Vec::new(),
                PublishOptions {
                    target: PublishTarget::Local,
                    ordering_key: None,
                    congestion: CongestionControl::Drop,
                    priority: Priority::Data,
                    express: false,
                },
            )
            .await;
        }
        ctx.wait_teardown().await;
        drop(presence);
        drop(tasks);
        if role == NodeRole::Peer {
            let _ = bus::publish(
                CHAT_EXT_CHANGED.to_string(),
                Vec::new(),
                PublishOptions {
                    target: PublishTarget::Local,
                    ordering_key: None,
                    congestion: CongestionControl::Drop,
                    priority: Priority::Data,
                    express: false,
                },
            )
            .await;
        }
        Ok(())
    }
}

fn spawn_center_presence(
    mut live: wit_bindgen::rt::async_support::StreamReader<bus::LivelinessEvent>,
) {
    let peer_gens: Rc<RefCell<HashMap<String, u64>>> = Rc::default();
    let mut next_gen: u64 = 0;
    spawn_local(async move {
        while let Some(ev) = live.next().await {
            let Some(peer) = ev
                .peer
                .as_deref()
                .filter(|p| !p.is_empty())
                .map(str::to_string)
            else {
                continue;
            };
            if !ev.alive {
                peer_gens.borrow_mut().remove(&peer);
                machines::left(&peer);
                continue;
            }
            next_gen = next_gen.wrapping_add(1);
            let expected_gen = next_gen;
            peer_gens.borrow_mut().insert(peer.clone(), expected_gen);
            let gens = Rc::clone(&peer_gens);
            spawn_local(async move {
                let res = fetch_peer_identity(
                    &peer,
                    expected_gen,
                    &gens,
                    request_peer_identity,
                    sleep_millis,
                )
                .await;
                if let Err(err) = res {
                    eprintln!(
                        "ride-std-ext-dispatch: failed to fetch identity from peer `{peer}`: {err}"
                    );
                }
            });
        }
    });
}

async fn request_peer_identity(peer: String) -> Result<Vec<u8>, String> {
    bus::request(
        wire::IDENTITY_CHANNEL.to_string(),
        Vec::new(),
        RequestOptions {
            node: RequestNode::Peer(peer),
            allow_draining: false,
            target: None,
            timeout_ms: Some(10_000),
        },
    )
    .await
}

async fn sleep_millis(delay_ms: u64) {
    crate::wasi::clocks::monotonic_clock::wait_for(delay_ms.saturating_mul(1_000_000)).await;
}

async fn fetch_peer_identity<Req, ReqFut, Sleep, SleepFut>(
    peer: &str,
    expected_gen: u64,
    peer_gens: &RefCell<HashMap<String, u64>>,
    mut request: Req,
    mut sleep_ms: Sleep,
) -> Result<(), String>
where
    Req: FnMut(String) -> ReqFut,
    ReqFut: std::future::Future<Output = Result<Vec<u8>, String>>,
    Sleep: FnMut(u64) -> SleepFut,
    SleepFut: std::future::Future<Output = ()>,
{
    const BACKOFF_MS: [u64; 5] = [50, 100, 200, 400, 800];
    let is_current = || peer_gens.borrow().get(peer).copied() == Some(expected_gen);
    let mut last_err = String::new();
    for attempt in 0..=BACKOFF_MS.len() {
        if !is_current() {
            return Ok(());
        }
        match request(peer.to_string()).await {
            Ok(frame) => {
                if is_current() {
                    machines::joined(peer, &frame);
                }
                return Ok(());
            }
            Err(err) => {
                last_err = err;
                if let Some(&delay) = BACKOFF_MS.get(attempt) {
                    sleep_ms(delay).await;
                }
            }
        }
    }
    if is_current() { Err(last_err) } else { Ok(()) }
}

async fn handle_channel(channel: &str, d: &Delivery) -> Result<Vec<u8>, String> {
    match channel {
        "ghcr.io/sheason2019/ride-api/agent#ext/tool-catalog" => server::catalog(d).await,
        "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/@self" => server::execute(d).await,
        "ghcr.io/sheason2019/ride-api/agent#ext/compaction-facts" => server::facts(d).await,
        "ghcr.io/sheason2019/ride-api/agent#ext/instruction" => listing::instruction(),
        "ghcr.io/sheason2019/ride-api/agent#ext/prompt-ingest" => client::prompt_ingest(d).await,
        CHAT_EXT_CHROME => listing::chat_chrome(),
        CHAT_EXT_PASTE => listing::chat_paste(d),
        CHAT_EXT_DECORATE_ROW => listing::chat_decorate_row(d),
        wire::IDENTITY_CHANNEL => {
            serde_json::to_vec(&machines::own().identity).map_err(|err| err.to_string())
        }
        other => Err(format!(
            "ride-std-ext-dispatch does not listen on `{other}`"
        )),
    }
}

export!(DispatchComponent);

/// The tools that take a machine URL, by name.
pub const CLAIMED: [&str; 7] = [
    "bash",
    "read",
    "write",
    "edit",
    "grep",
    "glob",
    "instructions",
];

/// The six tools' specs as the catalog offers them, before the machine URL is
/// placed in each.
pub fn specs() -> Vec<ToolSpec> {
    tools::specs()
}

/// The six tools' presentation metadata, spelled once. `summary_key` names the
/// argument that makes a one-line card; `location_key` names the path shown
/// beside it; `tail_preview` says a long output is read from its end.
pub fn display_for(name: &str) -> ToolDisplayMeta {
    use ToolDisplayStyle::{Code, Path, Prose};
    struct Meta<'a> {
        icon: Option<&'a str>,
        label: &'a str,
        label_zh: Option<&'a str>,
        running: Option<&'a str>,
        running_zh: Option<&'a str>,
        style: ToolDisplayStyle,
        tail: bool,
        summary: Option<&'a str>,
        location: Option<&'a str>,
    }
    let zh = |text: &str| {
        Some(vec![I18nLabel {
            lang: "zh".into(),
            text: text.into(),
        }])
    };
    let meta = match name {
        "bash" => Meta {
            icon: Some("terminal"),
            label: "Ran command",
            label_zh: Some("执行了命令"),
            running: Some("Running command"),
            running_zh: Some("正在执行命令"),
            style: Code,
            tail: true,
            summary: Some("command"),
            location: None,
        },
        "read" => Meta {
            icon: Some("file-text"),
            label: "Read",
            label_zh: Some("读取了"),
            running: Some("Reading"),
            running_zh: Some("正在读取"),
            style: Path,
            tail: false,
            summary: Some("path"),
            location: Some("path"),
        },
        "write" => Meta {
            icon: Some("save"),
            label: "Wrote",
            label_zh: Some("写入了"),
            running: Some("Writing"),
            running_zh: Some("正在写入"),
            style: Path,
            tail: false,
            summary: Some("path"),
            location: Some("path"),
        },
        "edit" => Meta {
            icon: Some("file-edit"),
            label: "Edited",
            label_zh: Some("编辑了"),
            running: Some("Editing"),
            running_zh: Some("正在编辑"),
            style: Path,
            tail: false,
            summary: Some("path"),
            location: Some("path"),
        },
        "grep" | "glob" => Meta {
            icon: Some("search"),
            label: "Searched",
            label_zh: Some("搜索了"),
            running: Some("Searching"),
            running_zh: Some("正在搜索"),
            style: Code,
            tail: false,
            summary: Some("pattern"),
            location: Some("path"),
        },
        "instructions" => Meta {
            icon: Some("file-text"),
            label: "Instructions",
            label_zh: Some("指令规则"),
            running: Some("Reading instructions"),
            running_zh: Some("正在读取指令规则"),
            style: Prose,
            tail: false,
            summary: None,
            location: Some("machine"),
        },
        _ => Meta {
            icon: None,
            label: name,
            label_zh: None,
            running: None,
            running_zh: None,
            style: Code,
            tail: false,
            summary: None,
            location: None,
        },
    };
    ToolDisplayMeta {
        icon: meta.icon.map(str::to_string),
        label: Some(meta.label.into()),
        label_i18n: meta.label_zh.and_then(zh),
        running_label: meta.running.map(str::to_string),
        running_label_i18n: meta.running_zh.and_then(zh),
        style: meta.style,
        tail_preview: meta.tail,
        summary_key: meta.summary.map(str::to_string),
        location_key: meta.location.map(str::to_string),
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

/// Run one of the tools locally; the response comes back as it ended.
pub async fn run_local(request: ToolExecuteRequest, cwd: Option<String>) -> ToolExecuteResponse {
    tools::execute(request, cwd.map(std::path::PathBuf::from), None, None).await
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
    fn a_tool_is_shown_by_its_own_label_and_its_own_path() {
        let bash = display_for("bash");
        assert_eq!(bash.icon.as_deref(), Some("terminal"));
        assert_eq!(bash.label.as_deref(), Some("Ran command"));
        assert_eq!(bash.summary_key.as_deref(), Some("command"));
        assert!(bash.tail_preview, "a long output is read from its end");
        let read = display_for("read");
        assert_eq!(read.icon.as_deref(), Some("file-text"));
        assert_eq!(read.label.as_deref(), Some("Read"));
        assert_eq!(read.location_key.as_deref(), Some("path"));
        assert!(!read.tail_preview);
        let grep = display_for("grep");
        assert_eq!(grep.icon.as_deref(), Some("search"));
        assert_eq!(grep.label.as_deref(), Some("Searched"));
        assert_eq!(grep.summary_key.as_deref(), Some("pattern"));
        assert_eq!(grep.location_key.as_deref(), Some("path"));
        let instructions = display_for("instructions");
        assert_eq!(instructions.icon.as_deref(), Some("file-text"));
        assert_eq!(instructions.label.as_deref(), Some("Instructions"));
        assert_eq!(instructions.style, ToolDisplayStyle::Prose);
        assert_eq!(instructions.location_key.as_deref(), Some("machine"));
    }

    #[test]
    fn a_tool_that_is_not_ours_is_shown_by_its_name() {
        let other = display_for("machines");
        assert_eq!(other.label.as_deref(), Some("machines"));
        assert!(other.summary_key.is_none());
    }

    fn poll_ready<F: std::future::Future>(fut: F) -> F::Output {
        let mut fut = std::pin::pin!(fut);
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        match fut.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(out) => out,
            std::task::Poll::Pending => panic!("unexpected pending future in sync test"),
        }
    }

    #[test]
    fn fetch_peer_identity_retries_transient_errors_then_joins() {
        let peer = "retry-peer@conn1";
        let gens = RefCell::new(HashMap::from([(peer.to_string(), 1u64)]));
        let mut calls = 0usize;
        let frame = serde_json::to_vec(&machines::Identity {
            machine_code: "retry-peer".into(),
            cwd: "/work".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
        })
        .unwrap();
        let res = poll_ready(fetch_peer_identity(
            peer,
            1,
            &gens,
            |_| {
                calls += 1;
                let out = if calls < 3 {
                    Err("not_found: identity not mounted yet".into())
                } else {
                    Ok(frame.clone())
                };
                std::future::ready(out)
            },
            |_| std::future::ready(()),
        ));
        assert!(res.is_ok());
        assert_eq!(calls, 3);
        assert!(
            machines::list()
                .iter()
                .any(|e| e["machine"] == serde_json::json!("retry-peer:/work"))
        );
        machines::left(peer);
    }

    #[test]
    fn fetch_peer_identity_drops_stale_generation_without_ghost_join() {
        let peer = "stale-peer@conn1";
        let gens = RefCell::new(HashMap::from([(peer.to_string(), 1u64)]));
        let frame = serde_json::to_vec(&machines::Identity {
            machine_code: "stale-peer".into(),
            cwd: "/ghost".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
        })
        .unwrap();
        // Peer disconnects (or reconnects with gen 2) before the in-flight response arrives.
        let res = poll_ready(fetch_peer_identity(
            peer,
            1,
            &gens,
            |_| {
                gens.borrow_mut().remove(peer);
                std::future::ready(Ok(frame.clone()))
            },
            |_| std::future::ready(()),
        ));
        assert!(res.is_ok());
        assert!(
            machines::list()
                .iter()
                .all(|e| e["machine"] != serde_json::json!("stale-peer:/ghost"))
        );
    }
}
