//! Generic peer-side slot hub for `ride-std-peer`.
//!
//! Zero knowledge of any specific extension module: gathers declarative badges,
//! folded cards, tool section overrides, agent list ordering/panels, chrome
//! lines, and dynamic slash commands over `ghcr.io/sheason2019/ride-std-peer#ext/*`.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::protocol::Record;
use crate::protocol::{
    AgentView, ChatPart, ChromeSlotItem, CommandAction, CommandScope, FoldedPart, PanelSlotRow,
    PromptRole, PromptView, SlashCommand, SlotBadge, ToolSection, ToolStatus,
};
use crate::ride::kernel::bus;
use crate::ride::std_provider::types::{ContentBlock, ToolResult};
use crate::view::AgentInfo;

pub const CHAT_EXT_DECORATE_ROW: &str = "ghcr.io/sheason2019/ride-std-peer#ext/decorate-row";
pub const CHAT_EXT_DECORATE_AGENTS: &str = "ghcr.io/sheason2019/ride-std-peer#ext/decorate-agents";
pub const CHAT_EXT_PANELS: &str = "ghcr.io/sheason2019/ride-std-peer#ext/panels";
pub const CHAT_EXT_PANEL_ACTION: &str = "ghcr.io/sheason2019/ride-std-peer#ext/panel-action";
pub const CHAT_EXT_CHROME: &str = "ghcr.io/sheason2019/ride-std-peer#ext/chrome";
pub const CHAT_EXT_COMMANDS: &str = "ghcr.io/sheason2019/ride-std-peer#ext/commands";
pub const CHAT_EXT_COMMAND_RUN: &str = "ghcr.io/sheason2019/ride-std-peer#ext/command-run";
pub const CHAT_EXT_CHANGED: &str = "ghcr.io/sheason2019/ride-std-peer#ext/changed";

const SLOT_TIMEOUT_MS: u64 = 150;

static EXT_CHANGED_TX: LazyLock<broadcast::Sender<()>> = LazyLock::new(|| {
    let (tx, _) = broadcast::channel(32);
    tx
});

pub fn notify_ext_changed() {
    let _ = EXT_CHANGED_TX.send(());
}

pub fn subscribe_ext_changed() -> broadcast::Receiver<()> {
    EXT_CHANGED_TX.subscribe()
}

#[derive(Debug, Clone, Serialize)]
struct RowDecorateRequest<'a> {
    agent_id: &'a str,
    record: &'a Record,
    tool_results: Vec<&'a ToolResult>,
    running_tool_ids: Vec<&'a str>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct RowDecorateResponse {
    header_badges: Vec<SlotBadge>,
    thinking_badges: Vec<SlotBadge>,
    tool_patches: HashMap<String, ToolPatch>,
    fold_as: Option<FoldPatch>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct ToolPatch {
    badges: Vec<SlotBadge>,
    replace_sections: Option<Vec<ToolSection>>,
    preview: Option<String>,
    status: Option<ToolStatus>,
}

#[derive(Debug, Clone, Deserialize)]
struct FoldPatch {
    header: String,
    #[serde(default)]
    header_i18n: BTreeMap<String, String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    badges: Vec<SlotBadge>,
}

#[derive(Debug, Clone, Serialize)]
struct AgentsContextRequest<'a> {
    selected_agent_id: Option<&'a str>,
    agents: &'a [AgentInfo],
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct AgentsDecorateResponse {
    agent_badges: HashMap<String, Vec<SlotBadge>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct PanelsResponse {
    rows: Vec<PanelSlotRow>,
}

#[derive(Debug, Clone, Serialize)]
struct PanelActionRequest<'a> {
    selected_agent_id: Option<&'a str>,
    row_id: &'a str,
    action: &'a str,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct PanelActionResponse {
    handled: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct ChromeResponse {
    items: Vec<ChromeSlotItem>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct CommandsResponse {
    commands: Vec<ExtSlashSpec>,
}

#[derive(Debug, Clone, Deserialize)]
struct ExtSlashSpec {
    name: String,
    #[serde(default)]
    usage: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default = "default_command_scope")]
    scope: CommandScope,
}

