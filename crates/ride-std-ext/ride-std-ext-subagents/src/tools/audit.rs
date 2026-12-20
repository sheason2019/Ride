//! `audit`: read an agent's raw conversation — its records, not a summary.

use super::display;
use crate::api;
use crate::ride::std_agent::events::{RecordEntry, State};
use crate::ride::std_provider::types::{ContentBlock, ToolDisplayStyle, ToolResultBlock, ToolSpec};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const NAME: &str = "audit";

const PREVIEW_CHARS: usize = 240;
const SEARCH_HITS: u32 = 50;

pub(super) const DESCRIPTION: &str = "审查下级子 agent 的原始会话历史：不读摘要，读记录本身。需要核对子 agent \
    的逐字原文、完整代码片段或未截断的工具输出时用它。`action`：\n\
    - `history`：按顺序分页列出记录（record id、附加标记、状态、正文开头），新的一页在前；`before` \
    给某一页里最早那条的 record id 占位继续往更早翻，`limit` 默认 20、最多 100。\n\
    - `read`：按 record id 直读原文，压缩之前的历史也在；`offset`/`max_chars` 分页读完一条长记录（默认 \
    4000、最多 8000 字符），按 `next_offset` 继续。\n\
    - `search`：在全部记录的正文里做大小写不敏感的子串搜索，返回命中的 record 与前后文。\n\
    `agent` 必填，只能审查你的下级子 agent（含孙辈），不能审查自己或其他无关 agent；有谁、各自什么状态，先用 `sub_agents` \
    查看。子 agent 死了、卡住或没汇报，先用 `sub_agents` 看状态，再用 `audit` 查它到底做了什么。\
    只能到达当前会话所选分支，包括它共享的祖先。区分用户指令、模型建议、工具报告的结果，以及虚构的叙述或对白；标记为 cut 的条目是不完整的。";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum AuditAction {
    /// 分页列出会话历史。
    History,
    /// 按 record id 直读原文。
    Read,
    /// 在历史正文里按关键词搜索。
    Search,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct AuditInput {
    action: AuditAction,
    /// 要审查的下级子 agent 名字（含孙辈）。
    agent: String,
    /// `history` 的游标：返回它之前的记录。
    #[serde(default)]
    before: Option<String>,
    /// `history` 一页多少条，默认 20，最多 100。
    #[serde(default)]
    limit: Option<u32>,
    /// `read` 要读的 record UUID。
    #[serde(default)]
    record: Option<String>,
    /// `read` 的 Unicode 字符偏移，默认 0，或用上一次的 next_offset。
    #[serde(default)]
    offset: Option<usize>,
    /// `read` 一次给多少字符，默认 4000，最多 8000。
    #[serde(default)]
    max_chars: Option<usize>,
    /// `search` 的关键词。
    #[serde(default)]
    query: Option<String>,
}

pub(super) fn spec() -> ToolSpec {
    let schema = schemars::schema_for!(AuditInput);
    ToolSpec {
        name: NAME.into(),
        description: DESCRIPTION.into(),
        input_schema_json: serde_json::to_string(&schema).unwrap_or_default(),
        display: display(
            "history",
            "Audited history",
            "审计了历史",
            "Auditing history",
            "正在审计历史",
            ToolDisplayStyle::Prose,
            None,
        ),
    }
}

pub(super) async fn run(agent_id: &str, arguments_json: &str) -> Result<Value, String> {
    let input: AuditInput = serde_json::from_str(arguments_json)
        .map_err(|err| format!("invalid audit arguments: {err}"))?;
    let name = input.agent.trim();
    if name.is_empty() {
        return Err("audit requires a descendant sub-agent name".into());
    }
    let target = api::descendants(agent_id)
        .await?
        .into_iter()
        .find(|row| row.name == name)
        .map(|row| row.agent_id)
        .ok_or_else(|| format!("agent `{name}` is not yours to audit"))?;
    match input.action {
        AuditAction::History => {
            let limit = input.limit.unwrap_or(20).clamp(1, 100);
            let before = input
                .before
                .map(|id| {
                    id.parse()
                        .map_err(|_| "before must be a record id".to_string())
                })
                .transpose()?;
            let rows = api::history_page(&target, before, limit).await?;
            let more = rows.len() == limit as usize;
            let entries: Vec<Value> = rows.iter().rev().map(listed).collect();
            Ok(json!({ "records": entries, "more": more }))
        }
        AuditAction::Read => {
            let record = input.record.as_deref().ok_or("read needs a record UUID")?;
            let id = record.parse().map_err(|_| "bad id".to_string())?;
            let entry = api::history_record(&target, id).await?;
            let text = kept(&entry);
            let offset = input.offset.unwrap_or(0);
            let max = input.max_chars.unwrap_or(4000).min(8000);
            let chars: Vec<char> = text.chars().collect();
            let slice: String = chars.iter().skip(offset).take(max).collect();
            let next = offset + slice.chars().count();
            Ok(json!({
                "record": record,
                "text": slice,
                "next_offset": (next < chars.len()).then_some(next),
                "total_chars": chars.len(),
            }))
        }
        AuditAction::Search => {
            let query = input
                .query
                .as_deref()
                .map(str::trim)
                .filter(|q| !q.is_empty())
                .ok_or("search needs a query")?;
            let limit = input.limit.unwrap_or(SEARCH_HITS).clamp(1, 100);
            let entries = api::search_history(&target, query, limit).await?;
            let total = entries.len();
            Ok(json!({ "query": query, "total": total, "hits": entries }))
        }
    }
}

fn kept(record: &RecordEntry) -> String {
    serde_json::to_string(record).unwrap_or_default()
}

fn state_str(state: State) -> &'static str {
    match state {
        State::Done => "done",
        State::Writing => "writing",
        State::Cut => "cut",
    }
}

