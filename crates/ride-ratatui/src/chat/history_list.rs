use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crate::chat::compact_summary;
use crate::chat::help_card::{self, HelpCard};
use crate::chat::rendered_row::{HeaderSets, RenderedRow, push_rendered};
use crate::chat::thinking_block;
use crate::chat::tool_card::ToolView;
use crate::chat::user_prompt;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_std_types::ConversationMove;
use ride_std_types::view::{
    ChatPart, ContentPart, ConversationSnapshot, NoticePart, PromptRole, PromptStatus, PromptView,
    ToolStatus,
};

use crate::text::{CONTENT_PAD, LEAD, blank_line, body_width, lead_span, with_lead, wrapped};
use crate::theme::{BG, ERROR_FG, MD_NORMAL, MUTED_FG, TEXT_FG, TOOL_FG};

const MSG_GAP: usize = 1;

/// What a rebuild knows about why a slot is read again: the rows the engine
/// named that no rebuild has read since, and whether this is only a clock
/// tick.
struct Reread<'a> {
    changed: &'a mut BTreeSet<usize>,
    clocks_only: bool,
}

/// The row of the help card the client shows on its own.
/// The help card's key in the row order: a place no record can hold.
pub(crate) const HELP_ROW: usize = usize::MAX - 1;

/// What the chat shows, in order: the history, the answer being written as
/// its last record, then the help card.
pub struct Rows<'a> {
    /// The conversation as the engine last described it, when one is selected.
    pub snapshot: Option<&'a ConversationSnapshot>,
    /// One row of it by place, read as asked.
    pub row: &'a dyn Fn(usize) -> Option<PromptView>,
    pub help: Option<&'a HelpCard>,
}

/// One rendered block of a row, keyed by what it was drawn from: a part
/// re-renders only when its view, its fold, or its place in the reply moved.
#[derive(Clone)]
struct CachedPart {
    part: ChatPart,
    opened: bool,
    is_lead: bool,
    lines: Arc<[Line<'static>]>,
    stream: crate::markdown::stream::StreamMarkdownCache,
}

/// One record slot in the Loro conversation document, with its projected row
/// and rendered lines kept statefully across frames.
struct PlaceSlot {
    /// The projected row; none at a document index holding a standalone
    /// tool-result record the row above already absorbed.
    view: Option<PromptView>,
    /// Whether this record was rendered as the tail of the conversation.
    was_last: bool,
    rendered: Option<RenderedRow>,
    /// The answer's blocks as they were last drawn, so a stream that grows
    /// the last one leaves the finished ones alone.
    parts: Vec<CachedPart>,
}

impl PlaceSlot {
    /// Whether this row still runs a clock an animation frame redraws: a
    /// tool call not yet answered, or a thought not yet given way while the
    /// answer streams.
    fn has_live_clock(&self) -> bool {
        let Some(view) = &self.view else {
            return false;
        };
        let streaming = view.status == PromptStatus::Streaming;
        view.parts
            .iter()
            .any(|part| part_has_live_clock(part, streaming))
    }

    /// Whether this record is an Assistant/User/Notice/Control/Compaction row
    /// rather than a standalone `ToolResult` record.
    fn is_row(&self) -> bool {
        self.view.is_some()
    }
}

/// Whether one block alone still runs a clock: a running tool call any time,
/// or an open thought while the row around it is still being written.
fn part_has_live_clock(part: &ChatPart, streaming: bool) -> bool {
    match part {
        ChatPart::Tool(tool) => tool.status == ToolStatus::Running,
        ChatPart::Thinking(thinking) => {
            streaming && !thinking.ended && thinking.started_at.is_some()
        }
        _ => false,
    }
}

pub struct HistoryList {
    /// Sparse per-index slots mirroring the Loro document's `PROMPTS` list.
    /// `None` means the record at that index has never entered the viewport
    /// and has not been decoded from Loro yet.
    slots: Vec<Option<PlaceSlot>>,
    /// The lowest index in `slots` that has been materialized for the current
    /// viewport window. Indices `0..first_loaded` have not been needed yet.
    first_loaded: usize,
    /// Extra lines requested above `first_loaded` by an upward scroll.
    extra_above: usize,
    doc_id: Option<u64>,
    /// Ordered visible rows in `first_loaded..total` with their line ranges and rendered buffers:
    /// keyed by the row's place in the document's order, which only ever
    /// grows or loses its tail — a key stays the row's while it lives.
    ordered: Vec<(usize, std::ops::Range<usize>, RenderedRow)>,
    total_lines: usize,
    pub dirty: bool,
    width: usize,
    gap: usize,
    cached_help: Option<(HelpCard, RenderedRow)>,
    /// Which thoughts the reader unfolded, by the row and block they stand at.
    thinking_overrides: HashMap<(usize, usize), bool>,
    thinking_headers: Vec<(usize, usize, usize)>,
    /// The same for the cards of tool calls.
    tool_overrides: HashMap<(usize, usize), bool>,
    tool_headers: Vec<(usize, usize, usize)>,
    /// The same for the progress cards of sub-agent reports.
    report_overrides: HashMap<(usize, usize), bool>,
    report_headers: Vec<(usize, usize, usize)>,
    /// Set by an animation tick: re-render the unsettled rows from the view
    /// they already hold, without asking the client for it again.
    clocks_only: bool,
    /// The rows the engine named that no rebuild has read since, and whether
    /// it said every row may have changed.
    changed: BTreeSet<usize>,
    whole: bool,
}

impl Default for HistoryList {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            first_loaded: 0,
            extra_above: 0,
            doc_id: None,
            ordered: Vec::new(),
            total_lines: 0,
            dirty: true,
            width: 0,
            gap: MSG_GAP,
            cached_help: None,
            thinking_overrides: HashMap::new(),
            thinking_headers: Vec::new(),
            tool_overrides: HashMap::new(),
            tool_headers: Vec::new(),
            report_overrides: HashMap::new(),
            report_headers: Vec::new(),
            clocks_only: false,
            changed: BTreeSet::new(),
            whole: false,
        }
    }
}

impl HistoryList {
    /// Re-renders only the clocks of the unsettled rows: the data they hold
    /// is unchanged, so nothing crosses into the client.
    pub fn tick_clocks(&mut self) {
        // Only the rows on screen carry a clock, and `ordered` is exactly
        // those: the walk never touches the unloaded history.
        let rows: Vec<usize> = self.ordered.iter().map(|(row, _, _)| *row).collect();
        let mut moved = false;
        for row in rows {
            if let Some(Some(slot)) = self.slots.get_mut(row)
                && slot.has_live_clock()
            {
                slot.rendered = None;
                moved = true;
            }
        }
        if moved {
            self.clocks_only = true;
            self.dirty = true;
        }
    }

    /// A data or interaction change: the next rebuild reads what moved.
    pub fn mark_dirty(&mut self) {
        self.clocks_only = false;
        self.dirty = true;
    }

    /// Notes one move of the engine's stream for the rows: which rows
    /// changed, or that every row may have. The next rebuild reads it.
    pub(super) fn hear(&mut self, moved: ConversationMove) {
        match moved {
            ConversationMove::Whole => self.whole = true,
            ConversationMove::Rows(rows) => self
                .changed
                .extend(rows.changed.iter().map(|at| *at as usize)),
            ConversationMove::Live => {}
        }
    }

    /// Requests that at least `lines` of older history above the current window
    /// be loaded on the next rebuild if `first_loaded > 0`.
    pub fn ensure_above(&mut self, lines: usize) -> bool {
        if self.first_loaded == 0 {
            return false;
        }
        self.extra_above = self.extra_above.max(lines);
        self.mark_dirty();
        true
    }

    pub fn has_more_above(&self) -> bool {
        self.first_loaded > 0
    }

    /// Whether the current materialized window lacks enough lines to cover
    /// `viewport_height` from `top_row`.
    pub fn needs_more_for(
        &self,
        top_row: Option<usize>,
        lines_from_top: usize,
        viewport_height: usize,
    ) -> bool {
        if self.first_loaded == 0 {
            return false;
        }
        match top_row {
            None => self.total_lines < viewport_height.saturating_add(8),
            Some(row) => match self.resolve_top(row, lines_from_top) {
                Some(top) => top < 4,
                None => true,
            },
        }
    }