fn default_command_scope() -> CommandScope {
    CommandScope::Local
}

#[derive(Debug, Clone, Serialize)]
struct CommandRunRequest<'a> {
    agent_id: Option<&'a str>,
    name: &'a str,
    args: &'a str,
    line: &'a str,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct CommandRunResponse {
    handled: bool,
}

async fn gather_json<Req: Serialize, Resp: for<'de> Deserialize<'de>>(
    channel: &str,
    req: &Req,
) -> Vec<Resp> {
    let Ok(payload) = serde_json::to_vec(req) else {
        return Vec::new();
    };
    let Ok(contributions) = bus::gather(
        channel.to_string(),
        payload,
        bus::GatherOptions {
            scope: bus::GatherScope::Local,
            timeout_ms: Some(SLOT_TIMEOUT_MS),
            trace_id: None,
        },
    )
    .await
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in contributions {
        let Ok(bytes) = item.outcome else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        if let Ok(parsed) = serde_json::from_slice::<Resp>(&bytes) {
            out.push(parsed);
        }
    }
    out
}

pub async fn decorate_row(
    agent_id: &str,
    record: &Record,
    answers: &HashMap<String, super::row::RecordedTool<'_>>,
    view: &mut PromptView,
) {
    let tool_results: Vec<&ToolResult> = answers.values().map(|e| e.result).collect();
    let running_tool_ids: Vec<&str> = view
        .parts
        .iter()
        .filter_map(|p| match p {
            ChatPart::Tool(t) if t.status == ToolStatus::Running => Some(t.call_id.as_str()),
            _ => None,
        })
        .collect();
    let req = RowDecorateRequest {
        agent_id,
        record,
        tool_results,
        running_tool_ids,
    };
    let responses: Vec<RowDecorateResponse> = gather_json(CHAT_EXT_DECORATE_ROW, &req).await;
    apply_row_decorations(view, &responses, &record.prompt.content);
}

fn apply_row_decorations(
    view: &mut PromptView,
    responses: &[RowDecorateResponse],
    content: &[ContentBlock],
) {
    let mut fold_patch: Option<&FoldPatch> = None;
    for resp in responses {
        view.badges.extend(resp.header_badges.clone());
        if !resp.thinking_badges.is_empty()
            && let Some(ChatPart::Thinking(thinking)) = view
                .parts
                .iter_mut()
                .find(|p| matches!(p, ChatPart::Thinking(_)))
        {
            thinking.badges.extend(resp.thinking_badges.clone());
        }
        if !resp.tool_patches.is_empty() {
            for part in &mut view.parts {
                if let ChatPart::Tool(tool) = part
                    && let Some(patch) = resp.tool_patches.get(&tool.call_id)
                {
                    tool.badges.extend(patch.badges.clone());
                    if let Some(sections) = &patch.replace_sections {
                        tool.sections = sections.clone();
                    }
                    if let Some(preview) = &patch.preview {
                        tool.preview = Some(preview.clone());
                    }
                    if let Some(status) = patch.status {
                        tool.status = status;
                    }
                }
            }
        }
        if let Some(fold) = &resp.fold_as {
            fold_patch = Some(fold);
        }
    }
    if let Some(fold) = fold_patch {
        let text = content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut badges = fold.badges.clone();
        badges.append(&mut view.badges);
        view.role = PromptRole::Assistant;
        view.images.clear();
        view.parts = vec![ChatPart::Folded(FoldedPart {
            header: fold.header.clone(),
            header_i18n: fold.header_i18n.clone(),
            summary: fold.summary.clone(),
            text,
            badges,
        })];
    }
}

pub async fn build_agent_views(selected_id: Option<&str>, raw: &[AgentInfo]) -> Vec<AgentView> {
    if raw.is_empty() {
        return Vec::new();
    }
    let req = AgentsContextRequest {
        selected_agent_id: selected_id,
        agents: raw,
    };
    let responses: Vec<AgentsDecorateResponse> = gather_json(CHAT_EXT_DECORATE_AGENTS, &req).await;
    project_agent_views(raw, &responses)
}

