//! What a compaction keeps: the tail of recent turns that stays verbatim
//! after the summary, and the workspace facts a summary should never have to
//! guess. Pure functions over the entries, so the boundaries are easy to test.

use crate::workspace::engine::{Body, Entry, render};
use ride_std_core::engine::estimate_prompt_tokens;
use ride_std_core::types::{ContentBlock, Role};
use serde_json::Value;
use uuid::Uuid;

const DEFAULT_WINDOW: u32 = 128_000;
/// No tail keeps more than this, however large the window is: a summary that
/// keeps half the window has little to summarise and much to re-read.
const TAIL_BUDGET_CAP: u64 = 20_000;
const MACHINE_URLS_MAX: usize = 5;
const FILES_MAX: usize = 20;
const SUB_AGENTS_MAX: usize = 10;

/// How much of the tail a compaction keeps verbatim.
pub(crate) struct TailSplit {
    /// The record the kept tail starts at; `None` compacts everything.
    pub(crate) kept_from: Option<Uuid>,
    /// How many rendered non-system messages the summary replaces, which is
    /// what the overflow path keeps when the whole context does not fit.
    pub(crate) prefix_message_count: Option<usize>,
    /// How many raw entries the tail holds, for the closing instruction.
    pub(crate) kept_entry_count: usize,
}

/// One atomic run of entries: an assistant turn and the tool results it
/// answers, never split apart.
struct Group {
    start_entry_idx: usize,
    rendered_count: usize,
    role_of_first: Role,
    tokens: u64,
    /// Whether the group holds anything but an older summary: a prefix made
    /// only of summaries has nothing left worth summarising.
    substantive: bool,
}

pub(crate) fn split_tail(
    entries: &[Entry],
    context_window: Option<u32>,
    answer_due: bool,
) -> TailSplit {
    let window = u64::from(context_window.unwrap_or(DEFAULT_WINDOW));
    let tail_budget = (window / 5).min(TAIL_BUDGET_CAP);
    let groups = groups_of(entries);
    let whole = TailSplit {
        kept_from: None,
        prefix_message_count: None,
        kept_entry_count: 0,
    };
    if groups.len() <= 1 {
        return whole;
    }
    let Some(first) = first_kept(&groups, tail_budget, answer_due) else {
        return whole;
    };
    let kept = &groups[first];
    TailSplit {
        kept_from: Some(entries[kept.start_entry_idx].id),
        prefix_message_count: Some(
            groups[..first]
                .iter()
                .map(|group| group.rendered_count)
                .sum(),
        ),
        kept_entry_count: entries.len() - kept.start_entry_idx,
    }
}

/// The index of the first kept group, or `None` when the whole history should
/// be compacted.
fn first_kept(groups: &[Group], tail_budget: u64, answer_due: bool) -> Option<usize> {
    let mut first = groups.len();
    let mut tokens = 0u64;
    if answer_due {
        // A pending tool round stays whole even when it alone outgrows the
        // budget: the model is about to answer it.
        first -= 1;
        tokens += groups[first].tokens;
    }
    while first > 0 {
        let candidate = first - 1;
        let next_tokens = tokens + groups[candidate].tokens;
        if next_tokens > tail_budget {
            break;
        }
        if !groups[..candidate].iter().any(|group| group.substantive) {
            break;
        }
        first = candidate;
        tokens = next_tokens;
    }
    if first == groups.len() || !groups[..first].iter().any(|group| group.substantive) {
        return None;
    }
    // A tail that starts with the assistant answer reads better when the
    // user turn that prompted it leads it too, if it still fits.
    if groups[first].role_of_first == Role::Assistant
        && first > 0
        && groups[first - 1].role_of_first == Role::User
        && groups[first - 1].substantive
        && groups[..first - 1].iter().any(|group| group.substantive)
        && tokens + groups[first - 1].tokens <= tail_budget * 12 / 10
    {
        first -= 1;
    }
    Some(first)
}

fn groups_of(entries: &[Entry]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for (idx, entry) in entries.iter().enumerate() {
        let Some(prompt) = render(entry) else {
            continue;
        };
        let tokens = estimate_prompt_tokens(&prompt);
        let substantive = !matches!(entry.body, Body::Compaction(_));
        if prompt.role == Role::ToolResult
            && let Some(group) = groups.last_mut()
        {
            group.rendered_count += 1;
            group.tokens += tokens;
            group.substantive |= substantive;
            continue;
        }
        groups.push(Group {
            start_entry_idx: idx,
            rendered_count: 1,
            role_of_first: prompt.role,
            tokens,
            substantive,
        });
    }
    groups
}

