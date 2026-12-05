//! Stateless history compaction. It asks for one pass when the whole context
//! fits (so the request reuses the prompt cache), and otherwise folds the
//! history in pieces small enough for the window. It owns no sender rendering
//! and no images — the workspace resolved those before handing it the prompts.
//! A compaction asks for the system prompt itself, as a run does, and puts it
//! first: the request carries history only.
//! It also decides how much of the tail a summary keeps verbatim, over the
//! prompts it was handed, so the turn loop can call the same rule when it
//! compacts its own list in place.

use super::cancel::CancelReason;
use crate::ride::std_provider::types::{
    ContentBlock, FinishReason, ModelConfig, Prompt, PromptDelta, ProviderConfig, Role,
    ToolResultBlock, ToolSpec, Usage,
};
use futures::FutureExt;
use serde_json::Value;
use tokio::sync::watch;

pub(crate) const COMPACTION: &str = r#"停在这里，为下一轮 LLM 写一份高信息密度、结构化的上下文交接文档。只输出交接文档正文；绝不调用任何工具。

目标是让下一轮模型仅凭这份交接文档（加上保留的最近对话）就能准确延续当前工作，不丢要求、不重复踩坑、不靠猜测编造细节。

必须遵守的原则：
1. 跨次压缩不丢锚点：将更早检查点中仍然有效的原始目标、硬性约束、已修改文件与关键技术决定完整合并到对应小节，不要因二次压缩而逐层丢弃早期需求。
2. 保留精确细节而非空泛概括：保留准确的文件路径、函数/类型/符号名、配置项、命令、接口契约、数值参数与关键报错原文。
3. 保留负向知识（Negative Knowledge）：明确记录尝试过但失败的方案、被排除的假设及原因，避免下一轮重走弯路。
4. 严格区分事实来源：区分用户明确要求、模型推断、工具实际返回的结果；提议但未执行的改动不得写成已完成。未解决的矛盾与待确认项必须明确保留。
5. 不要自行生成或复述「## 自动提取的工作区事实（系统确定性记录）」小节，该小节由系统在摘要之后自动附加。

严格使用以下结构输出（无内容的小节可写“无”）：

## 原始目标与不可违背的约束
- **总目标**：[用户最终要达成什么]
- **硬性约束与偏好**：[用户提出的所有规则、风格偏好、禁止项、验收标准]

## 关键技术事实与代码上下文
- [精确文件路径、核心类型/函数/接口、架构约定、环境/机器信息、命令]

## 已完成工作与变更清单
- [x] [已完成事项，注明涉及文件、具体改动点与验证结果]

## 排查记录与已排除路径
- [试过但不可行/已放弃的方案及具体原因；若无则写“无”]

## 当前状态、未决问题与报错
- [当前进行到哪一步、未解决的阻塞、关键报错原文及堆栈要点]

## 下一步具体行动
1. [按顺序列出紧接着应执行的明确步骤]"#;

pub(crate) struct CompactRequest {
    pub(crate) run_id: String,
    pub(crate) agent_id: String,
    pub(crate) subagent: bool,
    pub(crate) provider: ProviderConfig,
    pub(crate) model: ModelConfig,
    pub(crate) prompts: Vec<Prompt>,
    pub(crate) whole: bool,
    pub(crate) answer_due: bool,
    pub(crate) tools: Vec<ToolSpec>,
    pub(crate) instructions: String,
    pub(crate) context_window: Option<u32>,
}

pub(crate) struct Fold {
    pub(crate) summary: Vec<ContentBlock>,
    pub(crate) usage: Usage,
    pub(crate) kept_from: Option<usize>,
}

pub(crate) async fn summary_with_facts(
    agent_id: &str,
    prompts: &[Prompt],
    mut summary: Vec<ContentBlock>,
) -> Vec<ContentBlock> {
    let entries: Vec<Prompt> = prompts
        .iter()
        .filter(|p| !p.content.is_empty())
        .cloned()
        .collect();
    let contributed = crate::bus::compaction_facts(agent_id, entries).await;
    if !contributed.is_empty() {
        let section = format!(
            "## 自动提取的工作区事实（系统确定性记录）\n{}",
            contributed.join("\n")
        );
        append_text(&mut summary, &section);
    }
    summary
}

