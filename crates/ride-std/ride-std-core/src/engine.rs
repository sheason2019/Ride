//! The conversation's entries, and the recovery helpers over a chain of
//! them — the shared shape every module of the split reads an agent's
//! history through.
//!
//! An entry is one row of an agent's history: what was said (`body`), who
//! sent it (`meta`), how far it got (`state`), and the accounting the
//! provider reported for it. The wire JSON is the serde of these types;
//! the module that owns the store keeps the rows, and every other module
//! names and reads them through here.

pub use crate::types::Extra;
use crate::types::{ContentBlock, Prompt, Role, ToolResult, Usage};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use uuid::Uuid;

/// How far an entry got: whole, still being written, or cut before it was.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Done,
    /// Still being written: its content is the document's `draft` until the
    /// record is settled whole.
    Writing,
    /// Stopped before it was written whole. A summary cut short replaces
    /// nothing.
    Cut,
}

/// One row of an agent's history.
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

    /// A compaction written whole: the row that replaces the history before
    /// it, and the one a summary never reads past.
    pub fn compacts(&self) -> bool {
        matches!(self.body, Body::Compaction(_)) && self.state == State::Done
    }
}

/// What an entry holds: a prompt the provider is sent, a compaction cut the
/// history, or a notice the agent never reads.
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
    /// The record the tail kept after the summary starts at; `None` means the
    /// summary replaces every record before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_from: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "notice", rename_all = "snake_case")]
pub enum Notice {
    Interrupted,
    Failed { message: String },
}

/// What wraps a summary on its way to the model: the words that say the
/// summary is the context before this conversation, not a fresh instruction.
const COMPACTION_WRAP_HEAD: &str = "以下是此前对话的上下文压缩交接记录（并非用户刚刚发出的新指令）。后续消息为紧接其后的原始对话或新输入；请在此基础上无缝延续当前工作，不要重复执行已完成事项。\n\n<compaction_summary>\n";
const COMPACTION_WRAP_TAIL: &str = "\n</compaction_summary>";

/// The prompt the provider is sent for `entry`, when the model reads it.
pub fn render(entry: &Entry) -> Option<Prompt> {
    if !entry.read() {
        return None;
    }
    match &entry.body {
        Body::Provider(prompt) => Some(prompt.clone()),
        Body::Compaction(Compaction { content, .. }) => {
            let mut wrapped = Vec::with_capacity(content.len() + 2);
            wrapped.push(ContentBlock::Text {
                text: COMPACTION_WRAP_HEAD.to_string(),
            });
            wrapped.extend(content.iter().cloned());
            wrapped.push(ContentBlock::Text {
                text: COMPACTION_WRAP_TAIL.to_string(),
            });
            Some(Prompt::new(Role::User, wrapped))
        }
        Body::Notice(_) => None,
    }
}

/// Where an agent stands between turns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Idle,
    Answering,
    Compacting,
    Interrupted,
    Failed(String),
}

impl Status {
    pub fn is_busy(&self) -> bool {
        matches!(self, Status::Answering | Status::Compacting)
    }

    pub fn stopped(&self) -> bool {
        matches!(self, Status::Interrupted | Status::Failed(_))
    }
}

/// A turn asked of an agent, as it queues.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Ask {
    Prompt(Vec<ContentBlock>, Extra),
    Compaction,
    /// Resumes an interrupted turn after a daemon restart, over the history a
    /// boot repaired: the run the document was cut off in goes on where it
    /// stopped.
    Resume,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Queued {
    pub id: Uuid,
    pub ask: Ask,
    pub from_inbox: bool,
    /// A notice about work done elsewhere: it queues like any turn but never
    /// wakes an agent the user stopped.
    #[serde(default)]
    pub notification: bool,
}

