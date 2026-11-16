//! `audit`: what an agent said and did, read back from the records themselves.
//!
//! Nothing here writes, and nothing here summarizes: an agent reads its own
//! conversation — and its sub-agents' — as it is kept, compaction and all, so
//! what it goes on from is the record rather than somebody's account of it.

use crate::workspace::conversation::History;
use crate::workspace::error::RideError;
use crate::workspace::store::model::prompts;
use crate::workspace::tools::{Context, ToolEvent, TypedTool, json, once};
use futures::stream::BoxStream;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// How much of a record a listing shows before the caller has to read it.
const PREVIEW_CHARS: usize = 240;
/// How much of the text around a search hit is quoted back.
const AROUND_CHARS: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuditAction {
    /// 分页列出会话历史。
    History,
    /// 按 record id 直读原文。
    Read,
    /// 在历史正文里按关键词搜索。
    Search,
    /// 列出自己能审计的下级 agent。
    Agents,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuditInput {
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

pub(in crate::workspace::tools) struct Audit(pub Arc<Context>);

impl TypedTool for Audit {
    const NAME: &'static str = "audit";
    const DESCRIPTION: &'static str = "直接审计原始会话历史：不读摘要，读记录本身。\
        `action`：\n\
        - `history`：按时间列出记录（record id、时间、发送者、状态、正文开头），新的一页在前；\
        `before` 给某一页里最早那条的 record id 占位继续往更早翻，`limit` 默认 20、最多 100。\n\
        - `read`：按 record id 直读原文，压缩之前的历史也在；`offset`/`max_chars` 分页读完一条长记录\
        （默认 4000、最多 8000 字符），按 `next_offset` 继续。\n\
        - `search`：在全部记录的正文里做大小写不敏感的子串搜索，返回命中的 record 与前后文。\n\
        - `agents`：列出你能审计的下级 agent（含孙辈）及其 id、状态、最后活动时间。\n\
        `agent` 省略时审计你自己；填名字时审计你的后代 agent，别人的 agent 会被拒绝。";
    type Input = AuditInput;

    fn execute(&self, input: AuditInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            let ride = self.0.ride()?;
            let asked = input
                .agent
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty());
            let (agent_id, agent_name) = match asked {
                None => (self.0.agent_id.clone(), self.0.me().await?.name),
                Some(name) => {
                    let record = ride
                        .agent_named(name)
                        .await?
                        .ok_or_else(|| RideError::Usage {
                            usage: format!("no agent named `{name}`"),
                        })?;
                    (record.id, record.name)
                }
            };
            let agents = ride.agents().await?;
            let parents: HashMap<&str, Option<&str>> = agents
                .iter()
                .map(|agent| (agent.id.as_str(), agent.parent_id.as_deref()))
                .collect();
            if !descends_from(&self.0.agent_id, &agent_id, &parents) {
                return Err(format!("agent `{agent_name}` is not yours to audit").into());
            }
            match input.action {
                AuditAction::History => {
                    let limit = input.limit.unwrap_or(20).clamp(1, 100);
                    let before = record_id(input.before.as_deref())?;
                    let mut page = ride
                        .agent(&agent_id)
                        .await?
                        .history()
                        .page(before, limit)
                        .await?;
                    // Newest first: an audit starts where the work stopped,
                    // and the last row of the page is the cursor for older.
                    let more = page.len() as u32 == limit;
                    page.reverse();
                    let records: Vec<Value> = page.iter().map(listed).collect();
                    json(&serde_json::json!({
                        "agent": agent_name,
                        "records": records,
                        "more": more,
                    }))
                }
                AuditAction::Read => {
                    let record =
                        record_id(input.record.as_deref())?.ok_or("read needs a record UUID")?;
                    let read = ride
                        .agent(&agent_id)
                        .await?
                        .history()
                        .read_record(
                            record,
                            input.offset.unwrap_or(0),
                            input.max_chars.unwrap_or(4000),
                        )
                        .await?;
                    let mut value = serde_json::to_value(&read)?;
                    value["agent"] = Value::String(agent_name);
                    json(&value)
                }
                AuditAction::Search => {
                    let query = input
                        .query
                        .as_deref()
                        .map(str::trim)
                        .filter(|query| !query.is_empty())
                        .ok_or("search needs a query")?;
                    let limit = input.limit.unwrap_or(SEARCH_HITS).clamp(1, 100) as usize;
                    let agent = ride.agent(&agent_id).await?;
                    let (hits, total) = search(agent.history(), query, limit);
                    json(&serde_json::json!({
                        "agent": agent_name,
                        "query": query,
                        "total": total,
                        "hits": hits,
                    }))
                }
                AuditAction::Agents => {
                    let mut listed = Vec::new();
                    for record in &agents {
                        if record.id == self.0.agent_id
                            || !descends_from(&self.0.agent_id, &record.id, &parents)
                        {
                            continue;
                        }
                        let agent = ride.agent(&record.id).await?;
                        let status = agent.status();
                        let seen_at = agent.last_active().await?;
                        listed.push(serde_json::json!({
                            "id": record.id,
                            "name": record.name,
                            "parent": record.parent_id,
                            "status": status,
                            "seen_at": seen_at,
                        }));
                    }
                    json(&serde_json::json!({"agents": listed}))
                }
            }
        })
    }
}

