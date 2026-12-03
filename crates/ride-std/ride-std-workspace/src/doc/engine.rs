//! Conversation history entries and crash-recovery helpers owned by the
//! workspace runtime.

use crate::ride::std_provider::types::{
    ContentBlock, Prompt, Role, ToolResult, ToolResultBlock, Usage,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Done,
    Writing,
    Cut,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: Uuid,
    pub at: DateTime<Utc>,
    pub body: Body,
    pub usage: Option<Usage>,
    pub state: State,
    pub thinking_started_at: Option<DateTime<Utc>>,
    pub thinking_ended_at: Option<DateTime<Utc>>,
}

impl Entry {
    pub fn new(body: Body) -> Self {
        Self {
            id: Uuid::now_v7(),
            at: Utc::now(),
            body,
            usage: None,
            state: State::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    pub fn read(&self) -> bool {
        match &self.body {
            Body::Provider(prompt) => !prompt.content.is_empty(),
            Body::Compaction(_) => self.state == State::Done,
            Body::Notice(_) => false,
        }
    }

    pub fn compacts(&self) -> bool {
        matches!(self.body, Body::Compaction(_)) && self.state == State::Done
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Body {
    Provider(Prompt),
    Compaction(Compaction),
    Notice(Notice),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Compaction {
    pub content: Vec<ContentBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_from: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "notice", rename_all = "snake_case")]
pub enum Notice {
    Interrupted,
    Failed { message: String },
}

const COMPACTION_WRAP_HEAD: &str = "以下是此前对话的上下文压缩交接记录（并非用户刚刚发出的新指令）。后续消息为紧接其后的原始对话或新输入；请在此基础上无缝延续当前工作，不要重复执行已完成事项。\n\n<compaction_summary>\n";
const COMPACTION_WRAP_TAIL: &str = "\n</compaction_summary>";

pub fn render(entry: &Entry) -> Option<Prompt> {
    if !entry.read() {
        return None;
    }
    match &entry.body {
        Body::Provider(prompt) => Some(prompt.clone()),
        Body::Compaction(Compaction { content, .. }) => {
            let mut wrapped = Vec::with_capacity(content.len() + 2);
            wrapped.push(ContentBlock::Text(COMPACTION_WRAP_HEAD.to_string()));
            wrapped.extend(content.iter().cloned());
            wrapped.push(ContentBlock::Text(COMPACTION_WRAP_TAIL.to_string()));
            Some(Prompt::new(Role::User, wrapped))
        }
        Body::Notice(_) => None,
    }
}

#[derive(Debug)]
pub enum AgentError {
    #[allow(dead_code, reason = "carried by every variant, some unused yet")]
    Busy,
    Closed,
    Provider(Box<dyn std::error::Error + Send + Sync>),
    EmptySummary,
    NothingOwed,
    Unconfigured(String),
    Unrecorded(String),
    Panicked,
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AgentError::Busy => write!(f, "a loop is in flight"),
            AgentError::Closed => write!(f, "the agent is closed"),
            AgentError::Provider(error) => write!(f, "{error}"),
            AgentError::EmptySummary => write!(f, "the compaction summary came back empty"),
            AgentError::NothingOwed => write!(f, "the history owes no tool result"),
            AgentError::Unconfigured(what) => write!(f, "{what}"),
            AgentError::Unrecorded(what) => {
                write!(f, "the store could not keep a change: {what}")
            }
            AgentError::Panicked => write!(f, "the loop panicked"),
        }
    }
}

impl std::error::Error for AgentError {}

pub fn any_read(history: &[Entry]) -> bool {
    history
        .iter()
        .any(|entry| !matches!(entry.body, Body::Compaction(_)) && entry.read())
}

pub fn last_prompt(history: &[Entry]) -> Option<&Prompt> {
    let last = history.iter().rev().find(|entry| entry.read())?;
    match &last.body {
        Body::Provider(prompt) => Some(prompt),
        _ => None,
    }
}

pub const UNANSWERED: &str = "tool call did not return: the loop ended before it finished";

pub fn interrupted(entry: &Entry) -> ToolResult {
    let mut result = match &entry.body {
        Body::Provider(Prompt { content, .. }) => content.iter().find_map(|block| match block {
            ContentBlock::ToolResult(result) => Some(result.clone()),
            _ => None,
        }),
        _ => None,
    }
    .unwrap_or_else(ToolResult::empty);
    result.content = vec![ToolResultBlock::Text(UNANSWERED.into())];
    result.is_error = true;
    result.ended_at = Some(Utc::now().to_rfc3339());
    result
}

pub fn owed(last: Option<&Prompt>, mut results: Vec<ToolResult>) -> Option<Prompt> {
    let last = last.filter(|last| last.role == Role::Assistant)?;
    let mut ordered = Vec::with_capacity(results.len());
    for call in last.tool_calls() {
        match results
            .iter()
            .position(|result| result.tool_use_id == call.id)
        {
            Some(at) => ordered.push(results.remove(at)),
            None => ordered.push(ToolResult {
                tool_use_id: call.id.clone(),
                name: call.name.clone(),
                content: vec![ToolResultBlock::Text(UNANSWERED.into())],
                is_error: true,
                ..ToolResult::empty()
            }),
        }
    }
    ordered.extend(results);
    (!ordered.is_empty()).then(|| Prompt::tool_results(ordered))
}

pub const RECOVERED_TOOL_NOTE: &str = "[daemon restarted while this tool was running; the tool was terminated mid-execution and its side effects may have partially or fully occurred — inspect current state before retrying]";

pub const RECOVERED_UNRUN_TOOL_NOTE: &str =
    "[daemon restarted before this tool ran; the tool did not execute]";

pub const RECOVERED_ANSWER_PROMPT: &str =
    "[daemon restarted while you were responding; please continue from where you left off]";

pub fn interrupted_preserving_output(entry: &Entry, note: &str) -> ToolResult {
    let mut result = match &entry.body {
        Body::Provider(Prompt { content, .. }) => content.iter().find_map(|block| match block {
            ContentBlock::ToolResult(result) => Some(result.clone()),
            _ => None,
        }),
        _ => None,
    }
    .unwrap_or_else(ToolResult::empty);
    result.content.push(ToolResultBlock::Text(note.into()));
    result.is_error = true;
    result.ended_at = Some(Utc::now().to_rfc3339());
    result
}

pub fn owed_after_tool_results(history: &[Entry], note: &str) -> Option<Prompt> {
    let mut answered: HashSet<String> = HashSet::new();
    let mut asked: Option<&Prompt> = None;
    for entry in history.iter().rev() {
        if entry.compacts() {
            break;
        }
        if !entry.read() {
            continue;
        }
        let Body::Provider(prompt) = &entry.body else {
            continue;
        };
        if prompt.role != Role::ToolResult {
            asked = Some(prompt);
            break;
        }
        answered.extend(prompt.content.iter().filter_map(|block| match block {
            ContentBlock::ToolResult(result) => Some(result.tool_use_id.clone()),
            _ => None,
        }));
    }
    let asked = asked.filter(|asked| asked.role == Role::Assistant)?;
    let missing: Vec<ToolResult> = asked
        .tool_calls()
        .filter(|call| !answered.contains(&call.id))
        .map(|call| ToolResult {
            tool_use_id: call.id.clone(),
            name: call.name.clone(),
            content: vec![ToolResultBlock::Text(note.into())],
            is_error: true,
            ended_at: Some(Utc::now().to_rfc3339()),
            ..ToolResult::empty()
        })
        .collect();
    (!missing.is_empty()).then(|| Prompt::tool_results(missing))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendering_a_compaction_wraps_it_without_touching_the_summary() {
        let summary = vec![ContentBlock::Text("交接正文".into())];
        let entry = Entry::new(Body::Compaction(Compaction {
            content: summary.clone(),
            kept_from: None,
        }));
        let prompt = render(&entry).expect("a done summary is read");
        assert_eq!(prompt.role, Role::User);
        assert!(matches!(
            prompt.content.first(),
            Some(ContentBlock::Text(text)) if text.contains("<compaction_summary>")
        ));
        assert!(matches!(
            prompt.content.last(),
            Some(ContentBlock::Text(text)) if text.contains("</compaction_summary>")
        ));
        assert_eq!(
            &prompt.content[1..prompt.content.len() - 1],
            summary.as_slice()
        );
        let Body::Compaction(held) = &entry.body else {
            panic!("still a compaction");
        };
        assert_eq!(held.content, summary, "the stored summary is untouched");
    }
}
