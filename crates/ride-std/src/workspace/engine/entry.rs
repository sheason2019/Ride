//! Recovery helpers over an agent's [`Entry`] chain.

use crate::ai::{ContentBlock, Prompt, Role, ToolResult};
pub use crate::workspace::engine::{Body, Compaction, Entry, Notice, State, context};
use chrono::Utc;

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