    /// One tool card's header, clicked: it alone turns over.
    pub fn toggle_tool_at(&mut self, line: usize) -> bool {
        let at = self.tool_headers.partition_point(|(at, _, _)| *at < line);
        let Some(&(_, row, block)) = self
            .tool_headers
            .get(at)
            .filter(|(found, _, _)| *found == line)
        else {
            return false;
        };
        let open = self.tool_overrides.entry((row, block)).or_insert(false);
        *open = !*open;
        self.invalidate_row(row);
        self.mark_dirty();
        true
    }

    /// One report card's header, clicked: it alone turns over.
    pub fn toggle_report_at(&mut self, line: usize) -> bool {
        let at = self.report_headers.partition_point(|(at, _, _)| *at < line);
        let Some(&(_, row, block)) = self
            .report_headers
            .get(at)
            .filter(|(found, _, _)| *found == line)
        else {
            return false;
        };
        let open = self.report_overrides.entry((row, block)).or_insert(false);
        *open = !*open;
        self.invalidate_row(row);
        self.mark_dirty();
        true
    }

    pub fn toggle_thinking_at(&mut self, line: usize) -> bool {
        let at = self
            .thinking_headers
            .partition_point(|(at, _, _)| *at < line);
        let Some(&(_, row, block)) = self
            .thinking_headers
            .get(at)
            .filter(|(found, _, _)| *found == line)
        else {
            return false;
        };
        let open = self.thinking_overrides.entry((row, block)).or_insert(false);
        *open = !*open;
        self.invalidate_row(row);
        self.mark_dirty();
        true
    }

    fn invalidate_row(&mut self, row: usize) {
        if let Some(Some(slot)) = self.slots.get_mut(row) {
            slot.rendered = None;
        }
    }

    /// Rebuilds the whole conversation (used by unit tests that inspect all rows).
    pub fn rebuild(&mut self, rows: &Rows, width: usize) {
        self.rebuild_viewport(rows, width, usize::MAX / 4, None);
    }

    /// Lazily decodes and renders only the indices needed for the viewport
    /// (`viewport_height`), walking backwards from the end (when following) or
    /// around `anchor_row` (when scrolled up).
    #[allow(
        clippy::too_many_lines,
        reason = "DEBT: three steps (tail, anchor, scroll) that share the slot state"
    )]
    pub fn rebuild_viewport(
        &mut self,
        rows: &Rows,
        width: usize,
        viewport_height: usize,
        anchor_row: Option<usize>,
    ) {
        if self.width != width {
            for slot in self.slots.iter_mut().flatten() {
                slot.rendered = None;
                slot.parts.clear();
            }
            self.cached_help = None;
            self.width = width;
        }
        let snapshot = rows.snapshot;
        let same_doc = matches!(
            (self.doc_id, snapshot),
            (Some(prev), Some(curr)) if prev == curr.doc_id
        );
        let total = snapshot
            .map(|snapshot| snapshot.row_count as usize)
            .unwrap_or(0);
        // The engine said every row may have changed: nothing held is worth
        // keeping, as when another document stands here.
        let whole = std::mem::take(&mut self.whole);
        if !same_doc || whole {
            self.slots.clear();
            self.slots.resize_with(total, || None);
            self.first_loaded = total;
            self.doc_id = snapshot.map(|snapshot| snapshot.doc_id);
        } else {
            if total < self.slots.len() {
                self.slots.truncate(total);
                self.first_loaded = self.first_loaded.min(total);
            } else if total > self.slots.len() {
                self.slots.resize_with(total, || None);
            }
            if anchor_row.is_none() && self.extra_above == 0 {
                self.first_loaded = total;
            }
        }

        let clocks_only = std::mem::take(&mut self.clocks_only);

        if total > 0 {
            let folds = Folds {
                thinking: &self.thinking_overrides,
                tool: &self.tool_overrides,
                report: &self.report_overrides,
            };
            let gap = self.gap;

            // Step 1: Ensure the active tail (and everything from `first_loaded..total`
            // that is already in the window) is up-to-date. If `first_loaded == total`
            // (cold open), walk backwards from `total - 1` until we have enough lines
            // to fill the viewport plus a small scroll margin.
            let target_tail_lines = viewport_height
                .saturating_add(16)
                .saturating_add(self.extra_above);

            if self.first_loaded == total {
                let mut gathered = 0usize;
                let mut idx = total;
                while idx > 0 && gathered < target_tail_lines {
                    idx -= 1;
                    let lines = ensure_slot_rendered(
                        &mut self.slots,
                        rows.row,
                        idx,
                        total,
                        width,
                        &folds,
                        &mut Reread {
                            changed: &mut self.changed,
                            clocks_only,
                        },
                    );
                    if lines > 0 {
                        gathered += lines + gap;
                    }
                }
                self.first_loaded = idx;
            } else {
                // Read the slots the engine named, the last one, and any
                // slot in `first_loaded..total` not read yet or whose
                // `rendered` was cleared (e.g. by resize or fold toggle).
                for idx in (self.first_loaded..total).rev() {
                    ensure_slot_rendered(
                        &mut self.slots,
                        rows.row,
                        idx,
                        total,
                        width,
                        &folds,
                        &mut Reread {
                            changed: &mut self.changed,
                            clocks_only,
                        },
                    );
                }
            }

            // Step 2: If an anchor_row is given (or `extra_above > 0`), walk backwards
            // from `first_loaded` until `anchor_row` is found and `extra_above` lines
            // above `first_loaded` (or above `anchor_row`) are materialized.
            let mut need_anchor = anchor_row.is_some_and(|row| {
                self.slots
                    .get(row)
                    .is_none_or(|s| s.as_ref().is_none_or(|slot| !slot.is_row()))
            });
            let mut extra = self.extra_above;
            self.extra_above = 0;

            // Also ensure that when following (or when the loaded window is shorter than
            // `viewport_height + 8`), we pull in older rows if any exist.
            let current_window_lines: usize = self.slots[self.first_loaded..total]
                .iter()
                .flatten()
                .filter(|s| s.is_row())
                .filter_map(|s| s.rendered.as_ref())
                .filter(|r| !r.lines.is_empty())
                .map(|r| r.lines.len() + gap)
                .sum();
            let min_window = viewport_height.saturating_add(8);
            if current_window_lines < min_window {
                extra = extra.max(min_window - current_window_lines);
            }

            while self.first_loaded > 0 && (need_anchor || extra > 0) {
                self.first_loaded -= 1;
                let idx = self.first_loaded;
                let lines = ensure_slot_rendered(
                    &mut self.slots,
                    rows.row,
                    idx,
                    total,
                    width,
                    &folds,
                    &mut Reread {
                        changed: &mut self.changed,
                        clocks_only,
                    },
                );
                if let Some(Some(slot)) = self.slots.get(idx)
                    && slot.is_row()
                {
                    if Some(idx) == anchor_row {
                        need_anchor = false;
                    }
                    if !need_anchor && lines > 0 {
                        extra = extra.saturating_sub(lines + gap);
                    }
                }
            }
        }

        self.ordered.clear();
        self.total_lines = 0;
        self.thinking_headers.clear();
        self.tool_headers.clear();
        self.report_headers.clear();

        let gap = self.gap;
        for (offset, slot) in self
            .slots
            .get(self.first_loaded..total)
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(i, slot)| slot.as_ref().map(|slot| (i, slot)))
        {
            if !slot.is_row() {
                continue;
            }
            let Some(rendered) = &slot.rendered else {
                continue;
            };
            push_rendered(
                &mut self.ordered,
                &mut self.total_lines,
                &mut HeaderSets {
                    thinking: &mut self.thinking_headers,
                    tool: &mut self.tool_headers,
                    report: &mut self.report_headers,
                },
                self.first_loaded + offset,
                rendered.clone(),
                gap,
            );
        }

        if let Some(help) = rows.help {
            let rendered = match &self.cached_help {
                Some((cached, rendered)) if cached == help => rendered.clone(),
                _ => {
                    let fresh: RenderedRow = help_card::lines(help).into();
                    self.cached_help = Some((help.clone(), fresh.clone()));
                    fresh
                }
            };
            push_rendered(
                &mut self.ordered,
                &mut self.total_lines,
                &mut HeaderSets {
                    thinking: &mut self.thinking_headers,
                    tool: &mut self.tool_headers,
                    report: &mut self.report_headers,
                },
                HELP_ROW,
                rendered,
                gap,
            );
        }
    }

    pub fn total_lines(&self) -> usize {
        self.total_lines
    }

    #[cfg(test)]
    pub fn row_ids(&self) -> Vec<usize> {
        self.ordered.iter().map(|(key, _, _)| *key).collect()
    }

    /// How many slots have been decoded from Loro so far.
    #[cfg(test)]
    pub fn decoded_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    pub fn for_each_visible_line(
        &self,
        from: usize,
        to: usize,
        mut f: impl FnMut(usize, &Line<'static>),
    ) {
        let from = from.min(self.total_lines);
        let to = to.min(self.total_lines);
        if from >= to {
            return;
        }
        let blank = blank_line(self.width);
        let start_idx = self
            .ordered
            .partition_point(|(_, range, _)| range.end <= from);
        for (_, range, rendered) in &self.ordered[start_idx..] {
            if range.start >= to {
                break;
            }
            let row_from = from.max(range.start);
            let row_to = to.min(range.end);
            for line_idx in row_from..row_to {
                let offset = line_idx - range.start;
                let line = rendered.lines.get(offset).unwrap_or(&blank);
                f(line_idx - from, line);
            }
        }
    }

    #[cfg(test)]
    pub fn render_lines(&self, from: usize, to: usize) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        self.for_each_visible_line(from, to, |_, line| out.push(line.clone()));
        out
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn resolve_top(&self, top_row: usize, lines_from_top: usize) -> Option<usize> {
        // The keys rise with the rows, so the place is found by halving.
        let at = self.ordered.partition_point(|(key, _, _)| *key < top_row);
        let (_, range, _) = self.ordered.get(at).filter(|(key, _, _)| *key == top_row)?;
        Some(range.start + lines_from_top.min(range.len().saturating_sub(1)))
    }

    pub fn visible_rows(&self, top_line: usize, bottom_line: usize) -> Vec<usize> {
        let from = self
            .ordered
            .partition_point(|(_, range, _)| range.end <= top_line);
        self.ordered[from..]
            .iter()
            .take_while(|(_, range, _)| range.start < bottom_line)
            .map(|(id, _, _)| *id)
            .collect()
    }

    pub fn row_range(&self, row: usize) -> Option<&std::ops::Range<usize>> {
        let at = self.ordered.partition_point(|(key, _, _)| *key < row);
        self.ordered
            .get(at)
            .filter(|(key, _, _)| *key == row)
            .map(|(_, r, _)| r)
    }
}