/// What a run tells the world as it goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Event {
    TookIn(Uuid),
    Delta(crate::types::PromptDelta),
    Recorded,
    Thinking {
        id: Uuid,
        started_at: Option<DateTime<Utc>>,
        ended_at: Option<DateTime<Utc>>,
    },
    Status(Status),
    Context(Option<Usage>),
    /// The agent module tore down with the process: the live run ended, and
    /// the document keeps saying whatever it said as it stood.
    Detached,
}

/// How a conversation's agent boots over the history on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootMode {
    /// A reader or hot-swap rebuild: leave any writing record untouched.
    ReadOnly,
    /// Cut off without resuming, and why: a document that was not busy says
    /// nothing, and one the breaker stopped says what stopped it, so a
    /// person reads the reason where the turn ended.
    Settle { reason: Option<String> },
    /// Repair interrupted records and report what action should resume.
    Recover { was_compacting: bool },
}

/// What `recover_on_boot` tells the workspace to schedule after repair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryAction {
    None,
    ResumeAnswering,
    ResumeCompacting,
}

/// A change to the history, as it happens: appended after a row, or a row
/// rewritten in place.
pub enum Change<'a> {
    Appended {
        entry: &'a Entry,
        after: Option<Uuid>,
    },
    Rewritten(&'a Entry),
}

impl Clone for Change<'_> {
    fn clone(&self) -> Self {
        *self
    }
}

impl Copy for Change<'_> {}

impl From<Change<'_>> for ChangeRecord {
    fn from(change: Change<'_>) -> Self {
        match change {
            Change::Appended { entry, after } => Self::Appended {
                entry: entry.clone(),
                after,
            },
            Change::Rewritten(entry) => Self::Rewritten {
                entry: entry.clone(),
            },
        }
    }
}

/// A change to the history, owned: what a store is asked to keep.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChangeRecord {
    Appended { entry: Entry, after: Option<Uuid> },
    Rewritten { entry: Entry },
}

impl ChangeRecord {
    pub fn as_change(&self) -> Change<'_> {
        match self {
            Self::Appended { entry, after } => Change::Appended {
                entry,
                after: *after,
            },
            Self::Rewritten { entry } => Change::Rewritten(entry),
        }
    }
}

/// How an agent's run can fail.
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

// ---- Recovery helpers over a chain of entries ----

/// Whether `history` has any non-compaction entry the model reads.
///
/// Why: history that was just summarised is one Compaction row — the
/// summary itself. Counting it as readable would have the next compaction
/// summarise that summary, forever; only real conversation content is worth
/// summarising again.
pub fn any_read(history: &[Entry]) -> bool {
    history
        .iter()
        .any(|entry| !matches!(entry.body, Body::Compaction(_)) && entry.read())
}

/// The last prompt of `history` the model reads; none past a summary.
pub fn last_prompt(history: &[Entry]) -> Option<&Prompt> {
    let last = history.iter().rev().find(|entry| entry.read())?;
    match &last.body {
        Body::Provider(prompt) => Some(prompt),
        _ => None,
    }
}

/// The result a tool call gets when its run ends before the call returns: a
/// stop a person asked for, or one the loop came to on its own.
pub const UNANSWERED: &str = "tool call did not return: the loop ended before it finished";

/// The result of the call `entry` stands for, as a run that ended before the
/// call returned leaves it: the place keeps what it was, and says why nothing
/// more came.
pub fn interrupted(entry: &Entry) -> ToolResult {
    let mut result = match &entry.body {
        Body::Provider(Prompt { content, .. }) => content.iter().find_map(|block| match block {
            ContentBlock::ToolResult(result) => Some(result.clone()),
            _ => None,
        }),
        _ => None,
    }
    .unwrap_or_default();
    result.content = vec![ContentBlock::Text {
        text: UNANSWERED.into(),
    }];
    result.is_error = true;
    result.ended_at = Some(Utc::now());
    result
}

