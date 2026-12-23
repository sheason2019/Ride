//! Shared `ride:std-client/view@0.1.0` DTO re-exports and TUI-specific view
//! helpers for `ride-std-chat`.
//!
//! Zero knowledge of any extension module: renders generic badges, folded cards,
//! tool sections, chrome slot strings, and bottom panel rows.

use serde::Deserialize;

#[cfg(test)]
pub use crate::ride::std_client::view::{
    AgentState, ContentPart, PanelKeyBinding, ToolDisplayStyle, ToolSection,
};
pub use crate::ride::std_client::view::{
    AgentView, BadgeTone, ChatPart, ChromeSlotItem, ClientSnapshot, CommandAction, CommandScope,
    ConversationMove, FoldedPart, LiveState, MessageDraft, ModelView, NoticePart, PanelSlotRow,
    PromptRole, PromptStatus, PromptView, SlashAnswer, SlashCommand, SlotBadge, ThinkingPart,
    ToolPart, ToolStatus,
};

pub const CLIENT_TARGET: &str = "interface:ghcr.io/sheason2019/ride-api/client";
pub const CLIENT_STREAM: &str = "ghcr.io/sheason2019/ride-api/client#stream";
pub const CHAT_EXT_PASTE: &str = "ghcr.io/sheason2019/ride-api/client#ext/paste";

pub const TOPIC_ACTIVE_AGENT: &str = "ride-std.active-agent";

pub const ROUTE_AGENTS: &str = "/agents";
pub const ROUTE_MODELS: &str = "/models";
pub const ROUTE_CONFIG: &str = "/config";

pub fn empty_live_state() -> LiveState {
    LiveState {
        inbox: Vec::new(),
        busy: false,
        state_label: None,
        started: false,
        row_count: 0,
    }
}