/// How many hits a search answers with before it only counts the rest.
const SEARCH_HITS: u32 = 50;

/// The UUID a call names, or none when it names nothing.
fn record_id(named: Option<&str>) -> Result<Option<Uuid>, RideError> {
    match named.map(str::trim).filter(|named| !named.is_empty()) {
        Some(named) => Ok(Some(Uuid::parse_str(named).map_err(|err| {
            RideError::Usage {
                usage: format!("`{named}` is not a record UUID: {err}"),
            }
        })?)),
        None => Ok(None),
    }
}

/// Whether `caller` may audit `target`: the walk up the target's parents ends
/// at the caller, so it is the caller itself or one of its descendants — a
/// grandchild included, and never a parent or an unrelated agent.
fn descends_from(caller: &str, target: &str, parents: &HashMap<&str, Option<&str>>) -> bool {
    let mut id = target;
    // Every step climbs, and a chain longer than the tree it walks is not a
    // chain: it stops instead of following a parent loop.
    for _ in 0..=parents.len() {
        if id == caller {
            return true;
        }
        match parents.get(id).copied().flatten() {
            Some(parent) => id = parent,
            None => return false,
        }
    }
    false
}

/// One record as a listing shows it: where it is, who sent it, how it stands,
/// how much reading it asks for, and how it begins.
fn listed(record: &prompts::Model) -> Value {
    serde_json::json!({
        "record": record.id,
        "at": record.created_at,
        "sender": record.sender,
        "state": record.state,
        "total_chars": kept(record).chars().count(),
        "preview": clip(&said(record), PREVIEW_CHARS),
    })
}

/// The prompt of `record` as the document keeps it, which is what a search
/// reads and what a read hands out.
fn kept(record: &prompts::Model) -> String {
    serde_json::to_string(&record.prompt).unwrap_or_default()
}

/// What a record says, for a listing: its text, or the whole of its prompt
/// when it carries none.
fn said(record: &prompts::Model) -> String {
    let value = serde_json::to_value(&record.prompt).unwrap_or(Value::Null);
    let text = value["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if text.trim().is_empty() {
        kept(record)
    } else {
        text
    }
}

/// The first `max` characters of `text`, marked when there are more.
fn clip(text: &str, max: usize) -> String {
    let mut clipped: String = text.chars().take(max).collect();
    if text.chars().nth(max).is_some() {
        clipped.push('…');
    }
    clipped
}

/// The records of `history` whose kept prompt holds `query` anywhere in it,
/// ignoring case: newest first, at most `limit` of them, and how many held it
/// whether they were all listed or not.
fn search(history: &History, query: &str, limit: usize) -> (Vec<Value>, usize) {
    let mut hits = Vec::new();
    let mut total = 0;
    for record in history.entries().iter().rev() {
        let text = kept(record);
        let Some(at) = find_ignore_case(&text, query) else {
            continue;
        };
        total += 1;
        if hits.len() >= limit {
            continue;
        }
        hits.push(serde_json::json!({
            "record": record.id,
            "at": record.created_at,
            "sender": record.sender,
            "snippet": around(&text, at, query.chars().count()),
        }));
    }
    (hits, total)
}

/// Where `needle` first sits in `text`, ignoring case, as a character index.
fn find_ignore_case(text: &str, needle: &str) -> Option<usize> {
    let hay: Vec<char> = text.chars().collect();
    let needle: Vec<char> = needle.chars().collect();
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&at| {
        hay[at..at + needle.len()]
            .iter()
            .zip(&needle)
            .all(|(left, right)| left.to_lowercase().eq(right.to_lowercase()))
    })
}

