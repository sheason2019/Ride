//! The pure live agent wasm module: live multi-round turn loop and stateless
//! history compaction over `ride-network`, with zero disk or registry coupling.

mod bus;
mod cancel;
mod compact;
mod compact_policy;
mod runner;
mod runtime;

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

use crate::ride::kernel::bus::ModuleContext;
use crate::ride::kernel::sys::NodeRole;
use crate::ride::std_provider::types::{ContentBlock, Prompt, PromptDelta, Role, Usage};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use wit_bindgen::rt::async_support::spawn_local;

const CMD_CHANNEL: &str = "ride-std::agent::cmd";
const PROVIDER_DELTA_CHANNEL: &str = "ride-std::agent::provider-delta";
const REQUEST: &str = "request";
const RESPONSE: &str = "response";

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
        let mut cmd_sub = ctx.subscribe(CMD_CHANNEL.to_string()).await?;
        let mut delta_sub = ctx.subscribe(PROVIDER_DELTA_CHANNEL.to_string()).await?;

        spawn_local(async move {
            while let Some(c) = cmd_sub.next().await {
                spawn_local(async move {
                    let request = c.get_value(REQUEST).unwrap_or_default();
                    match runtime::handle_cmd(&request).await {
                        Ok(answer) => {
                            c.set_value(RESPONSE, answer.as_slice());
                            c.finish();
                        }
                        Err(err) => c.fail(&err),
                    }
                });
            }
        });

        spawn_local(async move {
            while let Some(c) = delta_sub.next().await {
                let request = c.get_value(REQUEST).unwrap_or_default();
                bus::provider_delta(&request);
                c.finish();
            }
        });

        ctx.ready();
        ctx.wait_teardown().await;
        RETIRING.store(true, Ordering::Release);
        runtime::teardown().await;
        Ok(())
    }
}

export!(AgentComponent);