pub fn chrome_slot_text(slots: &[ChromeSlotItem], name: &str) -> Option<String> {
    let parts: Vec<&str> = slots
        .iter()
        .filter(|item| item.slot == name)
        .map(|item| item.text.trim())
        .filter(|t| !t.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientStreamEvent {
    Agents {
        data: Vec<AgentView>,
    },
    Models,
    Commands {
        data: Vec<SlashCommand>,
    },
    Chrome {
        data: Vec<ChromeSlotItem>,
    },
    Panels {
        data: Vec<PanelSlotRow>,
    },
    ConversationStep {
        selected: Option<String>,
        step: ConversationMove,
        live: LiveState,
    },
    Error {
        error: StreamErrorDetail,
    },
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct StreamErrorDetail {
    pub code: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct WithdrawReply {
    pub text: String,
    pub media: Vec<String>,
}

pub fn translate_agent_status(raw: &str) -> &str {
    match raw {
        "idle" => "空闲",
        "answering" => "回复中",
        "compacting" => "压缩中",
        "interrupted" => "已中断",
        "failed" => "失败",
        other => other,
    }
}

pub fn now_utc_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn format_elapsed(ms: i64) -> String {
    if ms < 1000 {
        format!("{}ms", ms.max(1))
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        format!("{}m{:02}s", secs / 60, secs % 60)
    }
}

pub fn format_badges(badges: &[SlotBadge], now_ms: i64) -> Option<String> {
    let parts: Vec<String> = badges
        .iter()
        .filter_map(|b| {
            if let Some(since) = b.live_since_ms {
                let ms = (now_ms - since).max(0);
                (ms > 0).then(|| format_elapsed(ms))
            } else {
                b.text
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            }
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashRouteDecision {
    Unknown,
    Help,
    Bundles,
    Exit,
    Reload,
    NewAgent { name: String },
    OpenModelsModal,
    OpenConfigModal { section: Option<String> },
    OpenAgentConfigModal { section: Option<String> },
    SetModel { model: String },
    NeedsAgent(String),
    RunOnAgent(String),
}

pub fn route_slash_answer(ans: Option<&SlashAnswer>, has_agent: bool) -> SlashRouteDecision {
    let Some(ans) = ans else {
        return SlashRouteDecision::Unknown;
    };
    let trimmed_args = ans.args.trim();
    match ans.action {
        CommandAction::Help => SlashRouteDecision::Help,
        CommandAction::Bundles => SlashRouteDecision::Bundles,
        CommandAction::Exit => SlashRouteDecision::Exit,
        CommandAction::Reload => SlashRouteDecision::Reload,
        CommandAction::NewAgent => SlashRouteDecision::NewAgent {
            name: trimmed_args.to_string(),
        },
        CommandAction::Models => {
            if trimmed_args.is_empty() {
                SlashRouteDecision::OpenModelsModal
            } else {
                SlashRouteDecision::SetModel {
                    model: trimmed_args.to_string(),
                }
            }
        }
        CommandAction::Config => {
            let mut parts = trimmed_args.split_whitespace();
            match parts.next() {
                Some("agent") => {
                    if has_agent {
                        SlashRouteDecision::OpenAgentConfigModal {
                            section: parts.next().map(str::to_string),
                        }
                    } else {
                        SlashRouteDecision::NeedsAgent("config agent".into())
                    }
                }
                first => SlashRouteDecision::OpenConfigModal {
                    section: first.map(str::to_string),
                },
            }
        }
        CommandAction::Extension => {
            if !has_agent && ans.scope == Some(CommandScope::Agent) {
                SlashRouteDecision::NeedsAgent(ans.name.clone())
            } else {
                SlashRouteDecision::RunOnAgent(ans.line.clone())
            }
        }
        CommandAction::Agent => {
            if has_agent {
                SlashRouteDecision::RunOnAgent(ans.line.clone())
            } else {
                SlashRouteDecision::NeedsAgent(ans.name.clone())
            }
        }
    }
}

#[cfg(test)]
pub fn sample_agent(id: &str, name: &str, state_label: &str) -> AgentView {
    use crate::ride::std_client::view::TokenMeter;
    AgentView {
        id: id.into(),
        name: name.into(),
        model: None,
        effort: None,
        description: None,
        avatar: None,
        state: AgentState::Idle,
        busy: false,
        interrupted: false,
        failed: None,
        usage: TokenMeter {
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            context_tokens: 0,
            context_window: None,
        },
        state_label: state_label.into(),
        badges: Vec::new(),
        usage_parts: Vec::new(),
        context_label: None,
        status_label: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_slash_answer_distinguishes_local_model_extension_and_agent_actions() {
        assert_eq!(route_slash_answer(None, true), SlashRouteDecision::Unknown);
        let help = SlashAnswer {
            name: "help".into(),
            args: String::new(),
            line: String::new(),
            scope: Some(CommandScope::Local),
            action: CommandAction::Help,
        };
        assert_eq!(
            route_slash_answer(Some(&help), false),
            SlashRouteDecision::Help
        );
        let ext = SlashAnswer {
            name: "ping".into(),
            args: String::new(),
            line: "/ping".into(),
            scope: Some(CommandScope::Local),
            action: CommandAction::Extension,
        };
        assert_eq!(
            route_slash_answer(Some(&ext), false),
            SlashRouteDecision::RunOnAgent("/ping".into())
        );

        let cfg = |args: &str| SlashAnswer {
            name: "config".into(),
            args: args.into(),
            line: format!("/config {args}"),
            scope: Some(CommandScope::Local),
            action: CommandAction::Config,
        };
        assert_eq!(
            route_slash_answer(Some(&cfg("")), false),
            SlashRouteDecision::OpenConfigModal { section: None }
        );
        assert_eq!(
            route_slash_answer(Some(&cfg("mcp")), false),
            SlashRouteDecision::OpenConfigModal {
                section: Some("mcp".into())
            }
        );
        assert_eq!(
            route_slash_answer(Some(&cfg("agent")), true),
            SlashRouteDecision::OpenAgentConfigModal { section: None }
        );
        assert_eq!(
            route_slash_answer(Some(&cfg("agent agent")), true),
            SlashRouteDecision::OpenAgentConfigModal {
                section: Some("agent".into())
            }
        );
        assert_eq!(
            route_slash_answer(Some(&cfg("agent")), false),
            SlashRouteDecision::NeedsAgent("config agent".into())
        );
    }

    #[test]
    fn chrome_slot_text_joins_multiple_contributors() {
        let slots = vec![
            ChromeSlotItem {
                slot: "status_primary".into(),
                text: "dir (main)".into(),
            },
            ChromeSlotItem {
                slot: "status_primary".into(),
                text: "extra".into(),
            },
            ChromeSlotItem {
                slot: "status_primary".into(),
                text: "   ".into(),
            },
            ChromeSlotItem {
                slot: "other".into(),
                text: "ignored".into(),
            },
        ];
        assert_eq!(
            chrome_slot_text(&slots, "status_primary").as_deref(),
            Some("dir (main) · extra")
        );
        assert_eq!(chrome_slot_text(&slots, "missing"), None);
    }
}