/// What the hit at character `at` reads as, with the text around it.
fn around(text: &str, at: usize, len: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let start = at.saturating_sub(AROUND_CHARS);
    let end = (at + len + AROUND_CHARS).min(chars.len());
    let mut snippet: String = chars[start..end].iter().collect();
    if start > 0 {
        snippet.insert(0, '…');
    }
    if end < chars.len() {
        snippet.push('…');
    }
    snippet
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::{ContentBlock, Prompt as AiPrompt, Role};
    use crate::workspace::Prompt;
    use crate::workspace::conversation::History;
    use chrono::Utc;

    /// The parent of each agent in a tree: `a` on top, `b` under it, `c` under
    /// that, and `x` in a tree of its own.
    fn tree() -> HashMap<&'static str, Option<&'static str>> {
        HashMap::from([("a", None), ("b", Some("a")), ("c", Some("b")), ("x", None)])
    }

    #[test]
    fn an_agent_may_audit_itself_and_every_descendant() {
        let tree = tree();
        assert!(descends_from("a", "a", &tree), "itself");
        assert!(descends_from("a", "b", &tree), "a sub-agent");
        assert!(descends_from("a", "c", &tree), "a grandchild");
        assert!(
            descends_from("b", "c", &tree),
            "its own child, one level down"
        );
    }

    #[test]
    fn an_agent_may_not_audit_its_parent_or_a_stranger() {
        let tree = tree();
        assert!(!descends_from("b", "a", &tree), "its parent");
        assert!(!descends_from("c", "a", &tree), "a grandparent");
        assert!(!descends_from("a", "x", &tree), "an unrelated agent");
        assert!(!descends_from("b", "x", &tree), "an unrelated tree");
        assert!(
            !descends_from("a", "gone", &tree),
            "an agent that is not there"
        );
    }

    /// A history of one user turn per text, as a conversation keeps them.
    fn history_of(texts: &[&str]) -> History {
        let dir = std::env::temp_dir().join(format!("ride-audit-{}", Uuid::new_v4()));
        futures::executor::block_on(async move {
            let history = History::open(&dir, "a1").await.expect("a history");
            for text in texts {
                let record = prompts::Model {
                    id: Uuid::now_v7(),
                    parent_id: None,
                    created_at: Utc::now(),
                    sender: None,
                    prompt: Prompt::Provider(AiPrompt {
                        role: Role::User,
                        content: vec![ContentBlock::Text {
                            text: (*text).to_string(),
                        }],
                    }),
                    input_tokens: None,
                    output_tokens: None,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    state: Default::default(),
                    thinking_started_at: None,
                    thinking_ended_at: None,
                };
                history.insert(record).await.expect("a record");
            }
            history
        })
    }

    /// The tool pages with the history's own page: a page is the records just
    /// before the cursor, and the cursor is a record of it.
    #[test]
    fn a_page_is_the_records_just_before_its_cursor() {
        let history = history_of(&["one", "two", "three", "four"]);
        let all = history.entries();
        let last = futures::executor::block_on(history.page(None, 2)).expect("a page");
        assert_eq!(
            last.iter().map(|row| row.id).collect::<Vec<_>>(),
            vec![all[2].id, all[3].id],
            "the newest two, oldest first"
        );
        let older = futures::executor::block_on(history.page(Some(all[2].id), 2)).expect("a page");
        assert_eq!(
            older.iter().map(|row| row.id).collect::<Vec<_>>(),
            vec![all[0].id, all[1].id],
            "the two before the cursor"
        );
        let none = futures::executor::block_on(history.page(Some(all[0].id), 2)).expect("a page");
        assert!(none.is_empty(), "nothing is before the first record");
    }

    /// A record reads in slices, and the offset a slice ends at is the one
    /// the next read begins from.
    #[test]
    fn a_record_reads_in_slices_that_end_where_the_next_begins() {
        let text = "x".repeat(200);
        let history = history_of(&[&text]);
        let id = history.entries()[0].id;
        let first = futures::executor::block_on(history.read_record(id, 0, 100)).expect("a read");
        assert_eq!(first.content.chars().count(), 100);
        assert!(first.total_chars > 100);
        let next = first.next_offset.expect("there is more");
        assert_eq!(next, 100, "the offset continues from where it stopped");
        let rest =
            futures::executor::block_on(history.read_record(id, next, 8000)).expect("a read");
        assert_eq!(rest.next_offset, None, "the last slice ends the record");
        assert_eq!(
            first.content.chars().count() + rest.content.chars().count(),
            first.total_chars
        );
    }

    /// A search reads every record, ignores case, and quotes the hit: the
    /// words either side of it, and nothing much more.
    #[test]
    fn a_search_finds_every_record_and_quotes_around_the_hit() {
        let history = history_of(&["The Scroll jumped", "nothing here", "scroll again"]);
        let (hits, total) = search(&history, "SCROLL", 50);
        assert_eq!(total, 2, "both records holding the word are counted");
        assert_eq!(hits.len(), 2, "and both are listed");
        let snippet = hits[0]["snippet"].as_str().expect("a snippet");
        assert!(
            snippet.to_lowercase().contains("scroll"),
            "the hit: {snippet}"
        );
        let (hits, total) = search(&history, "scroll", 1);
        assert_eq!(hits.len(), 1, "a limit cuts the list");
        assert_eq!(total, 2, "but not the count");
    }

    #[test]
    fn a_snippet_keeps_only_the_text_around_the_hit() {
        let text = format!("{}needle{}", "a".repeat(500), "b".repeat(500));
        let at = find_ignore_case(&text, "NEEDLE").expect("a hit");
        let snippet = around(&text, at, "needle".chars().count());
        assert!(snippet.contains("needle"), "{snippet}");
        assert!(snippet.chars().count() <= AROUND_CHARS * 2 + 8, "{snippet}");
        assert!(
            snippet.starts_with('…') && snippet.ends_with('…'),
            "cut at both ends"
        );
    }
}
