//! Pure compaction policy: token budgeting, turn grouping, tail selection,
//! heavy-block stripping, tool-output pruning, and piece packing.

use crate::ride::std_provider::types::{ContentBlock, Prompt, Role, ToolResultBlock, ToolSpec};
use serde_json::Value;

/// The window both the summariser and the tail splitter assume when the
/// configuration does not name one. One spelling, so they cannot disagree.
pub(crate) const DEFAULT_WINDOW: u32 = 128_000;
const FAST_PATH_NUM: u64 = 92;
const FAST_PATH_DEN: u64 = 100;
const FALLBACK_BUDGET_NUM: u64 = 3;
const FALLBACK_BUDGET_DEN: u64 = 4;
/// No tail keeps more than this, however large the window is: a summary that
/// keeps half the window has little to summarise and much to re-read.
const TAIL_BUDGET_CAP: u64 = 20_000;
/// What one image costs, whatever it holds: a reference names a file far
/// heavier than the name of it.
const IMAGE_ESTIMATE_TOKENS: u64 = 1_024;
/// A tool output shorter than this is left alone: cutting it costs more
/// context than it saves.
const TOOL_RESULT_PRUNE_MIN_CHARS: usize = 600;
const TOOL_RESULT_PRUNE_KEEP_HEAD: usize = 200;
const TOOL_RESULT_PRUNE_KEEP_TAIL: usize = 200;
const IMAGE_PLACEHOLDER: &str = "[图片已省略以用于上下文压缩]";
const CUT_MARKER: &str = "\n[... cut for compaction ...]\n";
/// What `CUT_MARKER` costs, with room to spare.
const CUT_MARKER_TOKENS: u64 = 16;

/// ASCII is about four bytes a token; non-ASCII text (Chinese, emoji) about
/// two, because a UTF-8 character is several bytes and often one token.
pub(crate) fn estimate_text_tokens(text: &str) -> u64 {
    let ascii = text.bytes().filter(u8::is_ascii).count() as u64;
    let non_ascii = text.len() as u64 - ascii;
    ascii.div_ceil(4) + non_ascii.div_ceil(2)
}

fn estimate_block_tokens(block: &ContentBlock) -> u64 {
    match block {
        ContentBlock::Text(text) | ContentBlock::Info(text) => estimate_text_tokens(text),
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
                + estimate_text_tokens(&call.input_json)
        }
        ContentBlock::ToolResult(result) => {
            estimate_text_tokens(&result.tool_use_id)
                + estimate_text_tokens(&result.name)
                + result
                    .content
                    .iter()
                    .map(|item| match item {
                        ToolResultBlock::Text(text) | ToolResultBlock::Info(text) => {
                            estimate_text_tokens(text)
                        }
                        ToolResultBlock::Image(_) => IMAGE_ESTIMATE_TOKENS,
                    })
                    .sum::<u64>()
        }
        ContentBlock::Image(_) => IMAGE_ESTIMATE_TOKENS,
    }
}

fn estimate_prompt_tokens(prompt: &Prompt) -> u64 {
    prompt
        .content
        .iter()
        .map(estimate_block_tokens)
        .sum::<u64>()
        + 4
}