fn project_agent_views(raw: &[AgentInfo], responses: &[AgentsDecorateResponse]) -> Vec<AgentView> {
    let mut out = Vec::new();
    for info in raw {
        if info.meta.group.is_some() {
            continue;
        }
        let mut view = crate::view::agent_view(info);
        for resp in responses {
            if let Some(badges) = resp.agent_badges.get(&view.id) {
                view.badges.extend(badges.clone());
            }
        }
        out.push(view);
    }
    out
}

pub async fn gather_panels(selected_id: Option<&str>, raw: &[AgentInfo]) -> Vec<PanelSlotRow> {
    let req = AgentsContextRequest {
        selected_agent_id: selected_id,
        agents: raw,
    };
    let responses: Vec<PanelsResponse> = gather_json(CHAT_EXT_PANELS, &req).await;
    responses.into_iter().flat_map(|r| r.rows).collect()
}

pub async fn run_panel_action(selected_id: Option<&str>, row_id: &str, action: &str) -> bool {
    let req = PanelActionRequest {
        selected_agent_id: selected_id,
        row_id,
        action,
    };
    let responses: Vec<PanelActionResponse> = gather_json(CHAT_EXT_PANEL_ACTION, &req).await;
    responses.iter().any(|r| r.handled)
}

pub async fn gather_chrome(selected_id: Option<&str>, raw: &[AgentInfo]) -> Vec<ChromeSlotItem> {
    let req = AgentsContextRequest {
        selected_agent_id: selected_id,
        agents: raw,
    };
    let responses: Vec<ChromeResponse> = gather_json(CHAT_EXT_CHROME, &req).await;
    responses.into_iter().flat_map(|r| r.items).collect()
}

pub async fn gather_commands() -> Vec<SlashCommand> {
    let responses: Vec<CommandsResponse> = gather_json(CHAT_EXT_COMMANDS, &()).await;
    let mut out = Vec::new();
    for resp in responses {
        for spec in resp.commands {
            let usage = spec.usage.unwrap_or_else(|| format!("/{}", spec.name));
            out.push(SlashCommand {
                name: spec.name,
                usage,
                description: spec.description,
                scope: spec.scope,
                action: CommandAction::Extension,
            });
        }
    }
    out
}

