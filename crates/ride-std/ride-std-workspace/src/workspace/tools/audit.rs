//! `audit`: read an agent's raw conversation — its records, not a summary.
//!
//! The records are `ride-std-agent`'s; this tool asks for a page, a record or a
//! search over the same channel every other agent operation uses.

use super::display;
use crate::agent_api::{self, Request};
use crate::doc::error::RideError;
use crate::ride::std_provider::types::{ContentBlock, ToolDisplayStyle, ToolResultBlock, ToolSpec};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const NAME: &str = "audit";

const PREVIEW_CHARS: usize = 240;
const SEARCH_HITS: u32 = 50;

pub(super) const DESCRIPTION: &str = "直接审计原始会话历史：不读摘要，读记录本身。压缩后的检查点承载当前任务的完整交接上下文；需要核对更早的逐字原文、\
    完整代码片段或未截断的工具输出时用它。`action`：\n\
    - `history`：按时间列出记录（record id、时间、发送者、状态、正文开头），新的一页在前；`before` \
    给某一页里最早那条的 record id 占位继续往更早翻，`limit` 默认 20、最多 100。\n\
    - `read`：按 record id 直读原文，压缩之前的历史也在；`offset`/`max_chars` 分页读完一条长记录（默认 \
    4000、最多 8000 字符），按 `next_offset` 继续。\n\
    - `search`：在全部记录的正文里做大小写不敏感的子串搜索，返回命中的 record 与前后文。\n\
    `agent` 省略时审计你自己；填名字时审计你的后代 agent（含孙辈），别人的会被拒绝；有谁、各自什么状态，用 `sub_agents` \
    看。子 agent 死了、卡住或没汇报，先用 `sub_agents` 看状态，再用 `audit` 查它到底做了什么。\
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
    /// 省略时审计你自己；填名字时审计该下级 agent（含孙辈）。
    #[serde(default)]
    agent: Option<String>,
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
        display: display("audit", ToolDisplayStyle::Prose),
    }
}

pub(super) async fn run(agent_id: &str, arguments_json: &str) -> Result<Value, String> {
    let input: AuditInput = serde_json::from_str(arguments_json)
        .map_err(|err| format!("invalid audit arguments: {err}"))?;
    let ride = crate::server::workspace().map_err(|err| err.message)?;
    let target = match input
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => agent_id.to_string(),
        Some(name) => crate::agent_api::descendants(&ride, agent_id)
            .await
            .map_err(|err| err.to_string())?
            .into_iter()
            .find(|row| row.name == name)
            .map(|row| row.agent_id)
            .ok_or_else(|| format!("agent `{name}` is not yours to audit"))?,
    };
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
            let rows: Vec<Value> = agent_api::call_typed(&Request::HistoryPage {
                id: target.clone(),
                before,
                limit,
            })
            .await
            .map_err(|err| err.to_string())?;
            let more = rows.len() == limit as usize;
            let entries: Vec<Value> = rows.iter().rev().map(listed).collect();
            Ok(json!({ "records": entries, "more": more }))
        }
        AuditAction::Read => {
            let record = input.record.as_deref().ok_or("read needs a record UUID")?;
            let id = record.parse().map_err(|_| "bad id".to_string())?;
            let entry: Value = agent_api::call_typed(&Request::HistoryRecord {
                id: target.clone(),
                record_id: id,
            })
            .await
            .map_err(|err| match err {
                RideError::Agent { .. } => "record not found".to_string(),
                other => other.to_string(),
            })?;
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
            let entries: Vec<Value> = agent_api::call_typed(&Request::SearchHistory {
                id: target.clone(),
                query: query.to_string(),
                limit,
            })
            .await
            .map_err(|err| err.to_string())?;
            let total = entries.len();
            Ok(json!({ "query": query, "total": total, "hits": entries }))
        }
    }
}

/// The whole row as the JSON text `read` and a non-provider preview print.
/// Going through `Value` keeps the sorted keys the audit answers have always
/// had.
fn kept(entry: &Value) -> String {
    serde_json::to_string(entry).unwrap_or_default()
}

/// The prompt of a provider row, when the row holds one.
fn prompt_of(entry: &Value) -> Option<&Value> {
    let body = entry.get("body")?;
    (body.get("kind").and_then(Value::as_str) == Some("provider")).then_some(body)
}

fn listed(entry: &Value) -> Value {
    let text = said(entry);
    // `extra_json` is stored on the row as text; that is data read from the
    // document, not JSON this tool just wrote and parsed back.
    let extra = prompt_of(entry)
        .and_then(|prompt| prompt.get("extra_json"))
        .and_then(Value::as_str)
        .and_then(|text| serde_json::from_str::<Value>(text).ok());
    json!({
        "record": entry.get("id"),
        "at": entry.get("at"),
        "extra": extra,
        "state": entry.get("state"),
        "total_chars": kept(entry).chars().count(),
        "preview": clip(&text, PREVIEW_CHARS),
    })
}

/// What a row says, in its own words: the text blocks of the prompt it holds,
/// decoded through the generated `ContentBlock` the wire actually carries. A row
/// with no text (a bare tool call, a summary, a notice) prints as its whole JSON,
/// which is what `audit` promises for anything that is not prose.
fn said(entry: &Value) -> String {
    let text = prompt_of(entry)
        .and_then(|prompt| prompt.get("content"))
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|block| serde_json::from_value::<ContentBlock>(block.clone()).ok())
                .filter_map(|block| match block {
                    ContentBlock::Text(text) => Some(text),
                    ContentBlock::ToolResult(result) => Some(
                        result
                            .content
                            .into_iter()
                            .filter_map(|item| match item {
                                ToolResultBlock::Text(text) => Some(text),
                                ToolResultBlock::Image(_) => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n"),
                    ),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    if text.trim().is_empty() {
        kept(entry)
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
    use crate::ride::std_provider::types::{Prompt, Role};
    use serde_json::json;

    /// One history row as the agent module answers it: the engine `Entry` with
    /// its internally tagged `body`.
    fn row(prompt: Prompt) -> Value {
        json!({
            "id": "01900000-0000-7000-8000-000000000001",
            "at": "2026-01-01T00:00:00Z",
            "body": { "kind": "provider", "data": prompt },
            "state": "done",
        })
    }

    fn prompt(role: Role, content: Vec<ContentBlock>) -> Prompt {
        Prompt {
            role,
            content,
            extra_json: None,
        }
    }

    /// The preview is the row's prose, decoded through the `ContentBlock` the
    /// wire actually carries. A hand-written field guess would silently print
    /// the whole JSON instead.
    #[test]
    fn a_listed_row_previews_its_text() {
        let entry = row(prompt(Role::User, vec![ContentBlock::Text("hello".into())]));
        let listed = listed(&entry);
        assert_eq!(listed["preview"], json!("hello"));
        assert_eq!(listed["state"], json!("done"));
    }

    /// A tool result's own text blocks read as prose too: that is what an
    /// `audit` of a running turn is looking for.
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
                    started_at: None,
                    ended_at: None,
                },
            )],
        ));
        let listed = listed(&entry);
        assert_eq!(listed["preview"], json!("half the output"));
    }

    /// A row with no prose prints as its whole JSON rather than as nothing.
    #[test]
    fn a_row_without_text_previews_its_json() {
        let entry = row(prompt(Role::Assistant, Vec::new()));
        let listed = listed(&entry);
        let preview = listed["preview"].as_str().expect("a preview");
        assert!(preview.contains("\"id\""), "the row itself: {preview}");
    }
}
