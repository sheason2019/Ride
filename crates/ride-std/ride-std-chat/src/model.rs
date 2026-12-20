//! Serde DTOs for `ride-std-client` RPC & stream payloads consumed by `ride-std-chat`.
//!
//! Zero knowledge of any extension module: renders generic badges, folded cards,
//! tool sections, chrome slot strings, and bottom panel rows.

use serde::Deserialize;

pub const CLIENT_TARGET: &str = "interface:ghcr.io/sheason2019/ride-api/client";
pub const CLIENT_STREAM: &str = "ghcr.io/sheason2019/ride-api/client#stream";
pub const CHAT_EXT_PASTE: &str = "ghcr.io/sheason2019/ride-api/chat#ext/paste";

pub const TOPIC_ACTIVE_AGENT: &str = "ride-std.active-agent";

pub const ROUTE_AGENTS: &str = "/agents";
pub const ROUTE_MODELS: &str = "/models";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub enum BadgeTone {
    #[default]
    Muted,
    Accent,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct I18nLabel {
    pub lang: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct SlotBadge {
    pub text: Option<String>,
    pub live_since_ms: Option<i64>,
    pub tone: BadgeTone,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ToolSection {
    pub label: String,
    pub text: String,
    pub tone: BadgeTone,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct FoldedPart {
    pub header: String,
    pub header_i18n: Vec<I18nLabel>,
    pub summary: Option<String>,
    pub text: String,
    pub badges: Vec<SlotBadge>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ChromeSlotItem {
    pub slot: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct PanelKeyBinding {
    pub key: String,
    pub action: String,
    pub label: Option<String>,
    pub blur: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct PanelSlotRow {
    pub id: String,
    pub label: String,
    pub active: bool,
    pub status_text: String,
    pub tone: BadgeTone,
    pub spinner: bool,
    pub badges: Vec<SlotBadge>,
    pub bindings: Vec<PanelKeyBinding>,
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

pub fn resolve_i18n_label(default: &str, labels: &[I18nLabel], lang: &str) -> String {
    let prefix = lang.split('-').next().unwrap_or(lang).to_ascii_lowercase();
    if let Some(found) = labels
        .iter()
        .find(|l| l.lang.to_ascii_lowercase() == prefix && !l.text.trim().is_empty())
    {
        return found.text.clone();
    }
    default.to_string()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct AgentInfo {
    pub id: String,
    pub name: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub description: Option<String>,
    pub busy: bool,
    pub interrupted: bool,
    pub failed: Option<String>,
    pub state_label: String,
    pub badges: Vec<SlotBadge>,
    pub status_label: Option<String>,
    pub context_label: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub enum CommandScope {
    #[default]
    Local,
    Agent,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub enum CommandAction {
    Help,
    Reload,
    Exit,
    Bundles,
    NewAgent,
    Models,
    #[default]
    Agent,
    Extension,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct SlashCommandItem {
    pub name: String,
    pub usage: String,
    pub description: String,
    pub scope: CommandScope,
    pub action: CommandAction,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct SlashAnswer {
    pub name: String,
    pub args: String,
    pub line: String,
    pub scope: Option<CommandScope>,
    pub action: CommandAction,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct InboxItem {
    pub text: String,
    pub media: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct LiveState {
    pub inbox: Vec<InboxItem>,
    pub busy: bool,
    pub state_label: Option<String>,
    pub started: bool,
    pub row_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ModelRecord {
    pub name: String,
    pub provider: String,
    pub default: bool,
    pub id: Option<String>,
    pub context_length: Option<u32>,
    pub max_output_tokens: u32,
    pub effort: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ClientSnapshot {
    pub agents: Vec<AgentInfo>,
    pub models: Vec<ModelRecord>,
    pub commands: Vec<SlashCommandItem>,
    pub chrome_slots: Vec<ChromeSlotItem>,
    pub panel_rows: Vec<PanelSlotRow>,
    pub selected: Option<String>,
    pub live_state: LiveState,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StepMove {
    Whole,
    Moved { data: MovedData },
    Live,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MovedData {
    pub listing: Option<usize>,
    pub changed: Vec<usize>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientStreamEvent {
    Agents {
        data: Vec<AgentInfo>,
    },
    Models,
    Commands {
        data: Vec<SlashCommandItem>,
    },
    Chrome {
        data: Vec<ChromeSlotItem>,
    },
    Panels {
        data: Vec<PanelSlotRow>,
    },
    ConversationStep {
        selected: Option<String>,
        step: StepMove,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum PromptRole {
    User,
    Assistant,
    Compaction,
    Notice,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum PromptStatus {
    Streaming,
    Complete,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ContentPart {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ThinkingPart {
    pub text: String,
    pub ended: bool,
    #[serde(default)]
    pub badges: Vec<SlotBadge>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum ToolStatus {
    Running,
    Succeeded,
    Failed,
    TimedOut,
    Unfinished,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub enum ToolDisplayStyle {
    #[default]
    Code,
    Path,
    Prose,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ToolPart {
    #[serde(default)]
    pub call_id: String,
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub label_i18n: Vec<I18nLabel>,
    #[serde(default)]
    pub running_label: Option<String>,
    #[serde(default)]
    pub running_label_i18n: Vec<I18nLabel>,
    pub summary: Option<String>,
    pub location: Option<String>,
    #[serde(default)]
    pub display_style: ToolDisplayStyle,
    #[serde(default)]
    pub tail_preview: bool,
    pub arguments: Option<String>,
    #[serde(default)]
    pub media: Vec<String>,
    #[serde(default)]
    pub preview: Option<String>,
    #[serde(default)]
    pub sections: Vec<ToolSection>,
    #[serde(default)]
    pub badges: Vec<SlotBadge>,
    pub status: ToolStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct VideoPart {
    pub url: String,
    pub alt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FilePart {
    pub url: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub enum NoticePart {
    Interrupted,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub enum ChatPart {
    Content(ContentPart),
    Thinking(ThinkingPart),
    Tool(ToolPart),
    Folded(FoldedPart),
    Video(VideoPart),
    File(FilePart),
    Notice(NoticePart),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PromptView {
    pub id: String,
    pub role: PromptRole,
    pub status: PromptStatus,
    #[serde(default)]
    pub badges: Vec<SlotBadge>,
    #[serde(default)]
    pub images: Vec<serde_json::Value>,
    #[serde(default)]
    pub parts: Vec<ChatPart>,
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

pub fn tildify(path: &str) -> String {
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
        && let Some(home_str) = home.to_str()
        && !home_str.is_empty()
        && let Some(rest) = path.strip_prefix(home_str)
    {
        return if rest.is_empty() {
            "~".to_string()
        } else if rest.starts_with('/') || rest.starts_with('\\') {
            format!("~{rest}")
        } else {
            format!("~/{rest}")
        };
    }
    path.to_string()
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
    SetModel { model: String },
    NeedsAgent(String),
    RunOnAgent(String),
}

pub fn route_slash_answer(
    answer: Option<&SlashAnswer>,
    has_active_agent: bool,
) -> SlashRouteDecision {
    let Some(ans) = answer else {
        return SlashRouteDecision::Unknown;
    };
    if ans.scope.is_none() {
        return SlashRouteDecision::Unknown;
    }
    match ans.action {
        CommandAction::Help => SlashRouteDecision::Help,
        CommandAction::Bundles => SlashRouteDecision::Bundles,
        CommandAction::Exit => SlashRouteDecision::Exit,
        CommandAction::Reload => SlashRouteDecision::Reload,
        CommandAction::NewAgent => SlashRouteDecision::NewAgent {
            name: ans.args.trim().to_string(),
        },
        CommandAction::Models if ans.args.trim().is_empty() => SlashRouteDecision::OpenModelsModal,
        CommandAction::Models => {
            let model = ans
                .args
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_string();
            if model.is_empty() {
                SlashRouteDecision::OpenModelsModal
            } else {
                SlashRouteDecision::SetModel { model }
            }
        }
        CommandAction::Extension => SlashRouteDecision::RunOnAgent(ans.line.clone()),
        CommandAction::Agent => {
            if has_active_agent {
                SlashRouteDecision::RunOnAgent(ans.line.clone())
            } else {
                SlashRouteDecision::NeedsAgent(ans.name.clone())
            }
        }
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
            scope: Some(CommandScope::Local),
            action: CommandAction::Help,
            ..Default::default()
        };
        assert_eq!(
            route_slash_answer(Some(&help), false),
            SlashRouteDecision::Help
        );
        let ext = SlashAnswer {
            name: "ping".into(),
            line: "/ping".into(),
            scope: Some(CommandScope::Local),
            action: CommandAction::Extension,
            ..Default::default()
        };
        assert_eq!(
            route_slash_answer(Some(&ext), false),
            SlashRouteDecision::RunOnAgent("/ping".into())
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
