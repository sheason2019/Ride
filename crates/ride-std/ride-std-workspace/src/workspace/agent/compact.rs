//! History compaction, run in process by the workspace that owns the history.
//! It asks for one pass when the whole context fits (so the request reuses the
//! prompt cache), and otherwise folds the history in pieces small enough for
//! the window. It owns no sender rendering and no images — the driver resolved
//! those before handing it the prompts.

use super::types::{AgentCompactOutcome, AgentCompactRequest};
use crate::ride::kernel::types::BusError;
use futures::{FutureExt, StreamExt};
use ride_std_conversation::engine::{
    estimate_block_tokens, estimate_prompt_tokens, estimate_text_tokens,
};
use ride_std_conversation::wit::ride::std_protocol::types::{
    ContentBlock, FinishReason, Prompt, PromptDelta, Role, ToolResultBlock, ToolSpec, Usage,
};
use ride_std_core::frame::CancelReason;
use tokio::sync::watch;

/// Fold one history into a summary and answer how it went. The run id is the
/// cancel key: a person stopping the compaction names the run it belongs to.
pub(crate) async fn compact(request: AgentCompactRequest, run_id: &str) -> AgentCompactOutcome {
    let mut cancel = super::cancel::begin(run_id);
    let outcome = compact_inner(request, &mut cancel).await;
    super::cancel::forget(run_id);
    outcome
}

async fn compact_inner(
    mut request: AgentCompactRequest,
    cancel: &mut watch::Receiver<CancelReason>,
) -> AgentCompactOutcome {
    let (system, mut history) = split_prompts(std::mem::take(&mut request.prompts));
    if history.is_empty() {
        return failed("there was no history to compact");
    }
    let budget = Budget {
        window: u64::from(request.context_window.unwrap_or(DEFAULT_WINDOW)),
        output_room: u64::from(request.model.max_output_tokens),
        system_tokens: total_tokens(&system),
        instr_tokens: estimate_text_tokens(&request.instructions) + 8,
    };
    if fits_fast_path(&budget, &request.tools, &history) {
        let outcome = fast_path(&request, system.clone(), history.clone(), cancel).await;
        // The configured window can be larger than the model really has: a
        // one-pass fold that reports an overflow falls back to the folded path
        // instead of failing the whole turn.
        if let AgentCompactOutcome::Failed { ref error } = outcome
            && super::runner::is_context_overflow(&error.message)
        {
            return overflow_path(&request, system, &mut history, &budget, cancel).await;
        }
        return outcome;
    }
    overflow_path(&request, system, &mut history, &budget, cancel).await
}

/// One pass over the context exactly as the turn sends it: only the closing
/// instruction is new, so the provider serves everything before it from cache.
async fn fast_path(
    request: &AgentCompactRequest,
    system: Vec<Prompt>,
    history: Vec<Prompt>,
    cancel: &mut watch::Receiver<CancelReason>,
) -> AgentCompactOutcome {
    let prompts = fast_messages(system, history, &request.instructions);
    match stream_once(request, prompts, request.tools.clone(), cancel).await {
        Ok((text, usage)) => compacted(text, usage),
        Err(outcome) => outcome,
    }
}

/// The context outgrew a single request: keep only the prefix the summary
/// replaces, strip what no summary needs, prune the largest tool outputs, and
/// fold the remainder in pieces.
async fn overflow_path(
    request: &AgentCompactRequest,
    system: Vec<Prompt>,
    history: &mut Vec<Prompt>,
    budget: &Budget,
    cancel: &mut watch::Receiver<CancelReason>,
) -> AgentCompactOutcome {
    if let Some(count) = request.prefix_message_count
        && count > 0
        && count < history.len()
    {
        history.truncate(count);
    }
    strip_heavy(history);
    let mut single_budget = budget.single().max(1024);
    const MAX_OVERFLOW_ATTEMPTS: usize = 3;
    for attempt in 0..MAX_OVERFLOW_ATTEMPTS {
        prune_tool_results(history, single_budget);
        let pieces = pack(group_prompts(history), single_budget);
        let outcome = fold_pieces(request, &system, pieces, cancel).await;
        let overflow = matches!(&outcome, AgentCompactOutcome::Failed { error }
            if super::runner::is_context_overflow(&error.message));
        if !overflow || attempt + 1 == MAX_OVERFLOW_ATTEMPTS || single_budget <= 1024 {
            return outcome;
        }
        single_budget = (single_budget / 2).max(1024);
    }
    failed("there was no history to compact")
}