fn ensure_slot_rendered(
    slots: &mut [Option<PlaceSlot>],
    row: &dyn Fn(usize) -> Option<PromptView>,
    index: usize,
    total: usize,
    width: usize,
    folds: &Folds<'_>,
    reread: &mut Reread<'_>,
) -> usize {
    let last = index + 1 == total;
    // A row is read again when the engine named it, when it was never read,
    // and when it is or stopped being the last row. Nothing here looks for
    // a change of its own. The name is spent by the read it asked for: a row
    // named while out of the window, or by a move a clock tick overtook, is
    // read when a rebuild next walks past it.
    let need_read = match &slots[index] {
        None => true,
        Some(_) if reread.clocks_only => false,
        Some(slot) => reread.changed.contains(&index) || last || slot.was_last != last,
    };
    if need_read {
        reread.changed.remove(&index);
        let view = row(index);
        let held = slots[index].get_or_insert_with(|| PlaceSlot {
            view: view.clone(),
            was_last: last,
            rendered: None,
            parts: Vec::new(),
        });
        if held.view != view {
            held.view = view;
            held.rendered = None;
        }
    }
    let Some(slot) = slots[index].as_mut() else {
        return 0;
    };
    let Some(row) = slot.view.as_ref() else {
        return 0;
    };
    if slot.rendered.is_none() || slot.was_last != last {
        let prompt = (row.role == PromptRole::User).then(|| {
            row.parts
                .iter()
                .filter_map(part_text)
                .collect::<Vec<_>>()
                .join("\n")
        });
        let mut parts = std::mem::take(&mut slot.parts);
        let rendered = row_lines(
            row,
            index,
            width,
            prompt.as_deref(),
            folds,
            &mut parts,
            reread.clocks_only,
        );
        slot.parts = parts;
        slot.rendered = Some(rendered);
        slot.was_last = last;
    }
    slot.rendered.as_ref().map_or(0, |r| r.lines.len())
}

/// Which of a row's blocks are unfolded, as this list decided them.
struct Folds<'a> {
    thinking: &'a HashMap<(usize, usize), bool>,
    tool: &'a HashMap<(usize, usize), bool>,
    report: &'a HashMap<(usize, usize), bool>,
}

impl Folds<'_> {
    /// Whether the block at `id`/`block` is unfolded: a block nobody turned
    /// over is folded, and each one is turned on its own.
    fn is_open(&self, row: usize, block: usize, thinking: bool) -> bool {
        let overrides = if thinking { self.thinking } else { self.tool };
        overrides.get(&(row, block)).copied().unwrap_or(false)
    }

    /// Whether a report's progress card is unfolded. Like the others, a card
    /// nobody turned over stays folded.
    fn is_report_open(&self, row: usize, block: usize) -> bool {
        self.report.get(&(row, block)).copied().unwrap_or(false)
    }
}

/// One row's lines, as the view model shapes it: its text, its thinking, a
/// card for each tool call, its questions and its notices.
fn row_lines(
    row: &PromptView,
    key: usize,
    width: usize,
    user_text: Option<&str>,
    folds: &Folds<'_>,
    cached: &mut Vec<CachedPart>,
    clocks_only: bool,
) -> RenderedRow {
    match row.role {
        PromptRole::Compaction => {
            let text = row
                .parts
                .iter()
                .filter_map(part_text)
                .collect::<Vec<_>>()
                .join("\n");
            compact_summary::lines(&text, width, row.status == PromptStatus::Complete).into()
        }
        PromptRole::Notice => {
            let text = match row.parts.first() {
                Some(ChatPart::Notice(NoticePart::Interrupted)) => "interrupted".to_string(),
                Some(ChatPart::Notice(NoticePart::Failed(message))) => message.clone(),
                _ => String::new(),
            };
            notice_lines(&text, width)
        }
        PromptRole::Report => report_lines(row, key, width, folds),
        PromptRole::User => {
            let body = user_text.unwrap_or_default();
            let chrome = row.sender.as_ref().map(user_prompt::info_chrome_label);
            let mut lines = user_prompt::lines(body.trim(), chrome, width);
            lines.extend(user_prompt::image_lines(row.images.len()));
            lines.into()
        }
        _ => answer_lines(row, key, width, folds, cached, clocks_only),
    }
}

fn part_text(part: &ChatPart) -> Option<&str> {
    match part {
        ChatPart::Content(content) => Some(&content.text),
        ChatPart::Thinking(thinking) => Some(&thinking.text),
        _ => None,
    }
}