/// The tool results `last` is owed, when it is an answer that makes tool
/// calls: `results` in the order of their calls, then each call they leave
/// out, answered as interrupted. `None` when nothing is owed; a request that
/// owes results is refused.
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
                content: vec![ContentBlock::Text {
                    text: UNANSWERED.into(),
                }],
                is_error: true,
                ..Default::default()
            }),
        }
    }
    ordered.extend(results);
    (!ordered.is_empty()).then(|| Prompt::tool_results(ordered))
}

/// What a tool the daemon died under is answered with on the next boot: its
/// side effects may be half done, so the model inspects before retrying.
pub const RECOVERED_TOOL_NOTE: &str = "[daemon restarted while this tool was running; the tool was terminated mid-execution and its side effects may have partially or fully occurred — inspect current state before retrying]";

/// What a call of the same round that never started is answered with.
pub const RECOVERED_UNRUN_TOOL_NOTE: &str =
    "[daemon restarted before this tool ran; the tool did not execute]";

/// What an answer cut off mid-stream is asked to go on from.
pub const RECOVERED_ANSWER_PROMPT: &str =
    "[daemon restarted while you were responding; please continue from where you left off]";

/// The result of the call `entry` stands for, as a daemon that died under the
/// call leaves it: what it printed already stands, and `note` says why
/// nothing more came.
pub fn interrupted_preserving_output(entry: &Entry, note: &str) -> ToolResult {
    let mut result = match &entry.body {
        Body::Provider(Prompt { content, .. }) => content.iter().find_map(|block| match block {
            ContentBlock::ToolResult(result) => Some(result.clone()),
            _ => None,
        }),
        _ => None,
    }
    .unwrap_or_default();
    result
        .content
        .push(ContentBlock::Text { text: note.into() });
    result.is_error = true;
    result.ended_at = Some(Utc::now());
    result
}

/// The tool results the round ending at the end of `history` is still owed,
/// when the round is an answer that made calls: those of its calls nothing
/// answered yet, each answered with `note`. `None` when nothing is owed.
///
/// Why not `owed(last_prompt(..), ..)`: a round answers its calls one record
/// at a time, so the history can end with part of them done. A `last_prompt`
/// that lands on such a result sees no assistant turn and answers nothing,
/// and the calls it leaves out would stay unanswered for good.
pub fn owed_after_tool_results(history: &[Entry], note: &str) -> Option<Prompt> {
    let mut answered: HashSet<String> = HashSet::new();
    let mut asked: Option<&Prompt> = None;
    // Back from the newest entry the model reads, past the notices and the
    // half-written rows it never reads, to the answer the rear results answer
    // — and no further than the summary that ends the chain.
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
    let missing: Vec<ToolResult> = (asked.tool_calls())
        .filter(|call| !answered.contains(&call.id))
        .map(|call| ToolResult {
            tool_use_id: call.id.clone(),
            name: call.name.clone(),
            content: vec![ContentBlock::Text { text: note.into() }],
            is_error: true,
            ended_at: Some(Utc::now()),
            ..Default::default()
        })
        .collect();
    (!missing.is_empty()).then(|| Prompt::tool_results(missing))
}

// ---- The engine contracts ----
//
// The shapes a stateless run shares with the workspace: the tool a loop calls
// and the image callbacks a session resolves before a turn reaches the loop.

use crate::types::{ImageSource, ToolSpec};
use futures::future::BoxFuture;
use std::sync::Arc;

/// One tool as the loop calls it: its spec, and the call that answers.
pub trait EngineTool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    fn call(
        &self,
        id: &str,
        input: serde_json::Value,
    ) -> BoxFuture<'_, Result<Vec<ContentBlock>, Box<dyn std::error::Error + Send + Sync>>>;
}

pub type ResolveImage =
    Arc<dyn Fn(String) -> BoxFuture<'static, Option<ImageSource>> + Send + Sync>;
