//! Stateless history compaction. The workspace hands the runner the records a
//! summary needs and nothing else; this module folds them in pieces so no
//! single request carries a history that outgrew the context window. It owns
//! no history, no sender rendering, and no images — the caller resolved those
//! before the `ride-std::agent::compact` frame crossed the boundary.

use futures::{FutureExt, StreamExt};
use ride_std_core::channel::{AgentCompactOutcome, AgentCompactRequest, CompactRecord};
use ride_std_core::frame::CancelReason;
use ride_std_core::types::{BusError, ContentBlock, Prompt, PromptDelta, Role, Usage};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use tokio::sync::watch;

static COMPACTS: LazyLock<Mutex<HashMap<String, watch::Sender<CancelReason>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn begin(run_id: &str) -> watch::Receiver<CancelReason> {
    let (cancel, rx) = watch::channel(CancelReason::Cancelled);
    COMPACTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(run_id.to_string(), cancel);
    rx
}

fn forget(run_id: &str) {
    COMPACTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(run_id);
}

fn stopping(rx: &watch::Receiver<CancelReason>) -> Option<CancelReason> {
    if rx.has_changed().unwrap_or(false) {
        Some(*rx.borrow())
    } else {
        None
    }
}

/// Cancel one compaction. Called from `agent::cancel`.
pub(crate) fn cancel(run_id: &str) {
    stop(run_id, CancelReason::Cancelled);
}

/// Teardown: every compaction hands back `Detached`.
pub(crate) fn detach_all() {
    for cancel in COMPACTS.lock().unwrap_or_else(|e| e.into_inner()).values() {
        let _ = cancel.send(CancelReason::Detached);
    }
}

fn stop(run_id: &str, reason: CancelReason) {
    if let Some(cancel) = COMPACTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(run_id)
    {
        let _ = cancel.send(reason);
    }
}

/// Fold one history into a summary and answer how it went.
pub(crate) async fn compact(request: AgentCompactRequest) -> AgentCompactOutcome {
    let run_id = request.run_id.clone();
    let mut cancel = begin(&run_id);
    let outcome = compact_inner(request, &mut cancel).await;
    forget(&run_id);
    outcome
}

async fn compact_inner(
    request: AgentCompactRequest,
    cancel: &mut watch::Receiver<CancelReason>,
) -> AgentCompactOutcome {
    let window = request.context_window.unwrap_or(DEFAULT_WINDOW);
    let output_room = request.model.max_output_tokens;
    // What each pass may spend on the history, leaving half the window for the
    // summary so far, the tools and the count being an estimate.
    let budget = u64::from(window.saturating_sub(output_room)) / 2;
    let reserve = request.instructions.len() as u64
        + request.system_prompt.as_deref().map_or(0, str::len) as u64;
    let budget = budget
        .saturating_sub(reserve.div_ceil(BYTES_PER_TOKEN))
        .max(1);
    let pieces = pieces(&request.records, budget);
    let mut usage = Usage::default();
    let mut summary: Option<Vec<ContentBlock>> = None;

    for piece in pieces {
        if let Some(reason) = stopping(cancel) {
            return outcome_for(reason);
        }
        let req = fold_request(
            request.system_prompt.as_deref(),
            summary.as_deref(),
            piece,
            &request.instructions,
        );
        let provider = crate::ai::AiProvider::new(request.provider.clone());
        let mut stream = provider.stream(
            &request.model,
            &request.session_id,
            req,
            request.tools.clone(),
        );
        let mut text = String::new();
        let mut counted = Usage::default();
        let peek = cancel.clone();
        loop {
            let changed = cancel.changed().fuse();
            futures::pin_mut!(changed);
            futures::select_biased! {
                _ = changed => {
                    if let Some(reason) = stopping(&peek) {
                        return outcome_for(reason);
                    }
                }
                next = stream.next().fuse() => {
                    let Some(delta) = next else { break };
                    match delta {
                        Ok(PromptDelta::Text(more)) => text.push_str(&more),
                        Ok(PromptDelta::Usage(count)) => counted.merge(count),
                        Ok(_) => {}
                        Err(err) => {
                            return AgentCompactOutcome::Failed {
                                error: BusError::internal(err.to_string()),
                            };
                        }
                    }
                }
            }
        }
        if text.is_empty() {
            return AgentCompactOutcome::Failed {
                error: BusError::internal("the compaction produced no summary"),
            };
        }
        usage.merge(counted);
        summary = Some(vec![ContentBlock::Text { text }]);
    }

    match summary {
        Some(summary) => AgentCompactOutcome::Compacted { summary, usage },
        None => AgentCompactOutcome::Failed {
            error: BusError::internal("there was no history to compact"),
        },
    }
}

fn outcome_for(reason: CancelReason) -> AgentCompactOutcome {
    match reason {
        CancelReason::Cancelled => AgentCompactOutcome::Cancelled,
        CancelReason::Detached => AgentCompactOutcome::Detached,
    }
}

const DEFAULT_WINDOW: u32 = 128_000;
const BYTES_PER_TOKEN: u64 = 2;
/// What one image costs, whatever it holds — a reference names a file far
/// heavier than the name of it.
const IMAGE_TOKENS: u64 = 1_024;