fn listed(record: &RecordEntry) -> Value {
    let text = said(record);
    let extra = record
        .prompt
        .extra_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
    json!({
        "record": record.id,
        "extra": extra,
        "state": state_str(record.state),
        "total_chars": kept(record).chars().count(),
        "preview": clip(&text, PREVIEW_CHARS),
    })
}

fn said(record: &RecordEntry) -> String {
    let text = record
        .prompt
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.clone()),
            ContentBlock::ToolResult(result) => Some(
                result
                    .content
                    .iter()
                    .filter_map(|item| match item {
                        ToolResultBlock::Text(text) => Some(text.as_str()),
                        ToolResultBlock::Image(_) | ToolResultBlock::Info(_) => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    if text.trim().is_empty() {
        kept(record)
    } else {
        text
    }
}

fn clip(text: &str, max: usize) -> String {
    let mut clipped: String = text.chars().take(max).collect();
    if text.chars().nth(max).is_some() {
        clipped.push('…');
    }
    clipped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_provider::types::{Prompt as CorePrompt, Role};
    use serde_json::json;

    fn row(prompt: CorePrompt) -> RecordEntry {
        RecordEntry {
            id: "01900000-0000-7000-8000-000000000001".into(),
            parent_id: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            prompt,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: State::Done,
            thinking_ended: None,
        }
    }

    fn prompt(role: Role, content: Vec<ContentBlock>) -> CorePrompt {
        CorePrompt {
            role,
            content,
            extra_json: None,
        }
    }

    #[test]
    fn a_listed_row_previews_its_text() {
        let entry = row(prompt(Role::User, vec![ContentBlock::Text("hello".into())]));
        let listed = listed(&entry);
        assert_eq!(listed["preview"], json!("hello"));
        assert_eq!(listed["state"], json!("done"));
        assert!(listed.get("at").is_none());
    }

    #[test]
    fn audit_requires_a_subagent_name() {
        let parsed = serde_json::from_str::<AuditInput>(r#"{"action":"history"}"#);
        assert!(parsed.is_err());
    }

    #[test]
    fn a_tool_result_previews_the_output_it_kept() {
        let entry = row(prompt(
            Role::ToolResult,
            vec![ContentBlock::ToolResult(
                crate::ride::std_provider::types::ToolResult {
                    tool_use_id: "call".into(),
                    name: "bash".into(),
                    content: vec![ToolResultBlock::Text("half the output".into())],
                    is_error: false,
                },
            )],
        ));
        let listed = listed(&entry);
        assert_eq!(listed["preview"], json!("half the output"));
    }

    #[test]
    fn a_row_without_text_previews_its_json() {
        let entry = row(prompt(Role::Assistant, Vec::new()));
        let listed = listed(&entry);
        let preview = listed["preview"].as_str().expect("a preview");
        assert!(preview.contains("\"id\""), "the row itself: {preview}");
    }
}