/// An answer, written or being written: its parts, separated by a blank line.
/// Each block's lines come from the cache when what it was drawn from — the
/// part itself, its fold, its place in the reply — is unchanged and no clock
/// of its own is walking, so a stream that grows one block never re-runs the
/// markdown of the ones it left behind.
fn answer_lines(
    row: &PromptView,
    key: usize,
    width: usize,
    folds: &Folds<'_>,
    cached: &mut Vec<CachedPart>,
    clocks_only: bool,
) -> RenderedRow {
    let streaming = row.status == PromptStatus::Streaming;
    let mut out_lines = Vec::new();
    let mut thinking_headers = Vec::new();
    let mut tool_headers = Vec::new();
    let mut first = true;
    let mut marked_reply = false;
    let mut cache = std::mem::take(cached);
    for (part_index, part) in row.parts.iter().enumerate() {
        let is_thinking = matches!(part, ChatPart::Thinking(_));
        let opened = folds.is_open(key, part_index, is_thinking);
        let has_text =
            matches!(part, ChatPart::Content(content) if !content.text.trim().is_empty());
        let is_lead = has_text && !marked_reply;
        marked_reply |= has_text;
        let live_clock = part_has_live_clock(part, streaming);
        let hit = cache.get(part_index).is_some_and(|prev| {
            prev.part == *part
                && prev.opened == opened
                && prev.is_lead == is_lead
                && (!live_clock || clocks_only && matches!(part, ChatPart::Thinking(_)))
        });
        let lines = if hit {
            let mut lines: Arc<[Line<'static>]> = cache[part_index].lines.clone();
            if clocks_only
                && live_clock
                && let ChatPart::Thinking(thinking) = part
            {
                lines = thinking_block::refreshed_lines(&lines, thinking, opened, streaming);
                cache[part_index].lines = lines.clone();
            }
            lines
        } else {
            let mut stream = cache
                .get_mut(part_index)
                .map_or_else(Default::default, |slot| std::mem::take(&mut slot.stream));
            let fresh: Arc<[Line<'static>]> = match part {
                ChatPart::Content(text) => match streaming {
                    true => stream
                        .render(&text.text, width, MD_NORMAL, CONTENT_PAD + LEAD, is_lead)
                        .into(),
                    false => markdown_lines(text, width, is_lead).into(),
                },
                ChatPart::Thinking(thinking) => crate::chat::thinking_block::lines(
                    thinking, part_index, width, opened, streaming,
                )
                .into(),
                ChatPart::Tool(tool) => tool_lines(tool, key, part_index, width, folds).into(),
                ChatPart::File(file) => vec![placeholder(&file_placeholder(file))].into(),
                ChatPart::Video(_) => vec![placeholder("▶ video")].into(),
                ChatPart::Notice(NoticePart::Interrupted) => {
                    vec![placeholder("interrupted")].into()
                }
                ChatPart::Notice(NoticePart::Failed(message)) => vec![placeholder(message)].into(),
            };
            let entry = CachedPart {
                part: part.clone(),
                opened,
                is_lead,
                lines: fresh.clone(),
                stream: stream.keep_while_streaming(streaming),
            };
            if part_index < cache.len() {
                cache[part_index] = entry;
            } else {
                cache.push(entry);
            }
            fresh
        };
        if lines.is_empty() {
            continue;
        }
        if !first {
            out_lines.push(blank_line(width));
        }
        first = false;
        if matches!(part, ChatPart::Thinking(_) | ChatPart::Tool(_)) {
            let headers = if matches!(part, ChatPart::Thinking(_)) {
                &mut thinking_headers
            } else {
                &mut tool_headers
            };
            headers.push((out_lines.len(), part_index));
        }
        out_lines.extend(lines.iter().cloned());
    }
    cache.truncate(row.parts.len());
    *cached = cache;
    RenderedRow {
        lines: out_lines.into(),
        thinking_headers: thinking_headers.into(),
        tool_headers: tool_headers.into(),
        report_headers: Arc::default(),
    }
}

/// A reply's prose at the body's lead; its first line opens on a hollow
/// circle, the mark of an answer.
fn markdown_lines(part: &ContentPart, width: usize, lead: bool) -> Vec<Line<'static>> {
    let text = part.text.as_str();
    let indent = CONTENT_PAD + LEAD;
    let mut lines = crate::markdown::render_lines_at(text, width, crate::theme::MD_NORMAL, indent);
    lines.retain(|line| !line.spans.is_empty());
    if lines.is_empty() {
        lines.push(Line::from(""));
        return lines;
    }
    if lead {
        // The first line's pad opens on the circle instead: the mark of a
        // reply, in the arrow's column, the same width the pad had.
        if let Some(first) = lines.first_mut()
            && let Some(span) = first.spans.first_mut()
            && span.content.trim().is_empty()
            && span.content.len() == indent
        {
            *span = lead_span(Some(("●", Style::new().fg(crate::theme::TEXT_FG))), BG);
        }
    }
    lines
}

/// A tool call, as the view shaped it: what it was, what it said, and what
/// came back — a header that folds, and the account behind it.
fn tool_lines(
    part: &ride_std_types::view::ToolPart,
    key: usize,
    index: usize,
    width: usize,
    folds: &Folds<'_>,
) -> Vec<Line<'static>> {
    let open = folds.is_open(key, index, false);
    ToolView::from(part).lines(width, open)
}

/// One line moved in by the card's left padding.
/// One line moved in by the card's left padding.
/// A media part's stand-in: its label, muted, at the block's edge.
fn placeholder(label: &str) -> Line<'static> {
    Line::from(Span::styled(
        " ".repeat(CONTENT_PAD) + label,
        Style::new().fg(crate::theme::MUTED_FG).bg(BG),
    ))
}

/// A sub-agent's progress, as a collapsible card: a one-line header that says
/// what was reported in the card's own white and then, in the tool card's body
/// ink, who reported it — and, once opened, the report's own words in muted
/// ink. Not an error: the bang and red of a notice are reserved for failures.
fn report_lines(row: &PromptView, key: usize, width: usize, folds: &Folds<'_>) -> RenderedRow {
    const BLOCK: usize = 0;
    let open = folds.is_report_open(key, BLOCK);
    let muted = Style::new().fg(MUTED_FG).bg(BG);
    let head = Style::new().fg(TEXT_FG).bg(BG);
    let body = Style::new().fg(TOOL_FG).bg(BG);

    let text = row
        .parts
        .iter()
        .filter_map(part_text)
        .collect::<Vec<_>>()
        .join("\n");
    let name = row
        .sender
        .as_ref()
        .map(|sender| sender.label.as_str())
        .filter(|label| !label.is_empty())
        .unwrap_or("sub-agent")
        .to_string();

    // The header carries the disclosure arrow where a reply's circle or a
    // fold's arrow opens, then what was reported — the card's title, in its
    // own white — and who reported it, in the ink a tool card gives the target
    // beside its verb. The space between is part of the row, as it is there.
    let arrow = if open { "▾" } else { "▸" };
    let mut header = vec![lead_span(Some((arrow, head)), BG)];
    header.push(Span::styled("new progress reported", head.bold()));
    header.push(Span::styled(" ", body));
    header.push(Span::styled(name, body));
    let mut lines = vec![Line::from(header)];

    if open {
        lines.push(blank_line(width));
        lines.extend(with_lead(
            wrapped(&text, body_width(width), muted, 0),
            None,
            BG,
        ));
    }

    RenderedRow {
        lines: lines.into(),
        thinking_headers: Arc::default(),
        tool_headers: Arc::default(),
        report_headers: Arc::from([(0, BLOCK)]),
    }
}

/// A notice takes the body's own front — the block's edge and the lead — so
/// its words stand in the column every other row's words stand in; the lead
/// opens on a bang, so the row reads as a notice and not as prose.
fn notice_lines(text: &str, width: usize) -> RenderedRow {
    let style = Style::new().fg(ERROR_FG).bg(BG);
    with_lead(
        wrapped(text, body_width(width), style, 0),
        Some(("!", style)),
        BG,
    )
    .into()
}

