//! Stateless history compaction. It asks for one pass when the whole context
//! fits (so the request reuses the prompt cache), and otherwise folds the
//! history in pieces small enough for the window. It owns no sender rendering
//! and no images — the workspace resolved those before handing it the prompts.
//! A compaction asks for the system prompt itself, as a run does, and puts it
//! first: the request carries history only.
//! Policy helpers (token estimation, tail selection, pruning, packing) live in
//! `compact_policy`.

use super::cancel::CancelReason;
pub(crate) use super::compact_policy::is_summary;
use super::compact_policy::{
    Budget, DEFAULT_WINDOW, TailSplit, estimate_text_tokens, fits_fast_path, group_prompts, pack,
    prune_tool_results, split_tail, strip_heavy, total_tokens,
};
use crate::ride::std_provider::types::{
    ContentBlock, FinishReason, ModelConfig, Prompt, PromptDelta, ProviderConfig, Role, ToolSpec,
    Usage,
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
    let mut usage = Usage::ZERO;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_provider::types::Thinking;

    fn text(role: Role, body: &str) -> Prompt {
        Prompt::new(role, vec![ContentBlock::Text(body.into())])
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
}
