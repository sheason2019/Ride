//! `audit`: what an agent said and did, read back from the records themselves.
//! Moved from `workspace/tools/built_in/audit.rs`, with the same three actions
//! and the same full input schema; data access now goes through the core's
//! controlled history operations.

use crate::ride::std_protocol::ext::{
    AgentOpsRequest, ReadHistoryPageOp, ReadRecordOp, SearchHistoryOp,
};
use crate::ride::std_protocol::types::{ContentBlock, Prompt, ToolDisplayStyle, ToolSpec};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(crate) const NAME: &str = "audit";

const PREVIEW_CHARS: usize = 240;
const SEARCH_HITS: u32 = 50;

pub(crate) const DESCRIPTION: &str = "直接审计原始会话历史：不读摘要，读记录本身。\
    `action`：\n\
    - `history`：按时间列出记录（record id、时间、发送者、状态、正文开头），新的一页在前；\
    `before` 给某一页里最早那条的 record id 占位继续往更早翻，`limit` 默认 20、最多 100。\n\
    - `read`：按 record id 直读原文，压缩之前的历史也在；`offset`/`max_chars` 分页读完一条长记录\
    （默认 4000、最多 8000 字符），按 `next_offset` 继续。\n\
    - `search`：在全部记录的正文里做大小写不敏感的子串搜索，返回命中的 record 与前后文。\n\
    `agent` 省略时审计你自己；填名字时审计你的后代 agent（含孙辈），别人的会被拒绝；\
    有谁、各自什么状态，用 `sub_agents` 看。";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AuditAction {
    /// 分页列出会话历史。
    History,
    /// 按 record id 直读原文。
    Read,
    /// 在历史正文里按关键词搜索。
    Search,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AuditInput {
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

pub(crate) fn spec() -> ToolSpec {
    let schema = schemars::schema::Schema::Object(schemars::schema_for!(AuditInput).schema);
    ToolSpec {
        name: NAME.into(),
        description: DESCRIPTION.into(),
        input_schema_json: serde_json::to_string(&schema).unwrap_or_default(),
        display: crate::display("audit", ToolDisplayStyle::Prose),
    }
}

pub(crate) async fn run(agent_id: &str, input: AuditInput) -> Result<Value, String> {
    let target = match input
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => agent_id.to_string(),
        Some(name) => {
            let children = crate::ops(AgentOpsRequest::ListDescendants(agent_id.to_string()))
                .await?
                .unwrap_or(json!([]));
            let rows: Vec<Value> = serde_json::from_value(children).unwrap_or_default();
            rows.iter()
                .find(|row| row.get("name").and_then(Value::as_str) == Some(name))
                .and_then(|row| row.get("agent_id").and_then(Value::as_str))
                .ok_or_else(|| format!("agent `{name}` is not yours to audit"))?
                .to_string()
        }
    };
    match input.action {
        AuditAction::History => {
            let limit = input.limit.unwrap_or(20).clamp(1, 100);
            let raw = crate::ops(AgentOpsRequest::ReadHistoryPage(ReadHistoryPageOp {
                agent_id: target,
                before: input.before,
                limit,
            }))
            .await?
            .unwrap_or(json!([]));
            let mut rows: Vec<Value> = serde_json::from_value(raw).unwrap_or_default();
            let more = rows.len() == limit as usize;
            rows.reverse();
            let records: Vec<Value> = rows.iter().map(listed).collect();
            Ok(json!({ "records": records, "more": more }))
        }
        AuditAction::Read => {
            let record = input.record.as_deref().ok_or("read needs a record UUID")?;
            let raw = crate::ops(AgentOpsRequest::ReadRecord(ReadRecordOp {
                agent_id: target,
                id: record.to_string(),
            }))
            .await?
            .ok_or("record not found")?;
            let text = kept(&raw);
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
            // The core scans the whole history, not just a page, and reports
            // case-insensitive hits as record entries.
            let raw = crate::ops(AgentOpsRequest::SearchHistory(SearchHistoryOp {
                agent_id: target,
                query: query.to_string(),
                limit,
            }))
            .await?
            .unwrap_or(json!([]));
            let hits: Vec<Value> = serde_json::from_value(raw).unwrap_or_default();
            let total = hits.len();
            Ok(json!({ "query": query, "total": total, "hits": hits }))
        }
    }
}

fn kept(entry: &Value) -> String {
    serde_json::to_string(entry).unwrap_or_default()
}

/// The provider prompt inside a history entry: `body` is an internally tagged
/// `Body`, so the prompt is the body itself with `"kind": "provider"` rather
/// than a nested `"Provider"` key. Deserialise the generated `Prompt` instead
/// of mirroring it by hand.
fn prompt_of(entry: &Value) -> Option<Prompt> {
    let body = entry.get("body")?;
    if body.get("kind").and_then(Value::as_str) != Some("provider") {
        return None;
    }
    serde_json::from_value(body.clone()).ok()
}

fn listed(entry: &Value) -> Value {
    let text = said(entry);
    let extra = prompt_of(entry)
        .and_then(|prompt| prompt.extra_json)
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    json!({
        "record": entry.get("id"),
        "at": entry.get("at"),
        "extra": extra,
        "state": entry.get("state"),
        "total_chars": kept(entry).chars().count(),
        "preview": clip(&text, PREVIEW_CHARS),
    })
}

fn said(entry: &Value) -> String {
    let text = prompt_of(entry)
        .map(|prompt| {
            prompt
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text(text) => Some(text.as_str()),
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

    #[test]
    fn a_listed_entry_reads_at_extra_and_preview_from_an_internally_tagged_body() {
        let entry = serde_json::json!({
            "id": "01900000-0000-7000-8000-000000000001",
            "at": "2026-01-01T00:00:00Z",
            "body": {
                "kind": "provider",
                "role": "User",
                "content": [{ "Text": "look at this" }],
                "extra_json": "{\"source\":\"web\"}"
            },
            "state": "done"
        });
        let row = listed(&entry);
        assert_eq!(row["at"], serde_json::json!("2026-01-01T00:00:00Z"));
        assert_eq!(row["extra"]["source"], serde_json::json!("web"));
        assert_eq!(row["preview"], serde_json::json!("look at this"));
    }
}