async fn fold_pieces(
    request: &AgentCompactRequest,
    system: &[Prompt],
    pieces: Vec<Vec<Prompt>>,
    cancel: &mut watch::Receiver<CancelReason>,
) -> AgentCompactOutcome {
    let mut usage = Usage::default();
    let mut summary: Option<Vec<ContentBlock>> = None;
    for piece in pieces {
        if let Some(reason) = super::cancel::stopping(cancel) {
            return outcome_for(reason);
        }
        let mut prompts = system.to_vec();
        if let Some(summary) = summary.as_deref() {
            prompts.push(previous_summary(summary));
        }
        prompts.extend(piece);
        prompts.push(instructions_prompt(&request.instructions));
        match stream_once(request, prompts, Vec::new(), cancel).await {
            Ok((text, counted)) => {
                add_usage(&mut usage, counted);
                summary = Some(vec![ContentBlock::Text(text)]);
            }
            Err(outcome) => return outcome,
        }
    }
    match summary {
        Some(summary) => AgentCompactOutcome::Compacted { summary, usage },
        None => failed("there was no history to compact"),
    }
}

/// One request, one streamed summary. The empty answer is a failure, and a
/// summary cut at the output ceiling says so in its own text.
async fn stream_once(
    request: &AgentCompactRequest,
    prompts: Vec<Prompt>,
    tools: Vec<ToolSpec>,
    cancel: &mut watch::Receiver<CancelReason>,
) -> Result<(String, Usage), AgentCompactOutcome> {
    let provider = super::ai::AiProvider::new(request.provider.clone());
    let mut stream = provider.stream(&request.model, &request.session_id, &prompts, &tools, true);
    let mut text = String::new();
    let mut usage = Usage::default();
    let mut truncated = false;
    let peek = cancel.clone();
    loop {
        let changed = cancel.changed().fuse();
        futures::pin_mut!(changed);
        futures::select_biased! {
            _ = changed => {
                if let Some(reason) = super::cancel::stopping(&peek) {
                    return Err(outcome_for(reason));
                }
            }
            next = stream.next().fuse() => {
                let Some(delta) = next else { break };
                match delta {
                    Ok(PromptDelta::Text(more)) => text.push_str(&more),
                    Ok(PromptDelta::Usage(count)) => usage.merge(count),
                    Ok(PromptDelta::Finish(reason)) => {
                        truncated = finish_truncated(truncated, &reason);
                    }
                    Ok(_) => {}
                    Err(err) => return Err(failed(&err.to_string())),
                }
            }
        }
    }
    if text.trim().is_empty() {
        return Err(failed("the compaction produced no summary"));
    }
    if truncated {
        text.push_str(TRUNCATED_NOTE);
    }
    Ok((text, usage))
}

struct Budget {
    window: u64,
    output_room: u64,
    system_tokens: u64,
    instr_tokens: u64,
}

impl Budget {
    /// What one folded pass may spend on history, leaving the rest for the
    /// summary, the tools and the estimate being an estimate.
    fn single(&self) -> u64 {
        self.window
            .saturating_sub(self.output_room)
            .saturating_sub(self.system_tokens + self.instr_tokens)
            .saturating_mul(FALLBACK_BUDGET_NUM)
            / FALLBACK_BUDGET_DEN
    }
}