fn append_text(summary: &mut Vec<ContentBlock>, text: &str) {
    match summary.last_mut() {
        Some(ContentBlock::Text(tail)) => {
            tail.push_str("\n\n");
            tail.push_str(text);
        }
        _ => summary.push(ContentBlock::Text(text.to_string())),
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

/// What one image costs, whatever it holds: a reference names a file far
/// heavier than the name of it.
const IMAGE_ESTIMATE_TOKENS: u64 = 1_024;

/// ASCII is about four bytes a token; non-ASCII text (Chinese, emoji) about
/// two, because a UTF-8 character is several bytes and often one token.
fn estimate_text_tokens(text: &str) -> u64 {
    let ascii = text.bytes().filter(u8::is_ascii).count() as u64;
    let non_ascii = text.len() as u64 - ascii;
    ascii.div_ceil(4) + non_ascii.div_ceil(2)
}

fn estimate_block_tokens(block: &ContentBlock) -> u64 {
    match block {
        ContentBlock::Text(text) => estimate_text_tokens(text),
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
                        ToolResultBlock::Text(text) => estimate_text_tokens(text),
                        ToolResultBlock::Image(_) => IMAGE_ESTIMATE_TOKENS,
                    })
                    .sum::<u64>()
        }
        ContentBlock::Image(_) => IMAGE_ESTIMATE_TOKENS,
    }
}

fn estimate_prompt_tokens(prompt: &Prompt) -> u64 {
    let extra_tokens = prompt.extra_json.as_deref().map_or(0, estimate_text_tokens);
    prompt
        .content
        .iter()
        .map(estimate_block_tokens)
        .sum::<u64>()
        + extra_tokens
        + 4
}

/// Why a compaction stopped before it had a summary: a person's stop, this
/// process going away, or the provider refusing.
pub(crate) enum Stopped {
    Cancelled,
    Detached,
    Failed(String),
}

/// Fold one history into a summary and answer how it went. The run id is the
/// cancel key, so a person stopping the `/compact` reaches this fold by the
/// same channel that stops a turn.
pub(crate) async fn compact(request: CompactRequest) -> Result<Fold, Stopped> {
    let run_id = request.run_id.clone();
    let mut cancel = super::cancel::begin(&run_id);
    let folded = fold(request, &mut cancel).await;
    super::cancel::forget(&run_id);
    folded
}

/// Fold `messages` for a run whose window overflowed, and rewrite it to what
/// the run goes on with: the system prompts, the summary as the document
/// renders one, then the tail the policy kept.
pub(crate) async fn compact_in_place(
    mut request: CompactRequest,
    messages: &mut Vec<Prompt>,
    cancel: &mut watch::Receiver<CancelReason>,
) -> Result<Fold, Stopped> {
    // The folding paths truncate and strip what they are given; the kept tail
    // has to come from the untouched list.
    request.prompts = messages.clone();
    let folded = fold(request, cancel).await?;
    let parts = split_prompts(std::mem::take(messages));
    *messages = refolded(parts, &folded.summary, folded.kept_from);
    Ok(folded)
}

/// The system prompts, the summary as the document renders one, then the tail
/// the policy kept from the non-system messages.
fn refolded(
    (mut system, history): (Vec<Prompt>, Vec<Prompt>),
    summary: &[ContentBlock],
    kept_from: Option<usize>,
) -> Vec<Prompt> {
    system.push(wrap_summary(summary));
    if let Some(at) = kept_from {
        system.extend_from_slice(&history[at..]);
    }
    system
}

/// No tail keeps more than this, however large the window is: a summary that
/// keeps half the window has little to summarise and much to re-read.
const TAIL_BUDGET_CAP: u64 = 20_000;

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

/// The compaction request, with a closing note that says a tail stays after
/// the summary: older facts must be written down, not assumed.
fn compaction_instructions(base: &str, kept_message_count: usize) -> String {
    if kept_message_count == 0 {
        return base.to_string();
    }
    format!(
        "{base}\n\n补充说明：本次压缩后，最近 {kept_message_count} 条原始消息会保留在你的交接文档之后；请确保更早历史中的所有目标、约束、关键事实、已完成改动、已排除路径与决策完整沉淀到本交接文档中，并与近期对话无缝衔接。"
    )
}

