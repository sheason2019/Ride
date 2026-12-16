//! The `ride-std-agent` microservice: agent entities, durable SQLite conversation
//! storage, `agent-events` / `agents` / `agent-rpc` WS endpoints, multi-round
//! turn loop, and history compaction.

mod bus;
mod cancel;
mod compact;
mod compact_policy;
mod entities;
mod model_cache;
mod network;
mod runner;
mod runtime;
mod storage;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-agent/agent-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

use crate::ride::kernel::bus::{Context, ModuleContext};
use crate::ride::kernel::sys::NodeRole;
use crate::ride::std_agent::events::{AgentEvent, ToolOutputEvent};
use crate::ride::std_agent::ext::{ToolOutputDelta, ToolOutputEvent as ExtToolOutput};
use crate::ride::std_provider::types::{ContentBlock, Prompt, PromptDelta, Role, Usage};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use wit_bindgen::rt::async_support::spawn_local;

const API_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/agent#api";
const PROVIDER_DELTA_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/agent#provider-delta";
const TOOL_OUTPUT_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/agent#ext/tool-output";

static RETIRING: AtomicBool = AtomicBool::new(false);

pub(crate) fn is_retiring() -> bool {
    RETIRING.load(Ordering::Acquire)
}

pub(crate) fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub(crate) type Extra = BTreeMap<String, Value>;

impl Usage {
    pub const ZERO: Self = Self {
        input_tokens: None,
        output_tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
    };

    pub fn counted(&self) -> bool {
        *self != Self::ZERO
    }

    pub fn merge(&mut self, newer: Usage) {
        fn take(total: &mut Option<u32>, newer: Option<u32>) {
            if let Some(count) = newer.filter(|count| *count > 0) {
                *total = Some(count);
            }
        }
        take(&mut self.input_tokens, newer.input_tokens);
        take(&mut self.output_tokens, newer.output_tokens);
        self.cache_read_tokens = newer.cache_read_tokens.or(self.cache_read_tokens);
        self.cache_write_tokens = newer.cache_write_tokens.or(self.cache_write_tokens);
    }
}

impl Prompt {
    pub fn new(role: Role, content: Vec<ContentBlock>) -> Self {
        Self {
            role,
            content,
            extra_json: None,
        }
    }

    pub fn extra(&self) -> Extra {
        self.extra_json
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or_default()
    }

    pub fn set_extra(&mut self, extra: &Extra) {
        self.extra_json = (!extra.is_empty()).then(|| serde_json::to_string(extra).unwrap());
    }
}

impl PromptDelta {
    pub fn fold_into(self, answer: &mut Vec<ContentBlock>) {
        match self {
            Self::Text(more) => match answer.last_mut() {
                Some(ContentBlock::Text(text)) => text.push_str(&more),
                _ => answer.push(ContentBlock::Text(more)),
            },
            Self::Thinking(more) => match answer.last_mut() {
                Some(ContentBlock::Thinking(kept)) => {
                    kept.text.push_str(&more.text);
                    if kept.signature.is_none() {
                        kept.signature = more.signature;
                    }
                }
                _ => answer.push(ContentBlock::Thinking(more)),
            },
            Self::ToolCallStop(call) => answer.push(ContentBlock::ToolCall(call)),
            Self::ToolCallStart(_) | Self::Usage(_) | Self::Finish(_) => {}
        }
    }
}

pub struct AgentComponent;

impl exports::ride::kernel::module_guest::Guest for AgentComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Center {
            return Ok(());
        }
        entities::init()?;

        let channels: &[&str] = &[
            entities::api::AGENT_RPC,
            entities::api::AGENTS_STREAM,
            network::AGENT_EVENTS,
            network::LINK_GONE,
            network::LINK_ERROR,
            API_CHANNEL,
            PROVIDER_DELTA_CHANNEL,
            model_cache::MODELS_CHANGED_CHANNEL,
            TOOL_OUTPUT_CHANNEL,
        ];
        let mut subs = Vec::with_capacity(channels.len());
        for &ch in channels {
            subs.push((ch, ctx.subscribe(ch.to_string()).await?));
        }

        model_cache::refresh().await;

        for (ch, mut sub) in subs {
            let concurrent = matches!(
                ch,
                API_CHANNEL | entities::api::AGENT_RPC | network::AGENT_EVENTS
            );
            spawn_local(async move {
                while let Some(c) = sub.next().await {
                    if concurrent {
                        spawn_local(async move {
                            finish_route(route(ch, &c).await, &c);
                        });
                    } else {
                        finish_route(route(ch, &c).await, &c);
                    }
                }
            });
        }

        ctx.ready();
        entities::recover_on_boot().await;
        ctx.wait_teardown().await;

        RETIRING.store(true, Ordering::Release);
        runtime::teardown().await;
        storage::teardown().await;
        entities::teardown().await;
        Ok(())
    }
}

fn finish_route(res: Result<(), String>, ctx: &Context) {
    match res {
        Ok(()) => ctx.finish(),
        Err(err) => ctx.fail(&err),
    }
}

async fn route(channel: &str, ctx: &Context) -> Result<(), String> {
    match channel {
        API_CHANNEL => {
            let caller = ctx.meta().caller;
            let request = ctx.request();
            let answer = entities::api::handle_api(&caller, &request).await;
            ctx.set_response(&answer);
            Ok(())
        }
        PROVIDER_DELTA_CHANNEL => {
            bus::provider_delta(&ctx.request());
            Ok(())
        }
        model_cache::MODELS_CHANGED_CHANNEL => {
            model_cache::apply_changed(&ctx.request());
            Ok(())
        }
        TOOL_OUTPUT_CHANNEL => {
            let Ok(ev) = serde_json::from_slice::<ExtToolOutput>(&ctx.request()) else {
                return Ok(());
            };
            let chunk = match ev.delta {
                ToolOutputDelta::Stdout(chunk) | ToolOutputDelta::Stderr(chunk) => chunk,
            };
            let _ = storage::project(&AgentEvent::ToolOutput(ToolOutputEvent {
                agent_id: ev.agent_id,
                call_id: ev.call_id,
                chunk,
            }))
            .await;
            Ok(())
        }
        entities::api::AGENT_RPC => {
            let peer = network::peer_of(ctx);
            let frame = network::frame_of(ctx);
            entities::api::handle_rpc(peer, frame).await;
            Ok(())
        }
        entities::api::AGENTS_STREAM => {
            let peer = network::peer_of(ctx);
            entities::api::open_agents_stream(peer);
            Ok(())
        }
        network::AGENT_EVENTS => {
            let peer = network::peer_of(ctx);
            let frame = network::frame_of(ctx);
            storage::handle_agent_events(peer, frame).await;
            Ok(())
        }
        network::LINK_GONE => {
            let peer = network::peer_of(ctx);
            storage::drop_peer(&peer);
            entities::api::drop_peer_streams(&peer);
            Ok(())
        }
        network::LINK_ERROR => {
            let peer = network::peer_of(ctx);
            let text = network::frame_of(ctx);
            eprintln!("warning: link {peer} refused a write: {text}");
            Ok(())
        }
        other => Err(format!("ride-std-agent does not listen on `{other}`")),
    }
}

export!(AgentComponent);