/// The window both the summariser and the tail splitter assume when the
/// configuration does not name one. One spelling, so they cannot disagree.
pub(crate) const DEFAULT_WINDOW: u32 = 128_000;
const FAST_PATH_NUM: u64 = 92;
const FAST_PATH_DEN: u64 = 100;
const FALLBACK_BUDGET_NUM: u64 = 3;
const FALLBACK_BUDGET_DEN: u64 = 4;
/// A tool output shorter than this is left alone: cutting it costs more
/// context than it saves.
const TOOL_RESULT_PRUNE_MIN_CHARS: usize = 600;
const TOOL_RESULT_PRUNE_KEEP_HEAD: usize = 200;
const TOOL_RESULT_PRUNE_KEEP_TAIL: usize = 200;
const IMAGE_PLACEHOLDER: &str = "[图片已省略以用于上下文压缩]";
const CUT_MARKER: &str = "\n[... cut for compaction ...]\n";
/// What `CUT_MARKER` costs, with room to spare.
const CUT_MARKER_TOKENS: u64 = 16;
const TRUNCATED_NOTE: &str =
    "\n\n[注意：本压缩摘要因达到输出上限而被截断，关键细节请按需核对原始历史]";

fn split_prompts(prompts: Vec<Prompt>) -> (Vec<Prompt>, Vec<Prompt>) {
    let mut system = Vec::new();
    let mut history = Vec::new();
    for prompt in prompts {
        if prompt.role == Role::System {
            system.push(prompt);
        } else {
            history.push(prompt);
        }
    }
    (system, history)
}

fn total_tokens(prompts: &[Prompt]) -> u64 {
    prompts.iter().map(estimate_prompt_tokens).sum()
}

/// Truncation is monotonic: the provider closes every stream with a `Stop`
/// frame even when a protocol frame already said the answer hit the ceiling,
/// and that closing frame must not erase what came before it.
fn finish_truncated(truncated: bool, reason: &FinishReason) -> bool {
    truncated || matches!(reason, FinishReason::Length)
}

/// Pieces each report their own usage; a folded compaction spends all of it,
/// so the counts add instead of overwriting each other.
fn add_usage(total: &mut Usage, more: Usage) {
    fn add(kept: &mut Option<u32>, more: Option<u32>) {
        if let Some(more) = more {
            *kept = Some(kept.map_or(more, |kept| kept.saturating_add(more)));
        }
    }
    add(&mut total.input_tokens, more.input_tokens);
    add(&mut total.output_tokens, more.output_tokens);
    add(&mut total.cache_read_tokens, more.cache_read_tokens);
    add(&mut total.cache_write_tokens, more.cache_write_tokens);
}

/// Whether the whole context, the tools and the answer's room all fit one
/// request with the cache intact.
fn fits_fast_path(budget: &Budget, tools: &[ToolSpec], history: &[Prompt]) -> bool {
    let total = budget.system_tokens
        + estimate_tools_tokens(tools)
        + total_tokens(history)
        + budget.instr_tokens
        + budget.output_room;
    total <= budget.window * FAST_PATH_NUM / FAST_PATH_DEN
}

/// The fast path sends the context exactly as the turn does and appends one
/// instruction: nothing before it changes, so the provider serves it cached.
fn fast_messages(mut system: Vec<Prompt>, history: Vec<Prompt>, instructions: &str) -> Vec<Prompt> {
    system.extend(history);
    system.push(instructions_prompt(instructions));
    system
}

fn instructions_prompt(instructions: &str) -> Prompt {
    Prompt::new(
        Role::User,
        vec![ContentBlock::Text(instructions.to_string())],
    )
}

fn previous_summary(summary: &[ContentBlock]) -> Prompt {
    let mut content = Vec::with_capacity(summary.len() + 2);
    content.push(ContentBlock::Text("<previous_compaction_summary>".into()));
    content.extend(summary.iter().cloned());
    content.push(ContentBlock::Text("</previous_compaction_summary>".into()));
    Prompt::new(Role::User, content)
}