pub async fn run_ext_command(agent_id: Option<&str>, name: &str, args: &str, line: &str) -> bool {
    let req = CommandRunRequest {
        agent_id,
        name,
        args,
        line,
    };
    let responses: Vec<CommandRunResponse> = gather_json(CHAT_EXT_COMMAND_RUN, &req).await;
    responses.iter().any(|r| r.handled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{BadgeTone, PromptStatus, ThinkingPart, ToolDisplayStyle, ToolPart};

    #[test]
    fn row_decorations_merge_badges_sections_and_folding_without_hardcoded_ext_names() {
        let mut view = PromptView {
            id: "r1".into(),
            role: PromptRole::Assistant,
            status: PromptStatus::Complete,
            badges: Vec::new(),
            images: Vec::new(),
            parts: vec![
                ChatPart::Thinking(ThinkingPart {
                    text: "plan".into(),
                    ended: true,
                    badges: Vec::new(),
                }),
                ChatPart::Tool(ToolPart {
                    call_id: "c1".into(),
                    name: "custom".into(),
                    icon: None,
                    label: None,
                    label_i18n: BTreeMap::new(),
                    running_label: None,
                    running_label_i18n: BTreeMap::new(),
                    summary: None,
                    location: None,
                    display_style: ToolDisplayStyle::Code,
                    tail_preview: false,
                    arguments: None,
                    media: Vec::new(),
                    preview: None,
                    sections: Vec::new(),
                    badges: Vec::new(),
                    status: ToolStatus::Succeeded,
                }),
            ],
        };
        let mut patches = HashMap::new();
        patches.insert(
            "c1".into(),
            ToolPatch {
                badges: vec![SlotBadge {
                    text: Some("420ms".into()),
                    live_since_ms: None,
                    tone: BadgeTone::Muted,
                }],
                replace_sections: Some(vec![ToolSection {
                    label: "stdout".into(),
                    text: "ok".into(),
                    tone: BadgeTone::Muted,
                }]),
                preview: Some("ok".into()),
                status: Some(ToolStatus::TimedOut),
            },
        );
        apply_row_decorations(
            &mut view,
            &[RowDecorateResponse {
                header_badges: vec![SlotBadge {
                    text: Some("12:00".into()),
                    live_since_ms: None,
                    tone: BadgeTone::Accent,
                }],
                thinking_badges: vec![SlotBadge {
                    text: Some("350ms".into()),
                    live_since_ms: None,
                    tone: BadgeTone::Muted,
                }],
                tool_patches: patches,
                fold_as: None,
            }],
            &[],
        );
        assert_eq!(view.badges.len(), 1);
        let ChatPart::Thinking(t) = &view.parts[0] else {
            panic!("expected thinking");
        };
        assert_eq!(t.badges[0].text.as_deref(), Some("350ms"));
        let ChatPart::Tool(tool) = &view.parts[1] else {
            panic!("expected tool");
        };
        assert_eq!(tool.badges[0].text.as_deref(), Some("420ms"));
        assert_eq!(tool.sections[0].label, "stdout");
        assert_eq!(tool.status, ToolStatus::TimedOut);

        view.role = PromptRole::User;
        apply_row_decorations(
            &mut view,
            &[RowDecorateResponse {
                fold_as: Some(FoldPatch {
                    header: "Progress".into(),
                    header_i18n: BTreeMap::new(),
                    summary: Some("worker".into()),
                    badges: vec![],
                }),
                ..Default::default()
            }],
            &[ContentBlock::Text("done".into())],
        );
        assert_eq!(view.role, PromptRole::Assistant);
        assert!(view.images.is_empty());
        assert!(matches!(&view.parts[0], ChatPart::Folded(f) if f.text == "done"));
    }

    #[test]
    fn non_main_group_agents_are_hidden_unless_claimed_by_extension() {
        use crate::ride::std_agent::api::AgentMeta;
        use crate::ride::std_agent::events::{Spent, Status};
        let mk = |id: &str, group: Option<&str>| {
            let zero = Spent {
                input_tokens: Some(0),
                output_tokens: Some(0),
                cache_read_tokens: Some(0),
                cache_write_tokens: Some(0),
            };
            AgentInfo {
                meta: AgentMeta {
                    id: id.into(),
                    name: id.into(),
                    model: None,
                    effort: None,
                    created_at: "2026-12-18T12:00:00Z".into(),
                    group: group.map(str::to_string),
                    description: None,
                    avatar: None,
                    extra_json: None,
                    cached_spent: zero,
                    last_active_at: None,
                },
                status: Status::Idle,
                seen_at: "2026-12-18T12:00:00Z".into(),
                spent: zero,
                context: None,
                window: None,
                is_open: false,
            }
        };
        let raw = vec![
            mk("root", None),
            mk("child", Some("subagent")),
            mk("other", Some("other")),
        ];

        let default_views = project_agent_views(&raw, &[]);
        assert_eq!(default_views.len(), 1);
        assert_eq!(default_views[0].id, "root");

        let mut badges = HashMap::new();
        badges.insert(
            "root".to_string(),
            vec![SlotBadge {
                text: Some("2m".into()),
                live_since_ms: None,
                tone: crate::protocol::BadgeTone::Muted,
            }],
        );
        badges.insert(
            "child".to_string(),
            vec![SlotBadge {
                text: Some("ignored".into()),
                live_since_ms: None,
                tone: crate::protocol::BadgeTone::Muted,
            }],
        );
        let decorated = project_agent_views(
            &raw,
            &[AgentsDecorateResponse {
                agent_badges: badges,
            }],
        );
        assert_eq!(decorated.len(), 1);
        assert_eq!(decorated[0].id, "root");
        assert_eq!(decorated[0].badges.len(), 1);
        assert_eq!(decorated[0].badges[0].text.as_deref(), Some("2m"));
    }
}
