//! What an agent's history is made of.

use chrono::{DateTime, Utc};
use ride_ai::{ContentBlock, Prompt, Role, ToolResult, Usage};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One entry of an agent's history: what it holds, and the host's own about
/// it, which the agent carries without reading.
#[derive(Debug, Clone, PartialEq)]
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
    pub(crate) fn new(body: Body, meta: Option<M>) -> Self {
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
    fn read(&self) -> bool {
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

/// Whether `history` has any non-compaction entry the model reads.
///
/// 为什么：刚总结完的历史只剩一条 Compaction 记录——它本身就是总结。
/// 若把它算作可读，下一次 compact 又会去总结这条总结，永远总结不完；
/// 只有存在真正的对话内容（用户消息或模型回复）时才值得再总结。
pub(crate) fn any_read<M>(history: &[Entry<M>]) -> bool {
    history
        .iter()
        .any(|entry| !matches!(entry.body, Body::Compaction(_)) && entry.read())
}

/// The last prompt of `history` the model reads; none past a summary.
pub(crate) fn last_prompt<M>(history: &[Entry<M>]) -> Option<&Prompt> {
    let last = history.iter().rev().find(|entry| entry.read())?;
    match &last.body {
        Body::Provider(prompt) => Some(prompt),
        _ => None,
    }
}

/// The result a tool call gets when its run ends before the call returns.
const UNANSWERED: &str = "tool call did not return: the loop ended before it finished";

/// The result of the call `entry` stands for, as a run that ended before the
/// call returned leaves it: the place keeps what it was, and says why nothing
/// more came.
pub(crate) fn interrupted<M>(entry: &Entry<M>) -> ToolResult {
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
pub(crate) fn owed(last: Option<&Prompt>, mut results: Vec<ToolResult>) -> Option<Prompt> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use ride_ai::ToolCall;
    use serde_json::json;

    fn call(id: &str) -> ContentBlock {
        ContentBlock::ToolCall(ToolCall {
            id: id.into(),
            name: "bash".into(),
            input: json!({}),
        })
    }

    fn result(id: &str) -> ToolResult {
        ToolResult {
            tool_use_id: id.into(),
            name: "bash".into(),
            content: vec![],
            is_error: false,
            ..Default::default()
        }
    }

    fn entry(body: Body) -> Entry<()> {
        Entry::new(body, None)
    }

    #[test]
    fn unanswered_calls_are_owed_after_the_given_results() {
        let answer = Prompt::new(Role::Assistant, vec![call("c1"), call("c2")]);
        let owed = owed(Some(&answer), vec![result("c1")])
            .expect("the calls are owed results")
            .content;
        assert_eq!(owed.len(), 2);
        assert_eq!(owed[0], ContentBlock::ToolResult(result("c1")));
        assert!(matches!(
            &owed[1],
            ContentBlock::ToolResult(ToolResult { tool_use_id, is_error: true, .. }) if tool_use_id == "c2"
        ));
    }

    #[test]
    fn nothing_is_owed_after_tool_results_or_a_plain_answer() {
        let results = Prompt::tool_results(vec![result("c1")]);
        assert!(owed(Some(&results), Vec::new()).is_none());
        let plain = Prompt::new(
            Role::Assistant,
            vec![ContentBlock::Text { text: "hi".into() }],
        );
        assert!(owed(Some(&plain), Vec::new()).is_none());
    }

    #[test]
    fn the_last_prompt_looks_past_notices_but_not_past_a_summary() {
        let answer = Prompt::new(Role::Assistant, vec![call("c1")]);
        let history = [
            entry(Body::Provider(answer.clone())),
            entry(Body::Notice(Notice::Interrupted)),
        ];
        assert_eq!(last_prompt(&history), Some(&answer));
        let summary = entry(Body::Compaction(Compaction { content: vec![] }));
        assert_eq!(last_prompt(&[summary]), None);
    }

    #[test]
    fn the_last_prompt_looks_past_an_empty_answer_and_a_summary_cut_short() {
        let answer = Prompt::new(Role::Assistant, vec![call("c1")]);
        let mut cut = entry(Body::Compaction(Compaction { content: vec![] }));
        cut.state = State::Cut;
        let history = [
            entry(Body::Provider(answer.clone())),
            cut,
            entry(Body::Provider(Prompt::new(Role::Assistant, vec![]))),
        ];
        assert_eq!(last_prompt(&history), Some(&answer));
    }
}