fn estimate_tools_tokens(tools: &[ToolSpec]) -> u64 {
    tools
        .iter()
        .map(|tool| {
            estimate_text_tokens(&tool.name)
                + estimate_text_tokens(&tool.description)
                + estimate_text_tokens(&tool.input_schema_json)
        })
        .sum()
}

/// Drop what a summary never needs — thinking and its signature, image bytes —
/// and the messages left saying nothing.
fn strip_heavy(history: &mut Vec<Prompt>) {
    for prompt in history.iter_mut() {
        strip_blocks(&mut prompt.content);
    }
    history.retain(|prompt| prompt.role == Role::ToolResult || !prompt.content.is_empty());
}

fn strip_blocks(blocks: &mut Vec<ContentBlock>) {
    let mut kept = Vec::with_capacity(blocks.len());
    for block in blocks.drain(..) {
        match block {
            ContentBlock::Thinking(_) => {}
            ContentBlock::Image(_) => kept.push(ContentBlock::Text(IMAGE_PLACEHOLDER.into())),
            ContentBlock::ToolResult(mut result) => {
                strip_result_blocks(&mut result.content);
                kept.push(ContentBlock::ToolResult(result));
            }
            other => kept.push(other),
        }
    }
    *blocks = kept;
}

/// Fold the largest old tool outputs first: they cost the most and say the
/// least a summary needs, while the user's words and the answers stay whole.
/// Stop as soon as the history fits.
fn prune_tool_results(history: &mut [Prompt], budget: u64) {
    let mut total = total_tokens(history);
    if total <= budget {
        return;
    }
    let mut candidates = tool_result_candidates(history);
    candidates.sort_unstable_by_key(|candidate| std::cmp::Reverse(candidate.0));
    for (tokens, at, block) in candidates {
        if total <= budget {
            break;
        }
        let kept = shrink_tool_result(&mut history[at].content[block]);
        total = total.saturating_sub(tokens).saturating_add(kept);
    }
}

fn tool_result_candidates(history: &[Prompt]) -> Vec<(u64, usize, usize)> {
    let mut out = Vec::new();
    for (at, prompt) in history.iter().enumerate() {
        for (block, content) in prompt.content.iter().enumerate() {
            if matches!(content, ContentBlock::ToolResult(_)) {
                out.push((estimate_block_tokens(content), at, block));
            }
        }
    }
    out
}

fn shrink_tool_result(block: &mut ContentBlock) -> u64 {
    let ContentBlock::ToolResult(result) = block else {
        return 0;
    };
    let text = result_text_of(&result.content);
    let chars = text.chars().count();
    if chars <= TOOL_RESULT_PRUNE_MIN_CHARS {
        return estimate_block_tokens(block);
    }
    let head: String = text.chars().take(TOOL_RESULT_PRUNE_KEEP_HEAD).collect();
    let tail: String = text
        .chars()
        .skip(chars - TOOL_RESULT_PRUNE_KEEP_TAIL)
        .collect();
    let omitted = chars - TOOL_RESULT_PRUNE_KEEP_HEAD - TOOL_RESULT_PRUNE_KEEP_TAIL;
    result.content = vec![ToolResultBlock::Text(format!(
        "{head}\n[... tool output truncated for compaction ({omitted} chars omitted) ...]\n{tail}"
    ))];
    estimate_block_tokens(block)
}

struct Group {
    prompts: Vec<Prompt>,
    tokens: u64,
}

/// Group the history so a tool result never leaves the round that called it.
fn group_prompts(history: &[Prompt]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for prompt in history {
        let tokens = estimate_prompt_tokens(prompt);
        match groups.last_mut() {
            Some(group) if prompt.role == Role::ToolResult => {
                group.tokens += tokens;
                group.prompts.push(prompt.clone());
            }
            _ => groups.push(Group {
                prompts: vec![prompt.clone()],
                tokens,
            }),
        }
    }
    groups
}