/// A record's folded prompt, with anchors naming where it begins and ends.
/// A `ToolResult` keeps its markers inside the result block: a bare tool
/// message is refused by providers that pair calls and results.
fn marked(record: &CompactRecord) -> Prompt {
    let mut prompt = record.prompt.clone();
    let kind = if record.is_checkpoint {
        "checkpoint"
    } else {
        "original"
    };
    let begin = ContentBlock::Text {
        text: format!(
            "BEGIN PROMPT [record:{}] kind={kind} at={}",
            record.id,
            record.at.to_rfc3339()
        ),
    };
    let end = ContentBlock::Text {
        text: format!("END PROMPT [record:{}]", record.id),
    };
    if prompt.role == Role::ToolResult {
        if let Some(ContentBlock::ToolResult(first)) = prompt.content.first_mut() {
            first.content.insert(0, begin);
        }
        if let Some(ContentBlock::ToolResult(last)) = prompt.content.last_mut() {
            last.content.push(end);
        }
    } else {
        prompt.content.insert(0, begin);
        prompt.content.push(end);
    }
    prompt
}

/// Split records into pieces that fit a folded-request budget. A tool result
/// stays in the same piece as the round that called it — a request carrying
/// one without the other is refused. A single record too large for a piece is
/// cut to fit rather than dropped.
fn pieces(records: &[CompactRecord], budget: u64) -> Vec<Vec<Prompt>> {
    let groups = groups(records);
    let mut out: Vec<Vec<Prompt>> = Vec::new();
    let mut piece: Vec<Prompt> = Vec::new();
    let mut size = 0u64;
    for (mut group, mut worth) in groups {
        if !piece.is_empty() && size + worth > budget {
            out.push(std::mem::take(&mut piece));
            size = 0;
        }
        if worth > budget {
            let each = (budget / group.len().max(1) as u64).max(1);
            worth = 0;
            for prompt in &mut group {
                worth += fit_within(prompt, each);
            }
        }
        size += worth;
        piece.extend(group);
    }
    if !piece.is_empty() {
        out.push(piece);
    }
    out
}

/// Group records so a tool result never leaves the message before it.
fn groups(records: &[CompactRecord]) -> Vec<(Vec<Prompt>, u64)> {
    let mut groups: Vec<(Vec<Prompt>, u64)> = Vec::new();
    for record in records {
        let prompt = marked(record);
        let worth = counted_tokens(&prompt);
        match groups.last_mut() {
            Some((group, total)) if prompt.role == Role::ToolResult => {
                group.push(prompt);
                *total += worth;
            }
            _ => groups.push((vec![prompt], worth)),
        }
    }
    groups
}

/// One pass's request: system prompt, the summary so far as a checkpoint, the
/// piece, and the folding instruction at the end.
fn fold_request(
    system: Option<&str>,
    summary: Option<&[ContentBlock]>,
    piece: Vec<Prompt>,
    instructions: &str,
) -> Vec<Prompt> {
    let mut request: Vec<Prompt> = Vec::with_capacity(piece.len() + 2);
    if let Some(system) = system {
        request.push(Prompt::new(
            Role::System,
            vec![ContentBlock::Text {
                text: system.to_string(),
            }],
        ));
    }
    if let Some(summary) = summary {
        let checkpoint = CompactRecord {
            id: "checkpoint".into(),
            at: chrono::Utc::now(),
            is_checkpoint: true,
            prompt: Prompt::new(Role::User, summary.to_vec()),
        };
        request.push(marked(&checkpoint));
    }
    request.extend(piece);
    request.push(Prompt::new(
        Role::User,
        vec![ContentBlock::Text {
            text: instructions.to_string(),
        }],
    ));
    request
}

/// Cut `prompt` to what `budget` tokens hold.
fn fit_within(prompt: &mut Prompt, budget: u64) -> u64 {
    let kept = (budget.saturating_mul(3).saturating_mul(BYTES_PER_TOKEN) / 4) as usize;
    cut_blocks(&mut prompt.content, kept);
    counted_tokens(prompt)
}

fn cut_blocks(blocks: &mut [ContentBlock], kept: usize) {
    let each = (kept / blocks.len().max(1)).max(1);
    for block in blocks {
        match block {
            ContentBlock::Text { text } => cut(text, each),
            ContentBlock::Thinking(thinking) => cut(&mut thinking.text, each),
            ContentBlock::ToolResult(result) => cut_blocks(&mut result.content, each),
            ContentBlock::ToolCall(_) | ContentBlock::Image { .. } => {}
        }
    }
}

fn cut(text: &mut String, kept: usize) {
    if text.len() > kept {
        let head = text.floor_char_boundary(kept / 2);
        let tail = text.ceil_char_boundary(text.len() - kept / 4);
        *text = format!(
            "{}\n[... cut for compaction ...]\n{}",
            &text[..head],
            &text[tail..]
        );
    }
}

fn counted_tokens(prompt: &Prompt) -> u64 {
    blocks_bytes(&prompt.content).div_ceil(BYTES_PER_TOKEN)
}

fn blocks_bytes(blocks: &[ContentBlock]) -> u64 {
    blocks.iter().map(block_bytes).sum()
}

fn block_bytes(block: &ContentBlock) -> u64 {
    match block {
        ContentBlock::Text { text } => text.len() as u64,
        ContentBlock::Thinking(thinking) => {
            thinking.text.len() as u64 + thinking.signature.as_deref().map_or(0, str::len) as u64
        }
        ContentBlock::ToolCall(call) => {
            (call.id.len() + call.name.len() + call.input.to_string().len()) as u64
        }
        ContentBlock::ToolResult(result) => {
            (result.tool_use_id.len() + result.name.len()) as u64 + blocks_bytes(&result.content)
        }
        ContentBlock::Image { .. } => IMAGE_TOKENS * BYTES_PER_TOKEN,
    }
}
