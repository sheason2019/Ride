//! What an agent's history is made of.

use crate::types::{ContentBlock, Prompt, Role, Usage};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One entry of an agent's history: what it holds, and the host's own about
/// it, which the agent carries without reading.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry<M> {
    pub id: Uuid,
    pub at: DateTime<Utc>,
    pub body: Body,
    /// Who sent a prompt, say. Only a prompt taken in carries it.
    pub meta: Option<M>,
    /// What the provider counted of the request that wrote it: only an answer
    /// or a summary carries it, and only one the provider reported any count
    /// for. A summary's counts are of the history it replaced.
    pub usage: Option<Usage>,
    pub state: State,
    /// When this answer's thinking began, and when it gave way to what
    /// follows; none for an entry that did not think.
    pub thinking_started_at: Option<DateTime<Utc>>,
    pub thinking_ended_at: Option<DateTime<Utc>>,
}

impl<M> Entry<M> {
    pub fn new(body: Body, meta: Option<M>) -> Self {
        Self {
            id: Uuid::now_v7(),
            at: Utc::now(),
            body,
            meta,
            usage: None,
            state: State::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    /// Whether the model reads it: no notice, no answer with nothing in it,
    /// and no summary cut short.
    pub fn read(&self) -> bool {
        match &self.body {
            Body::Provider(prompt) => !prompt.content.is_empty(),
            Body::Compaction(_) => self.state == State::Done,
            Body::Control(control) => !control.content.is_empty(),
            Body::Notice(_) => false,
        }
    }

    /// Whether it replaces everything before it: a summary written whole.
    pub fn compacts(&self) -> bool {
        matches!(self.body, Body::Compaction(_)) && self.state == State::Done
    }
}

/// How far an answer or a summary got; any other entry is done. It is
/// recorded as it starts being written, written into as it goes, and
/// settled whole once it ends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Done,
    /// Still being written: only the head is, and only while a run is in
    /// flight, or until a history the run was cut off in is gone on from.
    Writing,
    /// Stopped before it was written whole. A summary cut short replaces
    /// nothing, and is not read.
    Cut,
}

/// The context of the history `entries`, as the last answer's request was
/// counted: none past a compaction, or with no answer counted.
pub fn context<M>(entries: &[Entry<M>]) -> Option<Usage> {
    entries
        .iter()
        .rev()
        .take_while(|entry| !entry.compacts())
        .filter(|entry| matches!(entry.body, Body::Provider(_)))
        .find_map(|entry| entry.usage)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Body {
    /// A prompt as the provider is sent it.
    Provider(Prompt),
    Compaction(Compaction),
    /// A message the host sends without anyone's words: clients show its
    /// action, the model reads its content as a user prompt.
    Control(Control),
    Notice(Notice),
}

/// A directed message an agent carries, apart from any user's prompts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Control {
    pub action: ControlAction,
    /// The prompt the model reads in place of a user's words.
    pub content: Vec<ContentBlock>,
}

/// What a control asks the agent to do. Clients render this, never content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlAction {
    StoryStart,
    StoryContinue,
    /// Move the Story on: start it when nothing played yet, continue when it
    /// has. The runtime reads the story's own state to choose.
    StoryAdvance,
    /// Legacy: a story script changed before scripts became immutable.
    ScriptUpdated,
}

impl ControlAction {
    /// Its wire name, as a client names it.
    pub fn name(self) -> &'static str {
        match self {
            Self::StoryStart => "story_start",
            Self::StoryContinue => "story_continue",
            Self::StoryAdvance => "story_advance",
            Self::ScriptUpdated => "script_updated",
        }
    }
}

/// A summary that replaced everything before it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Compaction {
    pub content: Vec<ContentBlock>,
}

impl Compaction {
    /// The summary an answer written to compact makes: its text, without
    /// its thinking. One written so far makes the summary so far.
    pub fn of(mut answer: Vec<ContentBlock>) -> Self {
        answer.retain(
            |block| matches!(block, ContentBlock::Text { text } if !text.trim().is_empty()),
        );
        Self { content: answer }
    }
}

/// How a run that stopped early ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "notice", rename_all = "snake_case")]
pub enum Notice {
    Interrupted,
    Failed { message: String },
}

/// What the model reads of `entry`, with nothing of the host's added: a
/// summary as a user's prompt, and nothing of what it does not read.
pub fn render<M>(entry: &Entry<M>) -> Option<Prompt> {
    if !entry.read() {
        return None;
    }
    match &entry.body {
        Body::Provider(prompt) => Some(prompt.clone()),
        Body::Compaction(Compaction { content }) => Some(Prompt::new(Role::User, content.clone())),
        Body::Control(Control { content, .. }) => Some(Prompt::new(Role::User, content.clone())),
        Body::Notice(_) => None,
    }
}