fn pack(groups: Vec<Group>, budget: u64) -> Vec<Vec<Prompt>> {
    if groups.is_empty() {
        return Vec::new();
    }
    // Everything fits one pass: folding it in two would halve the cache hit
    // and waste the room the history already fits in.
    if groups.iter().map(|group| group.tokens).sum::<u64>() <= budget {
        let mut prompts = Vec::new();
        for group in groups {
            prompts.extend(group.prompts);
        }
        return vec![prompts];
    }
    // Only a folded pass leaves a quarter of the budget for the summary the
    // next piece carries.
    let piece_budget = (budget * 3 / 4).max(1024);
    let mut out: Vec<Vec<Prompt>> = Vec::new();
    let mut piece: Vec<Prompt> = Vec::new();
    let mut size = 0u64;
    for mut group in groups {
        if !piece.is_empty() && size + group.tokens > piece_budget {
            out.push(std::mem::take(&mut piece));
            size = 0;
        }
        if group.tokens > piece_budget {
            fit_group(&mut group, piece_budget);
        }
        size += group.tokens;
        piece.extend(group.prompts);
    }
    if !piece.is_empty() {
        out.push(piece);
    }
    out
}

/// One group too large for a piece: prune its tool outputs first, and only
/// then cut text.
fn fit_group(group: &mut Group, budget: u64) {
    prune_tool_results(&mut group.prompts, budget);
    group.tokens = total_tokens(&group.prompts);
    if group.tokens <= budget {
        return;
    }
    // Every prompt costs a few tokens before its content, and every cut adds
    // the marker: hold both back before sharing what is left between blocks.
    let overhead = (group.prompts.len() as u64).saturating_mul(8);
    let text_budget = budget.saturating_sub(overhead).max(1);
    cut_text_blocks(&mut group.prompts, text_budget);
    group.tokens = total_tokens(&group.prompts);
}

/// Cut every text block across the prompts, sharing one budget between them:
/// giving each block the whole budget would multiply the overflow by the
/// number of blocks.
fn cut_text_blocks(prompts: &mut [Prompt], budget: u64) {
    let leaves: usize = prompts
        .iter()
        .map(|prompt| text_blocks(&prompt.content))
        .sum();
    let each = (budget / leaves.max(1) as u64).max(1);
    for prompt in prompts {
        cut_blocks(&mut prompt.content, each);
    }
}

fn text_blocks(blocks: &[ContentBlock]) -> usize {
    blocks
        .iter()
        .map(|block| match block {
            ContentBlock::Text(_) => 1,
            ContentBlock::ToolResult(result) => result_text_blocks(&result.content),
            _ => 0,
        })
        .sum()
}

fn cut_blocks(blocks: &mut [ContentBlock], each: u64) {
    for block in blocks {
        match block {
            ContentBlock::Text(text) => cut_text(text, each),
            ContentBlock::ToolResult(result) => cut_result_blocks(&mut result.content, each),
            _ => {}
        }
    }
}

/// Cut `text` to at most `tokens`, whatever script it is written in: the
/// heaviest UTF-8 character weighs about two tokens (four bytes), so keeping
/// `tokens / 2` characters cannot exceed the budget, marker included.
fn cut_text(text: &mut String, tokens: u64) {
    if estimate_text_tokens(text) <= tokens {
        return;
    }
    let keep = (tokens.saturating_sub(CUT_MARKER_TOKENS) / 2).max(1) as usize;
    let chars = text.chars().count();
    let head: String = text.chars().take(keep / 2).collect();
    let tail: String = text.chars().skip(chars - (keep / 4)).collect();
    *text = format!("{head}{CUT_MARKER}{tail}");
}

fn compacted(text: String, usage: Usage) -> AgentCompactOutcome {
    AgentCompactOutcome::Compacted {
        summary: vec![ContentBlock::Text(text)],
        usage,
    }
}

fn failed(message: &str) -> AgentCompactOutcome {
    AgentCompactOutcome::Failed {
        error: BusError::internal(message),
    }
}

fn outcome_for(reason: CancelReason) -> AgentCompactOutcome {
    match reason {
        CancelReason::Cancelled => AgentCompactOutcome::Cancelled,
        CancelReason::Detached => AgentCompactOutcome::Detached,
    }
}