async fn fold(
    mut request: CompactRequest,
    cancel: &mut watch::Receiver<CancelReason>,
) -> Result<Fold, Stopped> {
    // A compaction runs on the same instructions a turn does: asked for
    // here, once, when the caller has not already supplied them.
    let (mut system, mut history) = split_prompts(std::mem::take(&mut request.prompts));
    if system.is_empty() {
        let instructions =
            crate::bus::system_prompt(&request.agent_id, request.subagent, request.context_window)
                .await
                .map_err(|error| failed(&error))?;
        system.push(instructions);
    }
    if history.is_empty() {
        return Err(failed("there was no history to compact"));
    }
    let split = if request.whole {
        TailSplit {
            kept_from: None,
            prefix_message_count: None,
            kept_message_count: 0,
        }
    } else {
        split_tail(&history, request.context_window, request.answer_due)
    };
    let instructions = compaction_instructions(&request.instructions, split.kept_message_count);
    let budget = Budget {
        window: u64::from(request.context_window.unwrap_or(DEFAULT_WINDOW)),
        output_room: u64::from(request.model.max_output_tokens),
        system_tokens: total_tokens(&system),
        instr_tokens: estimate_text_tokens(&instructions) + 8,
    };
    if fits_fast_path(&budget, &request.tools, &history) {
        let outcome = fast_path(
            &request,
            system.clone(),
            history.clone(),
            &instructions,
            &split,
            cancel,
        )
        .await;
        // The configured window can be larger than the model really has: a
        // one-pass fold that reports an overflow falls back to the folded path
        // instead of failing the whole turn.
        if let Err(Stopped::Failed(ref error)) = outcome
            && super::runner::is_context_overflow(error)
        {
            return overflow_path(
                &request,
                system,
                &mut history,
                &budget,
                &instructions,
                &split,
                cancel,
            )
            .await;
        }
        return outcome;
    }
    overflow_path(
        &request,
        system,
        &mut history,
        &budget,
        &instructions,
        &split,
        cancel,
    )
    .await
}

/// One pass over the context exactly as the turn sends it: only the closing
/// instruction is new, so the provider serves everything before it from cache.
async fn fast_path(
    request: &CompactRequest,
    system: Vec<Prompt>,
    history: Vec<Prompt>,
    instructions: &str,
    split: &TailSplit,
    cancel: &mut watch::Receiver<CancelReason>,
) -> Result<Fold, Stopped> {
    let prompts = fast_messages(system, history, instructions);
    match stream_once(request, prompts, request.tools.clone(), cancel).await {
        Ok((text, usage)) => Ok(compacted(text, usage, split.kept_from)),
        Err(stopped) => Err(stopped),
    }
}

/// The context outgrew a single request: keep only the prefix the summary
/// replaces, strip what no summary needs, prune the largest tool outputs, and
/// fold the remainder in pieces.
async fn overflow_path(
    request: &CompactRequest,
    system: Vec<Prompt>,
    history: &mut Vec<Prompt>,
    budget: &Budget,
    instructions: &str,
    split: &TailSplit,
    cancel: &mut watch::Receiver<CancelReason>,
) -> Result<Fold, Stopped> {
    if let Some(count) = split.prefix_message_count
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
        let outcome = fold_pieces(request, &system, pieces, instructions, split, cancel).await;
        let overflow = matches!(&outcome, Err(Stopped::Failed(error))
            if super::runner::is_context_overflow(error));
        if !overflow || attempt + 1 == MAX_OVERFLOW_ATTEMPTS || single_budget <= 1024 {
            return outcome;
        }
        single_budget = (single_budget / 2).max(1024);
    }
    Err(failed("there was no history to compact"))
}

async fn fold_pieces(
    request: &CompactRequest,
    system: &[Prompt],
    pieces: Vec<Vec<Prompt>>,
    instructions: &str,
    split: &TailSplit,
    cancel: &mut watch::Receiver<CancelReason>,
) -> Result<Fold, Stopped> {
    let mut usage = Usage {
        input_tokens: None,
        output_tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
    };
    let mut summary: Option<Vec<ContentBlock>> = None;
    for piece in pieces {
        if let Some(reason) = super::cancel::stopping(cancel) {
            return Err(stopped(reason));
        }
        let mut prompts = system.to_vec();
        if let Some(summary) = summary.as_deref() {
            prompts.push(previous_summary(summary));
        }
        prompts.extend(piece);
        prompts.push(instructions_prompt(instructions));
        match stream_once(request, prompts, Vec::new(), cancel).await {
            Ok((text, counted)) => {
                add_usage(&mut usage, counted);
                summary = Some(vec![ContentBlock::Text(text)]);
            }
            Err(stopped) => return Err(stopped),
        }
    }
    match summary {
        Some(summary) => Ok(Fold {
            summary,
            usage,
            kept_from: split.kept_from,
        }),
        None => Err(failed("there was no history to compact")),
    }
}