/// The workspace facts a summary would otherwise have to infer: the machines
/// this conversation used, what it changed, what it read, and which agents it
/// spawned.
pub(crate) fn extract_facts_appendix(entries: &[Entry]) -> Option<String> {
    let mut machines = Vec::new();
    let mut written = Vec::new();
    let mut read = Vec::new();
    let mut agents = Vec::new();
    for entry in entries {
        match &entry.body {
            Body::Provider(prompt) => {
                if let Some(machine) = prompt.extra.get("machine").and_then(Value::as_str) {
                    push_recent(&mut machines, machine, MACHINE_URLS_MAX);
                }
                if let Some(source) = prompt.extra.get("source").and_then(Value::as_str)
                    && let Some(name) = source.strip_prefix("agent:")
                {
                    push_recent(&mut agents, name, SUB_AGENTS_MAX);
                }
                for block in &prompt.content {
                    if let ContentBlock::ToolCall(call) = block {
                        collect_call(call, &mut machines, &mut written, &mut read, &mut agents);
                    }
                }
            }
            Body::Compaction(_) | Body::Notice(_) => {}
        }
    }
    read.retain(|path| !written.iter().any(|written| written == path));
    if machines.is_empty() && written.is_empty() && read.is_empty() && agents.is_empty() {
        return None;
    }
    let mut lines = vec!["## 自动提取的工作区事实（系统确定性记录）".to_string()];
    if !machines.is_empty() {
        lines.push(format!(
            "- **最近使用的 machine URL**：{}",
            quoted(&machines)
        ));
    }
    if !written.is_empty() {
        lines.push(format!("- **已修改/写入的文件**：{}", quoted(&written)));
    }
    if !read.is_empty() {
        lines.push(format!("- **最近读取的文件**：{}", quoted(&read)));
    }
    if !agents.is_empty() {
        lines.push(format!("- **关联子 agent**：{}", quoted(&agents)));
    }
    Some(lines.join("\n"))
}

fn collect_call(
    call: &ride_std_core::types::ToolCall,
    machines: &mut Vec<String>,
    written: &mut Vec<String>,
    read: &mut Vec<String>,
    agents: &mut Vec<String>,
) {
    if let Some(machine) = call.input.get("machine").and_then(Value::as_str) {
        push_recent(machines, machine, MACHINE_URLS_MAX);
    }
    match call.name.as_str() {
        "write" | "edit" => {
            if let Some(path) = path_of(call) {
                push_recent(written, &path, FILES_MAX);
            }
        }
        "read" => {
            if let Some(path) = path_of(call) {
                push_recent(read, &path, FILES_MAX);
            }
        }
        "sub_agent" => {
            if let Some(name) = call.input.get("name").and_then(Value::as_str) {
                push_recent(agents, name, SUB_AGENTS_MAX);
            }
        }
        _ => {}
    }
}