#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;
    use ride_std_types::view::{AgentState, MessageDraft};
    use serde_json::{Value, json};
    use std::sync::Mutex;
    use tokio::sync::watch;
    use uuid::Uuid;

    /// A stable test id: uuid order follows the number.
    pub fn uid(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    pub fn record(n: u128, prompt: Value) -> Value {
        json!({
            // A string, as the daemon reads it: `uuid` has no `serde` feature here.
            "id": uid(n).to_string(),
            "created_at": "1970-01-01T00:00:00Z",
            "prompt": prompt,
            "state": "done",
        })
    }

    pub fn text(text: &str) -> Vec<Value> {
        vec![json!({ "type": "text", "text": text })]
    }

    pub fn user(n: u128, said: &str) -> Value {
        record(n, provider("user", text(said)))
    }

    /// A user's message carrying `images` pictures besides its words.
    pub fn user_with_images(n: u128, said: &str, images: usize) -> Value {
        let mut content = text(said);
        content.extend((0..images).map(|i| {
            json!({
                "type": "image",
                "source": { "type": "url", "url": format!("asset:images/{n}-{i}.png") },
            })
        }));
        record(n, provider("user", content))
    }

    pub fn assistant(n: u128, content: Vec<Value>) -> Value {
        record(n, provider("assistant", content))
    }

    /// A sub-agent's report: a user-shaped prompt whose sender is a report.
    /// The marker is read by `prompt` the way `row.rs` reads a `Report` sender.
    pub fn report(n: u128, name: &str, said: &str) -> Value {
        let mut line = record(n, provider("user", text(said)));
        line["report"] = json!(name);
        line
    }

    pub fn provider(role: &str, content: Vec<Value>) -> Value {
        json!({ "kind": "provider", "role": role, "content": content })
    }

    /// `record`, still being written.
    pub fn writing(mut record: Value) -> Value {
        record["state"] = json!("writing");
        record
    }

    /// What the engine says of a conversation: how long its listing is, what
    /// the agent is doing, and the inbox.
    pub fn snapshot_of(
        rows: usize,
        state: Option<AgentState>,
        inbox: Vec<MessageDraft>,
    ) -> ConversationSnapshot {
        ConversationSnapshot {
            agent_id: String::new(),
            doc_id: 0,
            row_count: rows as u64,
            inbox,
            state_label: state.as_ref().map(|state| {
                match state {
                    AgentState::Idle => "idle",
                    AgentState::Answering => "answering",
                    AgentState::Compacting => "compacting",
                    AgentState::Interrupted => "interrupted",
                    AgentState::Failed(_) => "failed",
                }
                .to_string()
            }),
            is_busy: matches!(state, Some(AgentState::Answering | AgentState::Compacting)),
        }
    }

    /// A conversation as a screen reads it without an engine: what the engine
    /// would say of it, and its rows.
    pub struct Held {
        pub snapshot: ConversationSnapshot,
        rows: Arc<Vec<PromptView>>,
        read: Box<dyn Fn(usize) -> Option<PromptView>>,
    }

    impl Held {
        /// The conversation of `records`, the agent idle and the inbox empty.
        pub fn of(records: &[Value]) -> Self {
            Self::with(records, None, Vec::new())
        }

        /// The conversation of `records` as the engine describes it: what the
        /// agent is doing, and the inbox.
        pub fn with(
            records: &[Value],
            state: Option<AgentState>,
            inbox: Vec<MessageDraft>,
        ) -> Self {
            let rows: Vec<PromptView> = records
                .iter()
                .filter(|record| record["prompt"]["role"] != "tool_result")
                .map(|record| prompt(record, records))
                .collect();
            Self::holding(snapshot_of(rows.len(), state, inbox), rows)
        }

        /// A conversation the engine describes as `snapshot`, whose rows are `rows`.
        pub fn holding(snapshot: ConversationSnapshot, rows: Vec<PromptView>) -> Self {
            let rows = Arc::new(rows);
            let read = {
                let rows = Arc::clone(&rows);
                Box::new(move |index| rows.get(index).cloned())
            };
            Self {
                snapshot,
                rows,
                read,
            }
        }

        /// What the list draws from this conversation: its rows, read by place.
        pub fn rows(&self) -> Rows<'_> {
            Rows {
                snapshot: Some(&self.snapshot),
                row: &self.read,
                help: None,
            }
        }
    }

    /// A conversation a test writes to, as the stream writes to the client's:
    /// the chat is told of it by a step, and reads its rows when it draws.
    pub struct Screen {
        step: watch::Sender<Option<ConversationSnapshot>>,
        rows: Arc<Mutex<Vec<PromptView>>>,
    }

    impl Screen {
        /// The chat, and what writes to it: no conversation selected yet.
        pub fn chat() -> (Self, crate::chat::Chat) {
            let (step, history) = watch::channel(None);
            let rows = Arc::new(Mutex::new(Vec::new()));
            let read_row = {
                let rows = Arc::clone(&rows);
                Arc::new(move |_: &str, index: usize| {
                    rows.lock()
                        .unwrap_or_else(|err| err.into_inner())
                        .get(index)
                        .cloned()
                })
            };
            (
                Self { step, rows },
                crate::chat::Chat::new(history, read_row),
            )
        }

        /// The conversation of `records` reaches the chat, as a step of the
        /// stream carries it.
        pub fn show(&self, records: &[Value]) {
            self.tell(Held::of(records));
        }

        /// `held` reaches the chat the same way: what the engine says of it,
        /// and its rows.
        pub fn tell(&self, held: Held) {
            *self.rows.lock().unwrap_or_else(|err| err.into_inner()) = held.rows.as_ref().clone();
            let _ = self.step.send(Some(held.snapshot));
        }
    }

    fn prompt(record: &Value, records: &[Value]) -> ride_std_types::view::PromptView {
        let prompt = &record["prompt"];
        let kind = prompt["kind"].as_str().unwrap_or_default();
        let reported = record["report"].as_str();
        let role = match kind {
            "notice" => ride_std_types::view::PromptRole::Notice,
            "compaction" => ride_std_types::view::PromptRole::Compaction,
            _ if reported.is_some() => ride_std_types::view::PromptRole::Report,
            _ => match prompt["role"].as_str().unwrap_or_default() {
                "user" => ride_std_types::view::PromptRole::User,
                "assistant" => ride_std_types::view::PromptRole::Assistant,
                _ => ride_std_types::view::PromptRole::Other,
            },
        };
        let parts = if kind == "notice" {
            vec![ride_std_types::view::ChatPart::Notice(
                if prompt["notice"].as_str() == Some("interrupted") {
                    ride_std_types::view::NoticePart::Interrupted
                } else {
                    ride_std_types::view::NoticePart::Failed(
                        prompt["message"].as_str().unwrap_or_default().into(),
                    )
                },
            )]
        } else if role == ride_std_types::view::PromptRole::Assistant {
            let call_ids: Vec<&str> = prompt["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|block| block["type"].as_str() == Some("tool_call"))
                .filter_map(|block| block["id"].as_str())
                .collect();
            let answer = records.iter().find(|other| {
                other["prompt"]["role"] == "tool_result"
                    && other["prompt"]["tool_use_id"]
                        .as_str()
                        .is_some_and(|id| call_ids.contains(&id))
            });
            content_parts(prompt, answer)
        } else {
            let text = content_text(prompt);
            if text.is_empty() {
                Vec::new()
            } else {
                vec![ride_std_types::view::ChatPart::Content(
                    ride_std_types::view::ContentPart {
                        text,
                        image_sizes: Vec::new(),
                    },
                )]
            }
        };
        ride_std_types::view::PromptView {
            id: record["id"].as_str().unwrap_or_default().to_string(),
            role,
            status: match record["state"].as_str() {
                Some("writing") => ride_std_types::view::PromptStatus::Streaming,
                Some("cut") => ride_std_types::view::PromptStatus::Interrupted,
                _ => ride_std_types::view::PromptStatus::Complete,
            },
            sender: reported.map(|name| ride_std_types::view::SenderView {
                label: name.to_string(),
                sent_at: None,
            }),
            images: content_images(&record["prompt"]),
            parts,
        }
    }

    /// The pictures a user's prompt carried, as `row.rs` reads them: the
    /// `url` of each image block.
    fn content_images(prompt: &Value) -> Vec<ride_std_types::view::ImageAttachment> {
        prompt["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|block| block["type"].as_str() == Some("image"))
            .filter_map(|block| block["source"]["url"].as_str())
            .map(|url| ride_std_types::view::ImageAttachment {
                url: url.to_string(),
                width: None,
                height: None,
            })
            .collect()
    }

    fn content_text(prompt: &Value) -> String {
        prompt["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn content_parts(
        prompt: &Value,
        answer: Option<&Value>,
    ) -> Vec<ride_std_types::view::ChatPart> {
        let answer = answer.and_then(|record| {
            let text = content_text(&record["prompt"]);
            let output: Value = serde_json::from_str(&text).ok()?;
            Some((output, record["state"].as_str() == Some("writing")))
        });
        let mut parts = Vec::new();
        for block in prompt["content"].as_array().into_iter().flatten() {
            match block["type"].as_str().unwrap_or_default() {
                "text" => parts.push(ride_std_types::view::ChatPart::Content(
                    ride_std_types::view::ContentPart {
                        text: block["text"].as_str().unwrap_or_default().to_string(),
                        image_sizes: Vec::new(),
                    },
                )),
                "thinking" => parts.push(ride_std_types::view::ChatPart::Thinking(
                    ride_std_types::view::ThinkingPart {
                        text: block["text"].as_str().unwrap_or_default().to_string(),
                        started_at: None,
                        ended_at: None,
                        ended: true,
                    },
                )),
                "tool_call" => {
                    let (output, running) = answer
                        .as_ref()
                        .map(|(output, running)| {
                            (
                                Some(output["stdout"].as_str().unwrap_or_default().to_string()),
                                *running,
                            )
                        })
                        .unwrap_or((None, true));
                    parts.push(ride_std_types::view::ChatPart::Tool(
                        ride_std_types::view::ToolPart {
                            call_id: block["id"].as_str().unwrap_or_default().to_string(),
                            name: block["name"].as_str().unwrap_or_default().to_string(),
                            verb: block["name"].as_str().map(str::to_string),
                            summary: block["input"]["command"].as_str().map(str::to_string),
                            location: block["input"]["path"].as_str().map(str::to_string),
                            display_style: ride_std_types::view::ToolDisplayStyle::Code,
                            tail_preview: false,
                            arguments: Some(block["input"].to_string()),
                            media: Vec::new(),
                            output,
                            stderr: None,
                            exit_code: None,
                            status: if running {
                                ride_std_types::view::ToolStatus::Running
                            } else {
                                ride_std_types::view::ToolStatus::Succeeded
                            },
                            started_at: None,
                            elapsed_ms: None,
                        },
                    ));
                }
                _ => {}
            }
        }
        parts
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use ratatui::style::Modifier;
    use serde_json::{Value, json};

    /// The id of the answer being written.
    const WRITING: u128 = 99;

    fn history(records: &[Value], answer: &str) -> Held {
        if answer.is_empty() {
            return Held::of(records);
        }
        let writing = with_answer(assistant(WRITING, vec![]), answer);
        history_with(records, &writing)
    }

    /// The history of `records` with `writing` as the answer being written:
    /// the record is in the document as it starts, and its draft is what
    /// streams into it.
    fn history_with(records: &[Value], writing: &Value) -> Held {
        let mut all = records.to_vec();
        all.push(writing.clone());
        Held::of(&all)
    }

    /// The answer being written, with `answer` its words so far.
    fn with_answer(mut record: Value, answer: &str) -> Value {
        record["prompt"]["content"]
            .as_array_mut()
            .expect("a provider prompt")
            .push(json!({ "type": "text", "text": answer }));
        record["state"] = json!("writing");
        record
    }

    fn build(records: &[Value], answer: &str) -> HistoryList {
        let mut buf = HistoryList::default();
        buf.rebuild(&history(records, answer).rows(), 80);
        buf
    }

    fn all_text(buf: &HistoryList) -> String {
        buf.render_lines(0, buf.total_lines())
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect()
    }

    #[test]
    fn rebuild_produces_flat_lines_and_spans() {
        let buf = build(&[user(1, "hello"), assistant(2, text("world"))], "");
        assert_eq!(buf.row_ids(), vec![0, 1]);
        assert_eq!(buf.ordered[0].1.end, buf.ordered[1].1.start);
    }

    #[test]
    /// A user's own message shows no sender on a screen: the #[info] line
    /// the agent reads — source, machine, time — is not a screen's.
    fn a_users_message_shows_no_sender() {
        let mut prompt = user(1, "hello");
        prompt["sender"] = json!({
            "from": {
                "kind": "client",
                "connect_id": "771dd5c9",
                "machine": "mq7f3a@c1",
            },
            "sent_at": "2026-01-01T00:00:00Z",
        });
        let buf = build(&[prompt], "");
        assert!(!all_text(&buf).contains("771dd5c9"));
    }

    #[test]
    fn the_answer_being_written_follows_the_history() {
        let buf = build(&[user(1, "hi")], "partial");
        assert_eq!(buf.row_ids(), vec![0, 1]);
        assert!(all_text(&buf).contains("partial"));
    }

    /// The one call the card tests draw: a `bash` that echoed a command.
    fn tool_call() -> Value {
        json!({
            "type": "tool_call",
            "id": "toolu_1",
            "name": "bash",
            "input": { "command": "echo hi" },
        })
    }

    /// The record the call answered with, still `state`.
    fn bash_result(stdout: &str, state: &str) -> Value {
        let outcome = json!({
            "exit_code": 0,
            "stdout": stdout,
            "stderr": "",
            "cut": false,
        });
        let mut result = record(2, provider("tool_result", text(&outcome.to_string())));
        result["prompt"]["tool_use_id"] = json!("toolu_1");
        result["state"] = json!(state);
        result
    }

    #[test]
    fn tool_call_joins_its_result_row() {
        let call = assistant(1, vec![tool_call()]);
        let result = bash_result("hi\n", "done");
        let buf = build(&[call, result], "");
        assert_eq!(buf.row_ids(), vec![0], "the result renders in the card");
        let text = all_text(&buf);
        assert!(text.contains("echo hi"), "tool title renders: {text}");
    }

    #[test]
    fn a_result_that_has_not_answered_is_still_its_call_card() {
        let call = assistant(1, vec![tool_call()]);
        let result = bash_result("printed so far", "writing");
        let buf = build(&[call, result], "");
        assert_eq!(
            buf.row_ids(),
            vec![0],
            "a running call is drawn once, in its own card"
        );
    }

    #[test]
    fn a_tool_card_folds_to_its_header_and_opens_on_its_own() {
        let call = assistant(1, vec![tool_call()]);
        let result = bash_result("done\n", "done");
        let records = [call, result];
        let history = history(&records, "");
        let rows = history.rows();
        let mut buf = build(&records, "");
        let folded = all_text(&buf);
        assert!(folded.contains("echo hi"), "the header keeps the command");
        assert!(
            !folded.contains("done"),
            "the answer stays folded: {folded}"
        );

        let header = buf.tool_headers[0].0;
        assert!(buf.toggle_tool_at(header));
        buf.rebuild(&rows, 80);
        let opened = all_text(&buf);
        assert!(opened.contains("done"), "the answer opens: {opened}");

        let header = buf.tool_headers[0].0;
        assert!(buf.toggle_tool_at(header));
        buf.rebuild(&rows, 80);
        assert!(
            !all_text(&buf).contains("done"),
            "the card folds by its own header"
        );
    }

    #[test]
    fn notices_render() {
        let failed = record(
            1,
            json!({ "kind": "notice", "notice": "failed", "message": "provider down" }),
        );
        let buf = build(&[failed], "");
        assert!(all_text(&buf).contains("provider down"));
    }

    /// The report card folds to a single header that says what was reported,
    /// white, and then who reported it, in a tool card's body ink, with no
    /// trace of the report's words and none of a notice's error styling.
    #[test]
    fn a_report_folds_to_its_header_by_default() {
        let records = [report(1, "scout", "the private key is in the blue folder")];
        let buf = build(&records, "");
        // The rendered card itself is exactly one header line; the trailing
        // blank is the message gap the list keeps between rows.
        assert_eq!(
            buf.ordered[0].2.lines.len(),
            1,
            "only the header is in the folded card"
        );
        let lines = buf.render_lines(0, buf.total_lines());
        let text = all_text(&buf);
        assert!(
            text.contains("new progress reported scout"),
            "what was reported comes first, then who, spaced apart: {text}"
        );
        assert!(
            !text.contains(" · "),
            "no dot stands before the name: {text}"
        );
        assert!(
            !text.contains("blue folder"),
            "the body stays folded: {text}"
        );
        let header = &lines[0];
        let title = header
            .spans
            .iter()
            .find(|span| span.content.as_ref() == "new progress reported")
            .expect("the header says what was reported");
        assert_eq!(
            title.style.fg,
            Some(TEXT_FG),
            "the title is the card's white: {title:?}"
        );
        assert!(
            title.style.add_modifier.contains(Modifier::BOLD),
            "{title:?}"
        );
        let name = header
            .spans
            .iter()
            .find(|span| span.content.as_ref() == "scout")
            .expect("the header names who reported");
        assert_eq!(
            name.style.fg,
            Some(TOOL_FG),
            "the name takes a tool card's body ink: {name:?}"
        );
        // The space between is a span of its own, in the name's ink, as it is
        // in a tool card's header.
        let gap = header
            .spans
            .iter()
            .find(|span| span.content.as_ref() == " ")
            .expect("a space stands before the name");
        assert_eq!(gap.style.fg, Some(TOOL_FG), "{gap:?}");
        for span in header.spans.iter() {
            assert_ne!(span.style.fg, Some(ERROR_FG), "a report is not an error");
        }
    }

    /// Clicking the report header reveals the body in muted ink; clicking
    /// again folds it back, without disturbing the header's own line.
    #[test]
    fn a_report_opens_on_its_header_and_folds_again() {
        let records = [report(1, "scout", "the private key is in the blue folder")];
        let history = history(&records, "");
        let rows = history.rows();
        let mut buf = build(&records, "");
        let header = buf.report_headers[0].0;
        assert!(buf.toggle_report_at(header));
        buf.rebuild(&rows, 80);

        let text = all_text(&buf);
        assert!(text.contains("blue folder"), "the body opens: {text}");
        assert!(
            text.contains("new progress reported scout"),
            "the header keeps its words and order: {text}"
        );
        let body = buf
            .render_lines(0, buf.total_lines())
            .into_iter()
            .find(|line| {
                line.spans
                    .iter()
                    .any(|span| span.content.contains("blue folder"))
            })
            .expect("the body is drawn");
        assert!(
            body.spans
                .iter()
                .any(|span| span.style.fg == Some(MUTED_FG)),
            "the report body is muted: {body:?}"
        );
        assert!(
            body.spans
                .iter()
                .all(|span| span.style.fg != Some(ERROR_FG)),
            "the report body is not an error: {body:?}"
        );

        let header = buf.report_headers[0].0;
        assert!(buf.toggle_report_at(header));
        buf.rebuild(&rows, 80);
        assert!(
            !all_text(&buf).contains("blue folder"),
            "the report folds by its own header"
        );
    }

    /// A notice still takes the body front and opens on the bang, untouched
    /// by the report card's new muted disclosure.
    #[test]
    fn a_notice_takes_the_body_front_and_opens_on_a_mark() {
        let buf = build(
            &[record(
                1,
                json!({ "kind": "notice", "notice": "interrupted" }),
            )],
            "",
        );
        let text = all_text(&buf);
        let line = text
            .lines()
            .find(|line| line.contains("interrupted"))
            .expect("the notice is drawn");
        assert_eq!(
            line.chars().take(CONTENT_PAD + LEAD).collect::<String>(),
            " ! ",
            "the front is the body's, and it opens on the mark: {line:?}"
        );
        assert_eq!(line.chars().nth(CONTENT_PAD + LEAD), Some('i'));
    }

    /// A message's pictures stand in the column its words stand in: the
    /// lead's blank where the words open on the diamond, one line a picture,
    /// after the words.
    #[test]
    fn a_users_pictures_stand_in_the_words_column() {
        for count in [1, 2] {
            let buf = build(&[user_with_images(1, "look at this", count)], "");
            let lines = buf.render_lines(0, buf.total_lines());
            let drawn: Vec<String> = lines
                .iter()
                .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect();
            let pictures: Vec<&String> = drawn
                .iter()
                .filter(|line| line.trim_start().starts_with("[image]"))
                .collect();
            assert_eq!(pictures.len(), count, "one line a picture: {drawn:?}");

            let words = drawn
                .iter()
                .position(|line| line.contains("look at this"))
                .expect("the message is drawn");
            let first_picture = drawn
                .iter()
                .position(|line| line.trim_start().starts_with("[image]"))
                .expect("a picture is drawn");
            assert!(first_picture > words, "the pictures follow the words");
            // The words' front is the diamond in the lead; a picture's is the
            // same width with nothing in it.
            let lead = CONTENT_PAD + LEAD;
            assert_eq!(
                drawn[words].chars().take(lead).collect::<String>(),
                " ◆ ",
                "the words open on the mark: {drawn:?}"
            );
            for picture in &pictures {
                assert_eq!(
                    picture.chars().take(lead).collect::<String>(),
                    " ".repeat(lead),
                    "a picture takes the lead, blank: {drawn:?}"
                );
                assert_eq!(
                    picture.chars().nth(lead),
                    Some('['),
                    "and starts right where the words do: {drawn:?}"
                );
            }
            // The same as spans: the lead is one span of its own, before the
            // stand-in, so a picture's structure mirrors the words' second row.
            for line in lines
                .iter()
                .filter(|line| line.spans.iter().any(|s| s.content.contains("[image]")))
            {
                assert!(
                    line.spans.len() >= 2,
                    "the lead and the label, not one bare span: {line:?}"
                );
                assert_eq!(
                    line.spans[0].content.len(),
                    lead,
                    "the lead's own span: {line:?}"
                );
                assert_eq!(line.spans[1].content.as_ref(), "[image]");
            }
        }
    }

    #[test]
    fn a_streaming_answer_rerenders_every_rebuild() {
        let records = vec![user(1, "hi")];
        let mut history = history(&records, "hel");
        let mut buf = HistoryList::default();
        buf.rebuild(&history.rows(), 80);
        let first = buf.total_lines();

        let grown = with_answer(
            assistant(WRITING, vec![]),
            "hello more text that wraps across the eighty column viewport width for sure yes it does",
        );
        history = history_with(&records, &grown);
        buf.rebuild(&history.rows(), 80);
        assert!(
            buf.total_lines() > first,
            "the streamed answer must grow the buffer, not replay the first frame"
        );
    }

    #[test]
    fn cache_survives_rebuild_with_same_width() {
        let records = [user(1, "hello"), assistant(2, text("world"))];
        let history = history(&records, "");
        let rows = history.rows();
        let mut buf = HistoryList::default();
        buf.rebuild(&rows, 80);
        let first_ptr = buf.slots[0]
            .as_ref()
            .unwrap()
            .rendered
            .as_ref()
            .unwrap()
            .lines
            .as_ptr();
        buf.rebuild(&rows, 80);
        let second_ptr = buf.slots[0]
            .as_ref()
            .unwrap()
            .rendered
            .as_ref()
            .unwrap()
            .lines
            .as_ptr();
        assert_eq!(first_ptr, second_ptr, "settled row reuses its Arc<[Line]>");
    }

    fn thinking(text: &str) -> Value {
        json!({ "type": "thinking", "text": text, "signature": null })
    }

    #[test]
    fn thinking_toggles_independently_across_cached_rebuilds_and_resize() {
        let records = [assistant(
            1,
            vec![thinking("first thought"), thinking("second thought")],
        )];
        let history = history(&records, "");
        let rows = history.rows();
        let mut buf = build(&records, "");
        assert!(all_text(&buf).contains("THINKING"));
        assert!(!all_text(&buf).contains("first thought"));
        assert!(!all_text(&buf).contains("second thought"));
        assert!(!buf.toggle_thinking_at(1), "the gap is not a header");
        assert!(buf.toggle_thinking_at(0));
        buf.rebuild(&rows, 80);
        assert!(all_text(&buf).contains("first thought"));
        assert!(!all_text(&buf).contains("second thought"));

        buf.rebuild(&rows, 80);
        buf.rebuild(&rows, 40);
        assert!(all_text(&buf).contains("first thought"));
        assert!(!all_text(&buf).contains("second thought"));

        let second = buf
            .thinking_headers
            .iter()
            .find(|(_, _, block)| *block == 1)
            .unwrap()
            .0;
        assert!(buf.toggle_thinking_at(second));
        buf.rebuild(&rows, 40);
        assert!(all_text(&buf).contains("second thought"));
        assert!(all_text(&buf).contains("first thought"));

        let first = buf
            .thinking_headers
            .iter()
            .find(|(_, _, block)| *block == 0)
            .unwrap()
            .0;
        assert!(buf.toggle_thinking_at(first));
        buf.rebuild(&rows, 40);
        assert!(!all_text(&buf).contains("first thought"));
        assert!(all_text(&buf).contains("second thought"));
        let second = buf
            .thinking_headers
            .iter()
            .find(|(_, _, block)| *block == 1)
            .unwrap()
            .0;
        assert!(buf.toggle_thinking_at(second));
        buf.rebuild(&rows, 40);
        assert!(!all_text(&buf).contains("second thought"));
    }

    #[test]
    fn streaming_and_completion_keep_the_chosen_thinking_state() {
        let mut history = history(&[writing(assistant(1, vec![thinking("initial")]))], "");
        let mut buf = HistoryList::default();
        let rebuild = |buf: &mut HistoryList, history: &Held| {
            buf.rebuild(&history.rows(), 80);
        };
        rebuild(&mut buf, &history);
        assert!(buf.toggle_thinking_at(0));
        rebuild(&mut buf, &history);
        let streamed = assistant(1, vec![thinking("initial continuation")]);
        history = history_with(&[], &streamed);
        rebuild(&mut buf, &history);
        assert!(all_text(&buf).contains("initial continuation"));
        assert!(buf.toggle_thinking_at(0));
        rebuild(&mut buf, &history);
        history = Held::of(&[assistant(1, vec![thinking("initial continuation")])]);
        rebuild(&mut buf, &history);
        assert!(!all_text(&buf).contains("initial"));
        assert!(buf.toggle_thinking_at(0));
        rebuild(&mut buf, &history);
        assert!(all_text(&buf).contains("initial continuation"));
    }

    #[test]
    fn cold_open_and_resize_only_decode_the_viewport_tail_from_loro() {
        let mut records = Vec::with_capacity(500);
        for i in 1..=500u128 {
            if i % 2 == 1 {
                records.push(user(
                    i,
                    "please analyze this module and explain how it works",
                ));
            } else {
                records.push(assistant(
                    i,
                    vec![
                        thinking("checking the structure and dependencies of the crate"),
                        json!({
                            "type": "text",
                            "text": "Here is the detailed analysis:\n\n- First item\n- Second item\n\n```rust\nfn example() {}\n```",
                        }),
                    ],
                ));
            }
        }
        let replica = Held::of(&records);
        let mut buf = HistoryList::default();
        // Cold open with a 30-line viewport: only the tail rows needed to fill
        // the viewport are decoded from Loro, leaving earlier rows untouched.
        buf.rebuild_viewport(&replica.rows(), 80, 30, None);
        assert!(
            buf.decoded_count() < 20,
            "cold open decoded {} rows instead of just the viewport tail",
            buf.decoded_count()
        );
        assert!(buf.first_loaded > 480);

        // Resize to 100 columns still only re-renders the loaded viewport window.
        buf.rebuild_viewport(&replica.rows(), 100, 30, None);
        assert!(buf.decoded_count() < 20);
    }

    #[test]
    /// An answer that is prose and nothing else keeps its rendered row across
    /// a clock tick, and when its text grows the finished thought before it is
    /// not drawn again — its cached lines stand, and only the text re-renders.
    fn a_clock_tick_keeps_prose_and_growth_reuses_finished_parts() {
        let thought = json!({ "type": "thinking", "text": "a thought" });
        let said = |text: &str| json!({ "type": "text", "text": text });
        let mut short = assistant(WRITING, vec![thought.clone(), said("words")]);
        short["state"] = json!("writing");
        let mut long = assistant(WRITING, vec![thought.clone(), said("words and then more")]);
        long["state"] = json!("writing");
        let mut buf = HistoryList::default();
        let rows = history_with(&[user(1, "hello")], &short);
        buf.rebuild(&rows.rows(), 80);
        buf.tick_clocks();
        let slot = buf.slots[1].as_ref().expect("the answer decoded");
        assert!(
            slot.rendered.is_some(),
            "prose still being written survives a clock tick"
        );
        let thought_lines = slot.parts[0].lines.clone();
        let text_lines = slot.parts[1].lines.clone();
        // The answer grows — the same move a streamed token makes, announced
        // the way the chat announces it, with a data dirty.
        buf.mark_dirty();
        let rows = history_with(&[user(1, "hello")], &long);
        buf.rebuild(&rows.rows(), 80);
        let slot = buf.slots[1].as_ref().expect("the answer decoded");
        assert!(
            Arc::ptr_eq(&thought_lines, &slot.parts[0].lines),
            "the finished thought's lines are reused, not drawn again"
        );
        assert!(
            !Arc::ptr_eq(&text_lines, &slot.parts[1].lines),
            "the grown text is drawn again"
        );
        assert!(all_text(&buf).contains("words and then more"));
    }

    /// The list drawn from `records` whole.
    fn drawn_from(buf: &mut HistoryList, records: &[Value]) {
        buf.rebuild(&Held::of(records).rows(), 80);
    }

    /// The move that names `changed` rows and moves no listing.
    fn named(changed: Vec<u64>) -> ConversationMove {
        ConversationMove::Rows(ride_std_types::view::RowsMove {
            listing: None,
            changed,
        })
    }

    /// A row the engine names is read again, settled or not: the engine's
    /// word is what says a row is read again.
    #[test]
    fn a_row_the_engine_names_is_read_again() {
        let mut buf = HistoryList::default();
        drawn_from(
            &mut buf,
            &[user(1, "alpha"), user(2, "bravo"), user(3, "charlie")],
        );
        assert!(all_text(&buf).contains("bravo"));

        buf.hear(named(vec![1]));
        drawn_from(
            &mut buf,
            &[user(1, "alpha"), user(2, "BRAVO"), user(3, "charlie")],
        );
        let text = all_text(&buf);
        assert!(text.contains("BRAVO"), "{text}");
        assert!(!text.contains("bravo"), "{text}");
    }

    /// A row the engine does not name keeps what it holds, changed or not:
    /// nothing here looks for a change of its own.
    #[test]
    fn a_row_the_engine_does_not_name_is_not_read_again() {
        let mut buf = HistoryList::default();
        drawn_from(
            &mut buf,
            &[user(1, "alpha"), user(2, "bravo"), user(3, "charlie")],
        );
        buf.hear(ConversationMove::Live);
        drawn_from(
            &mut buf,
            &[user(1, "ALPHA"), user(2, "bravo"), user(3, "charlie")],
        );
        let text = all_text(&buf);
        assert!(text.contains("alpha"), "{text}");
        assert!(!text.contains("ALPHA"), "{text}");
    }

    /// A whole move reads every row again: nothing held is worth keeping.
    #[test]
    fn a_whole_move_reads_every_row_again() {
        let mut buf = HistoryList::default();
        drawn_from(
            &mut buf,
            &[user(1, "alpha"), user(2, "bravo"), user(3, "charlie")],
        );
        buf.hear(ConversationMove::Whole);
        drawn_from(
            &mut buf,
            &[user(1, "ALPHA"), user(2, "bravo"), user(3, "CHARLIE")],
        );
        let text = all_text(&buf);
        assert!(text.contains("ALPHA"), "{text}");
        assert!(text.contains("CHARLIE"), "{text}");
        assert!(!text.contains("alpha"), "{text}");
    }

    /// Two moves before one rebuild name both their rows.
    #[test]
    fn two_moves_before_a_rebuild_name_both_rows() {
        let mut buf = HistoryList::default();
        drawn_from(
            &mut buf,
            &[
                user(1, "alpha"),
                user(2, "bravo"),
                user(3, "charlie"),
                user(4, "delta"),
            ],
        );
        buf.hear(named(vec![0]));
        buf.hear(named(vec![2]));
        drawn_from(
            &mut buf,
            &[
                user(1, "ALPHA"),
                user(2, "bravo"),
                user(3, "CHARLIE"),
                user(4, "delta"),
            ],
        );
        let text = all_text(&buf);
        assert!(text.contains("ALPHA"), "{text}");
        assert!(text.contains("CHARLIE"), "{text}");
        assert!(text.contains("bravo"), "{text}");
    }

    /// A clock tick between the move and the rebuild loses nothing: a name
    /// is spent by a read, and a tick reads nothing.
    #[test]
    fn a_clock_tick_before_the_rebuild_loses_no_named_row() {
        let mut louder = assistant(1, vec![tool_call()]);
        louder["prompt"]["content"][0]["input"]["command"] = json!("echo LOUDLY");
        let mut buf = HistoryList::default();
        drawn_from(
            &mut buf,
            &[assistant(1, vec![tool_call()]), user(2, "bravo")],
        );
        assert!(all_text(&buf).contains("echo hi"));

        buf.hear(named(vec![0]));
        buf.tick_clocks();
        drawn_from(&mut buf, &[louder.clone(), user(2, "bravo")]);
        assert!(all_text(&buf).contains("echo hi"));

        buf.mark_dirty();
        drawn_from(&mut buf, &[louder, user(2, "bravo")]);
        let text = all_text(&buf);
        assert!(text.contains("echo LOUDLY"), "{text}");
        assert!(!text.contains("echo hi"), "{text}");
    }

    /// A row named while it is out of the window is not forgotten: it is
    /// read when the window reaches it.
    #[test]
    fn a_row_named_out_of_the_window_is_read_when_it_comes_back() {
        let mut records: Vec<Value> = (1..=40u128).map(|at| user(at, "row")).collect();
        let mut buf = HistoryList::default();
        buf.rebuild_viewport(&Held::of(&records).rows(), 80, 4, None);
        assert!(buf.first_loaded > 1, "the window leaves older rows out");

        buf.hear(named(vec![0]));
        buf.rebuild_viewport(&Held::of(&records).rows(), 80, 4, None);
        records[0] = user(1, "THE FIRST ROW");
        buf.rebuild_viewport(&Held::of(&records).rows(), 80, 4, Some(0));
        let text = all_text(&buf);
        assert!(text.contains("THE FIRST ROW"), "{text}");
    }
}

/// What a file part reads as before a client opens it: its name and, when it
/// knows them, its bytes. The file itself waits for a client that downloads.
fn file_placeholder(part: &ride_std_types::view::FilePart) -> String {
    let name = part.name.as_str();
    match part.size {
        Some(bytes) => format!("[附件] {name} ({})", human_bytes(bytes)),
        None => format!("[附件] {name}"),
    }
}

/// How many bytes a file holds, as a person reads them.
fn human_bytes(bytes: u64) -> String {
    let mut size = bytes as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if size < 1024.0 || unit == "TB" {
            return if unit == "B" || size < 10.0 {
                format!("{size:.0} {unit}")
            } else {
                format!("{size:.1} {unit}")
            };
        }
        size /= 1024.0;
    }
    unreachable!()
}