/// One request, one streamed summary. The empty answer is a failure, and a
/// summary cut at the output ceiling says so in its own text.
async fn stream_once(
    request: &CompactRequest,
    prompts: Vec<Prompt>,
    tools: Vec<ToolSpec>,
    cancel: &mut watch::Receiver<CancelReason>,
) -> Result<(String, Usage), Stopped> {
    let mut stream = crate::bus::stream_provider(
        &request.provider,
        &request.model,
        &request.agent_id,
        &prompts,
        &tools,
        true,
    );
    let mut text = String::new();
    let mut usage = Usage::ZERO;
    let mut truncated = false;
    let peek = cancel.clone();
    loop {
        let changed = cancel.changed().fuse();
        futures::pin_mut!(changed);
        futures::select_biased! {
            _ = changed => {
                if let Some(reason) = super::cancel::stopping(&peek) {
                    return Err(stopped(reason));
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
                    Err(err) => return Err(failed(&err)),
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

/// Group the history into the same turns the tail policy reads, so a tool
/// result never leaves the round that called it.
fn group_prompts(history: &[Prompt]) -> Vec<Group> {
    turns_of(history)
        .into_iter()
        .map(|turn| Group {
            prompts: history[turn.start..turn.start + turn.len].to_vec(),
            tokens: turn.tokens,
        })
        .collect()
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

fn compacted(text: String, usage: Usage, kept_from: Option<usize>) -> Fold {
    Fold {
        summary: vec![ContentBlock::Text(text)],
        usage,
        kept_from,
    }
}

fn failed(message: &str) -> Stopped {
    if crate::is_retiring() {
        return Stopped::Detached;
    }
    Stopped::Failed(message.to_string())
}

fn stopped(reason: CancelReason) -> Stopped {
    match reason {
        CancelReason::Cancelled => Stopped::Cancelled,
        CancelReason::Detached => Stopped::Detached,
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
                started_at: None,
                ended_at: None,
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
    fn a_kept_tail_is_named_in_the_instruction() {
        assert_eq!(compaction_instructions("base", 0), "base");
        let instruction = compaction_instructions("base", 5);
        assert!(instruction.starts_with("base"));
        assert!(instruction.contains("最近 5 条原始消息"));
    }

    fn tagged_summary(content: &[ContentBlock]) -> Prompt {
        let mut prompt = wrap_summary(content);
        let mut extra = prompt.extra();
        extra.insert("kind".into(), Value::String("compaction".into()));
        prompt.set_extra(&extra);
        prompt
    }

    #[test]
    fn a_summary_is_not_a_substantive_prefix() {
        let summary = tagged_summary(&[]);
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
    fn a_refold_keeps_the_tail_after_the_summary_in_order() {
        let system = text(Role::System, "system");
        let history = vec![
            text(Role::User, "first"),
            text(Role::Assistant, "answer"),
            text(Role::User, "last"),
        ];
        let summary = vec![ContentBlock::Text("hand-off".into())];
        let folded = refolded((vec![system.clone()], history.clone()), &summary, Some(1));
        assert_eq!(folded.len(), 4);
        assert_eq!(folded[0], system);
        assert_eq!(
            folded[1],
            tagged_summary(&summary),
            "the summary is wrapped and tagged for compact detection"
        );
        assert_eq!(folded[2], history[1]);
        assert_eq!(folded[3], history[2]);
    }

    #[test]
    fn a_whole_refold_leaves_only_the_summary() {
        let folded = refolded(
            (
                vec![text(Role::System, "system")],
                vec![text(Role::User, "old")],
            ),
            &[ContentBlock::Text("hand-off".into())],
            None,
        );
        assert_eq!(folded.len(), 2);
        assert_eq!(folded[0], text(Role::System, "system"));
        assert_eq!(
            folded[1],
            tagged_summary(&[ContentBlock::Text("hand-off".into())])
        );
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