fn path_of(call: &ride_std_core::types::ToolCall) -> Option<String> {
    call.input
        .get("path")
        .or_else(|| call.input.get("file_path"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Deduplicate keeping the newest occurrence, then keep the newest `max`.
fn push_recent(list: &mut Vec<String>, value: &str, max: usize) {
    if value.is_empty() {
        return;
    }
    list.retain(|held| held != value);
    list.push(value.to_string());
    if list.len() > max {
        list.remove(0);
    }
}

fn quoted(values: &[String]) -> String {
    values
        .iter()
        .map(|value| format!("`{value}`"))
        .collect::<Vec<_>>()
        .join("、")
}

/// The compaction request, with a closing note that says a tail stays after
/// the summary: older facts must be written down, not assumed.
pub(crate) fn compaction_instructions(base: &str, kept_entry_count: usize) -> String {
    if kept_entry_count == 0 {
        return base.to_string();
    }
    format!(
        "{base}\n\n补充说明：本次压缩后，最近 {kept_entry_count} 条原始消息会保留在你的交接文档之后；请确保更早历史中的所有目标、约束、关键事实、已完成改动、已排除路径与决策完整沉淀到本交接文档中，并与近期对话无缝衔接。"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_std_core::types::{Extra, Prompt, ToolCall, ToolResult};
    use serde_json::json;

    fn message(role: Role, text: &str) -> Entry {
        Entry::new(Body::Provider(Prompt::new(
            role,
            vec![ContentBlock::Text { text: text.into() }],
        )))
    }

    fn with_extra(extra: Extra) -> Entry {
        Entry::new(Body::Provider(Prompt::with_extra(
            Role::User,
            vec![ContentBlock::Text {
                text: "from someone".into(),
            }],
            extra,
        )))
    }

    fn call(name: &str, input: serde_json::Value) -> Entry {
        Entry::new(Body::Provider(Prompt::new(
            Role::Assistant,
            vec![ContentBlock::ToolCall(ToolCall {
                id: format!("call-{name}"),
                name: name.into(),
                input,
            })],
        )))
    }

    fn tool_result(text: &str) -> Entry {
        Entry::new(Body::Provider(Prompt::tool_results(vec![ToolResult {
            tool_use_id: "call-bash".into(),
            name: "bash".into(),
            content: vec![ContentBlock::Text { text: text.into() }],
            is_error: false,
            ..Default::default()
        }])))
    }

    #[test]
    fn a_long_conversation_keeps_its_recent_tail() {
        let mut entries = Vec::new();
        for _ in 0..30 {
            entries.push(message(Role::User, &"u".repeat(4_000)));
            entries.push(message(Role::Assistant, &"a".repeat(4_000)));
        }
        let split = split_tail(&entries, Some(128_000), false);
        let kept_from = split.kept_from.expect("a tail is kept");
        let start = entries
            .iter()
            .position(|entry| entry.id == kept_from)
            .expect("the anchor is one of the entries");
        assert!(start > 0, "some prefix is summarised");
        assert!(start < entries.len());
        assert_eq!(split.prefix_message_count, Some(start));
        assert_eq!(split.kept_entry_count, entries.len() - start);
        assert_eq!(
            render(&entries[start]).map(|prompt| prompt.role),
            Some(Role::User),
            "the tail starts at a user turn"
        );
    }

    #[test]
    fn a_due_answer_keeps_its_whole_tool_round() {
        let entries = vec![
            message(Role::User, &"u".repeat(4_000)),
            call("bash", json!({})),
            tool_result(&"x".repeat(8_000)),
        ];
        let split = split_tail(&entries, Some(1_000), true);
        assert_eq!(split.kept_from, Some(entries[1].id));
        assert_eq!(split.prefix_message_count, Some(1));
        assert_eq!(split.kept_entry_count, 2);
    }

    #[test]
    fn a_short_conversation_is_compacted_whole() {
        let entries = vec![
            message(Role::User, &"u".repeat(4_000)),
            message(Role::Assistant, &"a".repeat(4_000)),
        ];
        let split = split_tail(&entries, Some(1_000), false);
        assert_eq!(split.kept_from, None);
        assert_eq!(split.prefix_message_count, None);
        assert_eq!(split.kept_entry_count, 0);
    }

    #[test]
    fn facts_are_extracted_and_deduplicated() {
        let machine = [
            ("machine".to_string(), json!("m1@x:/a")),
            ("source".to_string(), json!("agent:worker")),
        ]
        .into_iter()
        .collect();
        let entries = vec![
            with_extra(machine),
            call("write", json!({ "path": "/tmp/a.rs" })),
            call("read", json!({ "path": "/tmp/a.rs" })),
            call("read", json!({ "file_path": "/tmp/b.rs" })),
            call("edit", json!({ "file_path": "/tmp/c.rs" })),
            call("sub_agent", json!({ "name": "helper", "task": "x" })),
            call("bash", json!({ "machine": "m2@y:/b" })),
        ];
        let facts = extract_facts_appendix(&entries).expect("facts exist");
        for expected in [
            "m1@x:/a",
            "m2@y:/b",
            "/tmp/a.rs",
            "/tmp/b.rs",
            "/tmp/c.rs",
            "helper",
            "worker",
        ] {
            assert!(facts.contains(expected), "{expected} missing from {facts}");
        }
        assert_eq!(
            facts.matches("/tmp/a.rs").count(),
            1,
            "a written file is not listed again as read"
        );
    }

    #[test]
    fn no_facts_means_no_appendix() {
        let entries = vec![message(Role::User, "hi")];
        assert_eq!(extract_facts_appendix(&entries), None);
    }

    #[test]
    fn a_kept_tail_is_named_in_the_instruction() {
        assert_eq!(compaction_instructions("base", 0), "base");
        let instruction = compaction_instructions("base", 5);
        assert!(instruction.starts_with("base"));
        assert!(instruction.contains("最近 5 条原始消息"));
    }
}