pub(crate) fn total_tokens(prompts: &[Prompt]) -> u64 {
    prompts.iter().map(estimate_prompt_tokens).sum()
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

pub(crate) struct Budget {
    pub(crate) window: u64,
    pub(crate) output_room: u64,
    pub(crate) system_tokens: u64,
    pub(crate) instr_tokens: u64,
}

impl Budget {
    /// What one folded pass may spend on history, leaving the rest for the
    /// summary, the tools and the estimate being an estimate.
    pub(crate) fn single(&self) -> u64 {
        self.window
            .saturating_sub(self.output_room)
            .saturating_sub(self.system_tokens + self.instr_tokens)
            .saturating_mul(FALLBACK_BUDGET_NUM)
            / FALLBACK_BUDGET_DEN
    }
}

/// Whether the whole context, the tools and the answer's room all fit one
/// request with the cache intact.
pub(crate) fn fits_fast_path(budget: &Budget, tools: &[ToolSpec], history: &[Prompt]) -> bool {
    let total = budget.system_tokens
        + estimate_tools_tokens(tools)
        + total_tokens(history)
        + budget.instr_tokens
        + budget.output_room;
    total <= budget.window * FAST_PATH_NUM / FAST_PATH_DEN
}

/// How much of the tail a compaction keeps verbatim, as indexes into the
/// non-system messages it was handed.
pub(crate) struct TailSplit {
    /// The message the kept tail starts at; `None` folds everything.
    pub(crate) kept_from: Option<usize>,
    /// How many messages the summary replaces; `None` when the whole context
    /// does not fit.
    pub(crate) prefix_message_count: Option<usize>,
    /// How many messages the tail holds, for the closing instruction.
    pub(crate) kept_message_count: usize,
}

/// One atomic run of messages: an answer and the tool results it called, never
/// split apart.
struct Turn {
    start: usize,
    len: usize,
    role_of_first: Role,
    tokens: u64,
    /// Whether the run holds anything but an older summary: a prefix made only
    /// of summaries has nothing left worth summarising.
    substantive: bool,
}

/// A summary is marked with `extra["kind"] == "compaction"`.
pub(crate) fn is_summary(prompt: &Prompt) -> bool {
    prompt.extra().get("kind").and_then(Value::as_str) == Some("compaction")
}

/// Group the history into atomic turns. The packing groups and the tail policy
/// share this one rule, so a tool result never leaves the round that called it
/// and a kept tail never cuts one in two.
fn turns_of(history: &[Prompt]) -> Vec<Turn> {
    let mut turns: Vec<Turn> = Vec::new();
    for (idx, prompt) in history.iter().enumerate() {
        let tokens = estimate_prompt_tokens(prompt);
        let substantive = !is_summary(prompt);
        if prompt.role == Role::ToolResult
            && let Some(turn) = turns.last_mut()
        {
            turn.len += 1;
            turn.tokens += tokens;
            turn.substantive |= substantive;
            continue;
        }
        turns.push(Turn {
            start: idx,
            len: 1,
            role_of_first: prompt.role,
            tokens,
            substantive,
        });
    }
    turns
}

/// How much of a prompt history a compaction keeps verbatim.
pub(crate) fn split_tail(
    history: &[Prompt],
    context_window: Option<u32>,
    answer_due: bool,
) -> TailSplit {
    let window = u64::from(context_window.unwrap_or(DEFAULT_WINDOW));
    let tail_budget = (window / 5).min(TAIL_BUDGET_CAP);
    let turns = turns_of(history);
    let whole = TailSplit {
        kept_from: None,
        prefix_message_count: None,
        kept_message_count: 0,
    };
    if turns.len() <= 1 {
        return whole;
    }
    let Some(first) = first_kept(&turns, tail_budget, answer_due) else {
        return whole;
    };
    let kept = &turns[first];
    TailSplit {
        kept_from: Some(kept.start),
        prefix_message_count: Some(turns[..first].iter().map(|turn| turn.len).sum()),
        kept_message_count: history.len() - kept.start,
    }
}

/// The index of the first kept turn, or `None` when the whole history should
/// be compacted.
fn first_kept(turns: &[Turn], tail_budget: u64, answer_due: bool) -> Option<usize> {
    let mut first = turns.len();
    let mut tokens = 0u64;
    if answer_due {
        // A pending tool round stays whole even when it alone outgrows the
        // budget: the model is about to answer it.
        first -= 1;
        tokens += turns[first].tokens;
    }
    while first > 0 {
        let candidate = first - 1;
        let next_tokens = tokens + turns[candidate].tokens;
        if next_tokens > tail_budget {
            break;
        }
        if !turns[..candidate].iter().any(|turn| turn.substantive) {
            break;
        }
        first = candidate;
        tokens = next_tokens;
    }
    if first == turns.len() || !turns[..first].iter().any(|turn| turn.substantive) {
        return None;
    }
    // A tail that starts with the assistant answer reads better when the
    // user turn that prompted it leads it too, if it still fits.
    if turns[first].role_of_first == Role::Assistant
        && first > 0
        && turns[first - 1].role_of_first == Role::User
        && turns[first - 1].substantive
        && turns[..first - 1].iter().any(|turn| turn.substantive)
        && tokens + turns[first - 1].tokens <= tail_budget * 12 / 10
    {
        first -= 1;
    }
    Some(first)
}

/// Drop what a summary never needs — thinking and its signature, image bytes —
/// and the messages left saying nothing.
pub(crate) fn strip_heavy(history: &mut Vec<Prompt>) {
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

/// Fold the largest old tool outputs first: they cost the most and say the
/// least a summary needs, while the user's words and the answers stay whole.
/// Stop as soon as the history fits.
pub(crate) fn prune_tool_results(history: &mut [Prompt], budget: u64) {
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

pub(crate) struct Group {
    prompts: Vec<Prompt>,
    tokens: u64,
}

/// Group the history into the same turns the tail policy reads, so a tool
/// result never leaves the round that called it.
pub(crate) fn group_prompts(history: &[Prompt]) -> Vec<Group> {
    turns_of(history)
        .into_iter()
        .map(|turn| Group {
            prompts: history[turn.start..turn.start + turn.len].to_vec(),
            tokens: turn.tokens,
        })
        .collect()
}

pub(crate) fn pack(groups: Vec<Group>, budget: u64) -> Vec<Vec<Prompt>> {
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

pub(crate) const COMPACTION_WRAP_HEAD: &str = "以下是此前对话的上下文压缩交接记录（并非用户刚刚发出的新指令）。后续消息为紧接其后的原始对话或新输入；请在此基础上无缝延续当前工作，不要重复执行已完成事项。\n\n<compaction_summary>\n";
pub(crate) const COMPACTION_WRAP_TAIL: &str = "\n</compaction_summary>";

/// Wraps clean compaction summary blocks for provider consumption while
/// preserving `extra["kind"] == "compaction"` for repeat compaction checks.
pub(crate) fn wrap_summary(content: &[ContentBlock]) -> Prompt {
    let mut wrapped = Vec::with_capacity(content.len() + 2);
    wrapped.push(ContentBlock::Text(COMPACTION_WRAP_HEAD.to_string()));
    wrapped.extend(content.iter().cloned());
    wrapped.push(ContentBlock::Text(COMPACTION_WRAP_TAIL.to_string()));
    let mut prompt = Prompt::new(Role::User, wrapped);
    let mut extra = prompt.extra();
    extra.insert("kind".into(), Value::String("compaction".into()));
    prompt.set_extra(&extra);
    prompt
}

/// Whether a provider error says the prompt exceeded the model's context
/// window. Deliberately narrow: rate and throughput limits are not overflows.
pub(crate) fn is_context_overflow(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "context_length_exceeded",
        "context window",
        "context length",
        "maximum context length",
        "prompt is too long",
        "input is too long",
        "input tokens exceed",
        "token count exceeds",
        "exceeds the maximum number of tokens",
        "too many tokens",
        "request too large",
        "max_tokens_exceeded",
    ];
    PATTERNS.iter().any(|p| lower.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_provider::types::{ImageSource, Thinking, ToolCall, ToolResult};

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

    #[test]
    fn a_long_conversation_keeps_its_recent_tail() {
        let history: Vec<Prompt> = (0..30)
            .flat_map(|_| {
                vec![
                    text(Role::User, &"u".repeat(4_000)),
                    text(Role::Assistant, &"a".repeat(4_000)),
                ]
            })
            .collect();
        let split = split_tail(&history, Some(128_000), false);
        let start = split.kept_from.expect("a tail is kept");
        assert!(start > 0, "some prefix is summarised");
        assert!(start < history.len());
        assert_eq!(split.prefix_message_count, Some(start));
        assert_eq!(split.kept_message_count, history.len() - start);
        assert_eq!(
            history[start].role,
            Role::User,
            "the tail starts at a user turn"
        );
    }

    #[test]
    fn a_due_answer_keeps_its_whole_tool_round() {
        let history = vec![
            text(Role::User, &"u".repeat(4_000)),
            Prompt::new(
                Role::Assistant,
                vec![ContentBlock::ToolCall(ToolCall {
                    id: "call-1".into(),
                    name: "bash".into(),
                    input_json: "{}".into(),
                    display: None,
                })],
            ),
            huge_tool_result(8_000),
        ];
        let split = split_tail(&history, Some(1_000), true);
        assert_eq!(split.kept_from, Some(1));
        assert_eq!(split.prefix_message_count, Some(1));
        assert_eq!(split.kept_message_count, 2);
    }

    #[test]
    fn a_short_conversation_is_compacted_whole() {
        let history = vec![
            text(Role::User, &"u".repeat(4_000)),
            text(Role::Assistant, &"a".repeat(4_000)),
        ];
        let split = split_tail(&history, Some(1_000), false);
        assert_eq!(split.kept_from, None);
        assert_eq!(split.prefix_message_count, None);
        assert_eq!(split.kept_message_count, 0);
    }

    #[test]
    fn a_summary_is_not_a_substantive_prefix() {
        let mut summary = wrap_summary(&[]);
        let mut extra = summary.extra();
        extra.insert("kind".into(), Value::String("compaction".into()));
        summary.set_extra(&extra);
        assert!(is_summary(&summary));
        let history = vec![summary, text(Role::User, "a fresh question")];
        assert!(!is_summary(&history[1]));
        let split = split_tail(&history, Some(128_000), false);
        assert_eq!(
            split.kept_from, None,
            "a summary alone holds nothing worth summarising"
        );
        assert_eq!(split.prefix_message_count, None);
        assert_eq!(split.kept_message_count, 0);
    }

    #[test]
    fn text_tokens_weigh_ascii_and_chinese() {
        assert_eq!(estimate_text_tokens("abcd"), 1);
        assert_eq!(estimate_text_tokens("中文"), 3);
        assert_eq!(estimate_text_tokens(""), 0);
        let mixed = estimate_text_tokens("hello 世界");
        assert!(mixed > 0 && mixed < 10, "{mixed} tokens");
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