pub type PlaceImage = Arc<dyn Fn(String) -> BoxFuture<'static, Option<String>> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionConfig {
    pub instructions: String,
    pub context_window: Option<u32>,
    /// The effort a compaction asks for, chosen from what the model supports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<crate::types::Effort>,
}

// ---- Token estimates ----
//
// One heuristic every module shares: the workspace decides what tail to keep
// and the agent decides whether a compaction fits, and both must weigh a
// history the same way.

/// What one image costs, whatever it holds: a reference names a file far
/// heavier than the name of it.
pub const IMAGE_ESTIMATE_TOKENS: u64 = 1_024;

/// ASCII is about four bytes a token; non-ASCII text (Chinese, emoji) about
/// two, because a UTF-8 character is several bytes and often one token.
pub fn estimate_text_tokens(text: &str) -> u64 {
    let ascii = text.bytes().filter(u8::is_ascii).count() as u64;
    let non_ascii = text.len() as u64 - ascii;
    ascii.div_ceil(4) + non_ascii.div_ceil(2)
}

pub fn estimate_block_tokens(block: &ContentBlock) -> u64 {
    match block {
        ContentBlock::Text { text } => estimate_text_tokens(text),
        ContentBlock::Thinking(thinking) => {
            estimate_text_tokens(&thinking.text)
                + thinking
                    .signature
                    .as_deref()
                    .map_or(0, estimate_text_tokens)
        }
        ContentBlock::ToolCall(call) => {
            estimate_text_tokens(&call.id)
                + estimate_text_tokens(&call.name)
                + estimate_text_tokens(&call.input.to_string())
        }
        ContentBlock::ToolResult(result) => {
            estimate_text_tokens(&result.tool_use_id)
                + estimate_text_tokens(&result.name)
                + estimate_blocks_tokens(&result.content)
        }
        ContentBlock::Image { .. } => IMAGE_ESTIMATE_TOKENS,
    }
}

pub fn estimate_blocks_tokens(blocks: &[ContentBlock]) -> u64 {
    blocks.iter().map(estimate_block_tokens).sum()
}

pub fn estimate_prompt_tokens(prompt: &Prompt) -> u64 {
    let extra_tokens = if prompt.extra.is_empty() {
        0
    } else {
        serde_json::to_string(&prompt.extra)
            .map(|text| estimate_text_tokens(&text))
            .unwrap_or(0)
    };
    estimate_blocks_tokens(&prompt.content) + extra_tokens + 4
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Thinking;

    #[test]
    fn text_tokens_weigh_ascii_and_chinese() {
        assert_eq!(estimate_text_tokens("abcd"), 1);
        assert_eq!(estimate_text_tokens("中文"), 3);
        assert_eq!(estimate_text_tokens(""), 0);
        let mixed = estimate_text_tokens("hello 世界");
        assert!(mixed > 0 && mixed < 10, "{mixed} tokens");
    }

    #[test]
    fn rendering_a_compaction_wraps_it_without_touching_the_summary() {
        let summary = vec![ContentBlock::Text {
            text: "交接正文".into(),
        }];
        let entry = Entry::new(Body::Compaction(Compaction {
            content: summary.clone(),
            kept_from: None,
        }));
        let prompt = render(&entry).expect("a done summary is read");
        assert_eq!(prompt.role, Role::User);
        assert!(matches!(
            prompt.content.first(),
            Some(ContentBlock::Text { text }) if text.contains("<compaction_summary>")
        ));
        assert!(matches!(
            prompt.content.last(),
            Some(ContentBlock::Text { text }) if text.contains("</compaction_summary>")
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

    #[test]
    fn thinking_tokens_include_the_signature() {
        let bare = ContentBlock::Thinking(Thinking {
            text: "想".into(),
            signature: None,
        });
        let signed = ContentBlock::Thinking(Thinking {
            text: "想".into(),
            signature: Some("c2ln".into()),
        });
        assert!(estimate_block_tokens(&signed) > estimate_block_tokens(&bare));
    }
}