fn strip_result_blocks(blocks: &mut Vec<ToolResultBlock>) {
    let mut kept = Vec::with_capacity(blocks.len());
    for block in blocks.drain(..) {
        match block {
            ToolResultBlock::Image(_) => kept.push(ToolResultBlock::Text(IMAGE_PLACEHOLDER.into())),
            other => kept.push(other),
        }
    }
    *blocks = kept;
}

fn result_text_of(blocks: &[ToolResultBlock]) -> String {
    blocks
        .iter()
        .filter_map(|block| match block {
            ToolResultBlock::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn result_text_blocks(blocks: &[ToolResultBlock]) -> usize {
    blocks
        .iter()
        .filter(|block| matches!(block, ToolResultBlock::Text(_)))
        .count()
}

fn cut_result_blocks(blocks: &mut [ToolResultBlock], each: u64) {
    for block in blocks {
        if let ToolResultBlock::Text(text) = block {
            cut_text(text, each);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_std_conversation::wit::ride::std_protocol::types::{
        ImageSource, Thinking, ToolCall, ToolResult,
    };

    fn text(role: Role, body: &str) -> Prompt {
        Prompt::new(role, vec![ContentBlock::Text(body.into())])
    }

    fn huge_tool_result(chars: usize) -> Prompt {
        Prompt::new(
            Role::ToolResult,
            vec![ContentBlock::ToolResult(ToolResult {
                tool_use_id: "call-1".into(),
                name: "bash".into(),
                content: vec![ToolResultBlock::Text("x".repeat(chars))],
                is_error: false,
                ..Default::default()
            })],
        )
    }

    fn budget(window: u64) -> Budget {
        Budget {
            window,
            output_room: 1024,
            system_tokens: 32,
            instr_tokens: 16,
        }
    }

    #[test]
    fn a_context_that_fits_takes_the_fast_path() {
        let small = vec![text(Role::User, "hello")];
        assert!(fits_fast_path(&budget(128_000), &[], &small));
        let huge = vec![text(Role::User, &"x".repeat(500_000))];
        assert!(!fits_fast_path(&budget(128_000), &[], &huge));
    }

    #[test]
    fn the_fast_path_changes_nothing_but_appends_the_instruction() {
        let system = vec![text(Role::System, "system")];
        let history = vec![
            Prompt::new(
                Role::Assistant,
                vec![
                    ContentBlock::Thinking(Thinking {
                        text: "thought".into(),
                        signature: Some("sig".into()),
                    }),
                    ContentBlock::Text("answer".into()),
                ],
            ),
            text(Role::User, "next"),
        ];
        let before: Vec<Prompt> = system.iter().chain(history.iter()).cloned().collect();
        let prompts = fast_messages(system, history, "compact now");
        assert_eq!(&prompts[..before.len()], before.as_slice());
        assert_eq!(prompts.len(), before.len() + 1);
        assert_eq!(prompts.last().map(|prompt| prompt.role), Some(Role::User));
        assert!(matches!(
            prompts.last().and_then(|prompt| prompt.content.first()),
            Some(ContentBlock::Text(text)) if text == "compact now"
        ));
    }

    #[test]
    fn the_overflow_path_drops_thinking_and_images() {
        let mut history = vec![
            Prompt::new(
                Role::Assistant,
                vec![
                    ContentBlock::Thinking(Thinking {
                        text: "thought".into(),
                        signature: None,
                    }),
                    ContentBlock::Text("answer".into()),
                ],
            ),
            Prompt::new(
                Role::User,
                vec![ContentBlock::Image(ImageSource::Url(
                    "https://example.test/a.png".into(),
                ))],
            ),
        ];
        strip_heavy(&mut history);
        assert_eq!(history.len(), 2, "the image message keeps its placeholder");
        assert!(matches!(
            history[0].content.as_slice(),
            [ContentBlock::Text(text)] if text == "answer"
        ));
        assert!(matches!(
            history[1].content.as_slice(),
            [ContentBlock::Text(text)] if text == IMAGE_PLACEHOLDER
        ));
    }

    #[test]
    fn the_overflow_path_prunes_the_largest_tool_output_first() {
        let user = text(Role::User, "keep me whole");
        let mut history = vec![
            user.clone(),
            Prompt::new(
                Role::Assistant,
                vec![ContentBlock::ToolCall(ToolCall {
                    id: "call-1".into(),
                    name: "bash".into(),
                    input_json: "{}".into(),
                    display: None,
                })],
            ),
            huge_tool_result(8000),
        ];
        let before = total_tokens(&history);
        prune_tool_results(&mut history, before / 2);
        assert_eq!(history[0], user, "the user's words are not cut");
        let ContentBlock::ToolResult(result) = &history[2].content[0] else {
            panic!("still a tool result");
        };
        let ToolResultBlock::Text(text) = &result.content[0] else {
            panic!("its text is folded");
        };
        assert!(text.contains("tool output truncated for compaction"));
        assert!(total_tokens(&history) < before);
    }

    #[test]
    fn a_closing_stop_does_not_erase_an_earlier_length() {
        let truncated = finish_truncated(false, &FinishReason::Length);
        assert!(truncated);
        assert!(
            finish_truncated(truncated, &FinishReason::Stop),
            "the provider's closing frame must not clear a real truncation"
        );
        assert!(!finish_truncated(false, &FinishReason::Stop));
    }

    #[test]
    fn folded_piece_usage_adds_up() {
        let mut total = Usage {
            input_tokens: Some(10),
            output_tokens: Some(2),
            cache_read_tokens: None,
            cache_write_tokens: Some(5),
        };
        add_usage(
            &mut total,
            Usage {
                input_tokens: Some(20),
                output_tokens: None,
                cache_read_tokens: Some(7),
                cache_write_tokens: Some(1),
            },
        );
        assert_eq!(
            total,
            Usage {
                input_tokens: Some(30),
                output_tokens: Some(2),
                cache_read_tokens: Some(7),
                cache_write_tokens: Some(6),
            }
        );
    }

    #[test]
    fn a_history_that_fits_the_budget_stays_one_piece() {
        let history = vec![
            text(Role::User, &"u".repeat(16_000)),
            text(Role::Assistant, &"a".repeat(16_000)),
        ];
        let budget = total_tokens(&history);
        let pieces = pack(group_prompts(&history), budget);
        assert_eq!(pieces.len(), 1, "no split when the history already fits");
        assert_eq!(pieces[0].len(), 2);
    }

    #[test]
    fn fitting_a_group_shares_the_budget_between_blocks() {
        let long = "中".repeat(20_000);
        let history = vec![Prompt::new(
            Role::Assistant,
            vec![
                ContentBlock::Text(long.clone()),
                ContentBlock::Text(long.clone()),
                ContentBlock::Text(long),
            ],
        )];
        let mut groups = group_prompts(&history);
        let budget = 2_000;
        fit_group(&mut groups[0], budget);
        let tokens = total_tokens(&groups[0].prompts);
        assert!(tokens <= budget, "{tokens} tokens over a {budget} budget");
    }

    #[test]
    fn a_tool_result_never_leaves_the_call_that_asked_it() {
        let history = vec![
            Prompt::new(
                Role::Assistant,
                vec![ContentBlock::ToolCall(ToolCall {
                    id: "call-1".into(),
                    name: "bash".into(),
                    input_json: "{}".into(),
                    display: None,
                })],
            ),
            huge_tool_result(8000),
        ];
        let pieces = pack(group_prompts(&history), 500);
        assert_eq!(pieces.len(), 1, "the round stays one piece");
        assert_eq!(
            pieces[0]
                .iter()
                .map(|prompt| prompt.role)
                .collect::<Vec<_>>(),
            vec![Role::Assistant, Role::ToolResult]
        );
    }
}
