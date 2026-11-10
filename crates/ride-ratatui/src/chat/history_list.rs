use std::collections::HashMap;
use std::sync::Arc;

use crate::chat::compact_summary;
use crate::chat::control;
use crate::chat::help_card::{self, HelpCard};
use crate::chat::tool_card::ToolView;
use crate::chat::user_prompt;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_daemon::prompts::Replica;
use ride_daemon::view::{self, ChatPart, ChatRow};
use ride_kernel::{Role, ToolResult};
use ride_runtime::store::model::prompts;
use ride_runtime::{Prompt, State};

use crate::text::{
    CONTENT_PAD, LEAD, blank_line, body_width, lead_span, with_edge, with_lead, wrapped,
};
use crate::theme::{BG, ERROR_FG};

const MSG_GAP: usize = 1;

/// The row of the help card the client shows on its own.
/// The help card's key in the row order: a place no record can hold.
pub(crate) const HELP_ROW: usize = usize::MAX - 1;

/// What the chat shows, in order: the history, the answer being written as
/// its last record, then the help card.
pub struct Rows<'a> {
    pub replica: Option<&'a Replica>,
    pub help: Option<&'a HelpCard>,
}

#[derive(Clone, Default)]
struct RenderedRow {
    lines: Arc<[Line<'static>]>,
    /// Each thinking header's line offset and content block index.
    thinking_headers: Arc<[(usize, usize)]>,
    /// Each tool header's line offset and content block index.
    tool_headers: Arc<[(usize, usize)]>,
}

impl From<Vec<Line<'static>>> for RenderedRow {
    fn from(lines: Vec<Line<'static>>) -> Self {
        Self {
            lines: lines.into(),
            thinking_headers: Arc::default(),
            tool_headers: Arc::default(),
        }
    }
}

impl From<crate::component::CompiledTui> for RenderedRow {
    fn from(compiled: crate::component::CompiledTui) -> Self {
        Self {
            lines: compiled.lines.into(),
            thinking_headers: compiled.thinking_headers.into(),
            tool_headers: compiled.tool_headers.into(),
        }
    }
}

/// One record slot in the Loro conversation document, with its decoded record,
/// tool results, and rendered lines kept statefully across frames.
struct PlaceSlot {
    record: prompts::Model,
    results: Vec<ToolResult>,
    /// Whether this record is an Assistant/User/Notice/Control/Compaction row
    /// rather than a standalone `ToolResult` record.
    is_row: bool,
    /// Whether this record was rendered as the tail of the conversation.
    was_last: bool,
    rendered: Option<RenderedRow>,
}

impl PlaceSlot {
    /// Whether this slot's record and all of its tool calls have settled, so
    /// subsequent frames do not need to re-read its Loro container unless a
    /// new tool result record was just appended right after it.
    fn is_settled(&self) -> bool {
        if !self.is_row {
            return self.record.state != State::Writing
                && self.results.iter().all(|r| r.ended_at.is_some());
        }
        self.record.state != State::Writing
            && self.results.iter().all(|r| r.ended_at.is_some())
            && view::record_calls(&self.record).len() <= self.results.len()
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
    doc_view: Option<ride_runtime::Conversation>,
    /// Ordered visible rows in `first_loaded..total` with their line ranges and rendered buffers:
    /// keyed by the row's place in the document's order, which only ever
    /// grows or loses its tail — a key stays the row's while it lives.
    ordered: Vec<(usize, std::ops::Range<usize>, RenderedRow)>,
    total_lines: usize,
    pub dirty: bool,
    width: usize,
    gap: usize,
    is_story: bool,
    cached_help: Option<(HelpCard, RenderedRow)>,
    /// Which thoughts the reader unfolded, by the row and block they stand at.
    thinking_overrides: HashMap<(usize, usize), bool>,
    thinking_headers: Vec<(usize, usize, usize)>,
    /// The same for the cards of tool calls.
    tool_overrides: HashMap<(usize, usize), bool>,
    tool_headers: Vec<(usize, usize, usize)>,
    /// Declarative `RatatuiModule` registry for custom row and part rendering.
    registry: crate::component::RatatuiRegistry,
}

impl Default for HistoryList {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            first_loaded: 0,
            extra_above: 0,
            doc_view: None,
            ordered: Vec::new(),
            total_lines: 0,
            dirty: true,
            width: 0,
            gap: MSG_GAP,
            is_story: false,
            cached_help: None,
            thinking_overrides: HashMap::new(),
            thinking_headers: Vec::new(),
            tool_overrides: HashMap::new(),
            tool_headers: Vec::new(),
            registry: crate::component::RatatuiRegistry::new(),
        }
    }
}

impl HistoryList {
    /// Registers a declarative [`crate::component::RatatuiModule`] into this list.
    pub fn register_module(&mut self, module: impl crate::component::RatatuiModule) {
        self.registry.register(module);
        for slot in self.slots.iter_mut().flatten() {
            slot.rendered = None;
        }
        self.dirty = true;
    }

    /// Render mode is part of the cache identity.
    pub fn set_story(&mut self, is_story: bool) {
        if self.is_story != is_story {
            self.is_story = is_story;
            for slot in self.slots.iter_mut().flatten() {
                slot.rendered = None;
            }
            self.dirty = true;
        }
    }

    /// Requests that at least `lines` of older history above the current window
    /// be loaded on the next rebuild if `first_loaded > 0`.
    pub fn ensure_above(&mut self, lines: usize) -> bool {
        if self.first_loaded == 0 {
            return false;
        }
        self.extra_above = self.extra_above.max(lines);
        self.dirty = true;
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
        self.dirty = true;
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
        self.dirty = true;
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
            }
            self.cached_help = None;
            self.width = width;
        }
        let replica = rows.replica;
        let same_doc = matches!(
            (&self.doc_view, replica),
            (Some(prev), Some(curr)) if prev.shares_document(curr.view())
        );
        let total = replica.map(|replica| replica.row_len()).unwrap_or(0);
        if !same_doc {
            self.slots.clear();
            self.slots.resize_with(total, || None);
            self.first_loaded = total;
            self.doc_view = replica.map(|r| r.view().clone());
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

        if let Some(replica) = replica
            && total > 0
        {
            let is_story = self.is_story;
            let sizes = HashMap::new();
            let kinds = HashMap::new();
            let avatars = HashMap::new();
            let folds = Folds {
                thinking: &self.thinking_overrides,
                tool: &self.tool_overrides,
                registry: &self.registry,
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
                        replica,
                        idx,
                        total,
                        width,
                        is_story,
                        &sizes,
                        &kinds,
                        &avatars,
                        &folds,
                    );
                    if lines > 0 {
                        gathered += lines + gap;
                    }
                }
                self.first_loaded = idx;
            } else {
                // Refresh any unsettled or newly appended slots in `first_loaded..total`,
                // and re-render any slot in `first_loaded..total` whose `rendered` was
                // cleared (e.g. by resize or fold toggle).
                for idx in self.first_loaded..total {
                    ensure_slot_rendered(
                        &mut self.slots,
                        replica,
                        idx,
                        total,
                        width,
                        is_story,
                        &sizes,
                        &kinds,
                        &avatars,
                        &folds,
                    );
                }
            }

            // Step 2: If an anchor_row is given (or `extra_above > 0`), walk backwards
            // from `first_loaded` until `anchor_row` is found and `extra_above` lines
            // above `first_loaded` (or above `anchor_row`) are materialized.
            let mut need_anchor = anchor_row.is_some_and(|row| {
                self.slots
                    .get(row)
                    .is_none_or(|s| s.as_ref().is_none_or(|slot| !slot.is_row))
            });
            let mut extra = self.extra_above;
            self.extra_above = 0;

            // Also ensure that when following (or when the loaded window is shorter than
            // `viewport_height + 8`), we pull in older rows if any exist.
            let current_window_lines: usize = self.slots[self.first_loaded..total]
                .iter()
                .flatten()
                .filter(|s| s.is_row)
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
                    replica,
                    idx,
                    total,
                    width,
                    is_story,
                    &sizes,
                    &kinds,
                    &avatars,
                    &folds,
                );
                if let Some(Some(slot)) = self.slots.get(idx)
                    && slot.is_row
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

        let gap = self.gap;
        for (offset, slot) in self
            .slots
            .get(self.first_loaded..total)
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(i, slot)| slot.as_ref().map(|slot| (i, slot)))
        {
            if !slot.is_row {
                continue;
            }
            let Some(rendered) = &slot.rendered else {
                continue;
            };
            push_rendered(
                &mut self.ordered,
                &mut self.total_lines,
                &mut self.thinking_headers,
                &mut self.tool_headers,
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
                &mut self.thinking_headers,
                &mut self.tool_headers,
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

#[allow(clippy::too_many_arguments)]
fn ensure_slot_rendered(
    slots: &mut [Option<PlaceSlot>],
    replica: &Replica,
    index: usize,
    total: usize,
    width: usize,
    is_story: bool,
    sizes: &HashMap<String, ride_daemon::media::MediaStat>,
    kinds: &HashMap<String, &'static str>,
    avatars: &HashMap<String, String>,
    folds: &Folds<'_>,
) -> usize {
    let last = index + 1 == total;
    let next_unsettled = index + 1 < total
        && slots
            .get(index + 1)
            .and_then(|s| s.as_ref())
            .is_none_or(|s| !s.is_settled());
    let need_decode = match &slots[index] {
        None => true,
        Some(slot) => !slot.is_settled() || last || next_unsettled,
    };
    if need_decode {
        let Some((record, _)) = replica.row_at(index) else {
            return 0;
        };
        let is_row = !matches!(
            &record.prompt,
            Prompt::Provider(prompt) if prompt.role == Role::ToolResult
        );
        let results = if is_row {
            replica.results_at(index)
        } else {
            Vec::new()
        };
        match &mut slots[index] {
            Some(slot) => {
                if slot.record != record || slot.results != results {
                    slot.record = record;
                    slot.results = results;
                    slot.is_row = is_row;
                    slot.rendered = None;
                }
            }
            None => {
                slots[index] = Some(PlaceSlot {
                    record,
                    results,
                    is_row,
                    was_last: last,
                    rendered: None,
                });
            }
        }
    }
    let Some(slot) = slots[index].as_mut() else {
        return 0;
    };
    if !slot.is_row {
        return 0;
    }
    let live_clock = slot.record.state == State::Writing
        || (last && slot.results.iter().any(|r| r.ended_at.is_none()));
    if slot.rendered.is_none() || slot.was_last != last || live_clock {
        let row_answers = view::answers(slot.results.iter());
        let row = view::row(
            &slot.record,
            &row_answers,
            index,
            total,
            sizes,
            kinds,
            avatars,
        );
        let prompt = (row.role == "user").then(|| {
            row.parts
                .iter()
                .filter_map(|part| part.text.clone())
                .collect::<Vec<_>>()
                .join("\n")
        });
        slot.rendered = Some(row_lines(
            &row,
            index,
            width,
            is_story,
            prompt.as_deref(),
            folds,
        ));
        slot.was_last = last;
    }
    slot.rendered.as_ref().map_or(0, |r| r.lines.len())
}

fn push_rendered(
    ordered: &mut Vec<(usize, std::ops::Range<usize>, RenderedRow)>,
    total_lines: &mut usize,
    thinking_headers: &mut Vec<(usize, usize, usize)>,
    tool_headers: &mut Vec<(usize, usize, usize)>,
    key: usize,
    rendered: RenderedRow,
    gap: usize,
) {
    if rendered.lines.is_empty() {
        return;
    }
    let start = *total_lines;
    let end = start + rendered.lines.len() + gap;
    thinking_headers.extend(
        rendered
            .thinking_headers
            .iter()
            .map(|&(line, block)| (start + line, key, block)),
    );
    tool_headers.extend(
        rendered
            .tool_headers
            .iter()
            .map(|&(line, block)| (start + line, key, block)),
    );
    ordered.push((key, start..end, rendered));
    *total_lines = end;
}

/// Which of a row's blocks are unfolded, as this list decided them.
struct Folds<'a> {
    thinking: &'a HashMap<(usize, usize), bool>,
    tool: &'a HashMap<(usize, usize), bool>,
    registry: &'a crate::component::RatatuiRegistry,
}

impl Folds<'_> {
    /// Whether the block at `id`/`block` is unfolded: a block nobody turned
    /// over is folded, and each one is turned on its own.
    fn is_open(&self, row: usize, block: usize, thinking: bool) -> bool {
        let overrides = if thinking { self.thinking } else { self.tool };
        overrides.get(&(row, block)).copied().unwrap_or(false)
    }
}

/// One row's lines, as the view model shapes it: its text, its thinking, a
/// card for each tool call, its questions and its notices.
fn row_lines(
    row: &ChatRow,
    key: usize,
    width: usize,
    is_story: bool,
    user_text: Option<&str>,
    folds: &Folds<'_>,
) -> RenderedRow {
    if let Some(node) = folds.registry.render_row(row) {
        return crate::component::compile(&node, width).into();
    }
    match row.role.as_str() {
        "compaction" => {
            let text = row
                .parts
                .iter()
                .filter_map(|part| part.text.as_deref())
                .collect::<Vec<_>>()
                .join("\n");
            compact_summary::lines(&text, width, !row.live && !row.cut).into()
        }
        "notice" => {
            let part = row.parts.first();
            let text = match part.and_then(|part| part.notice.as_deref()) {
                Some("interrupted") => "interrupted".to_string(),
                _ => part
                    .and_then(|part| part.text.as_deref())
                    .unwrap_or_default()
                    .to_string(),
            };
            notice_lines(&text, width)
        }
        "control" => row
            .parts
            .first()
            .and_then(|part| part.action.as_deref())
            .map_or_else(RenderedRow::default, |action| {
                control::lines_of(action, width).into()
            }),
        "report" => {
            let text = row
                .parts
                .iter()
                .filter_map(|part| part.text.as_deref())
                .collect::<Vec<_>>()
                .join("\n");
            let label = row
                .sender
                .as_ref()
                .map(|sender| sender.label.as_str())
                .unwrap_or_default();
            notice_lines(&format!("{label} reported new progress: {text}"), width)
        }
        "user" => {
            let body = user_text.unwrap_or_default();
            let chrome = if is_story {
                None
            } else {
                row.sender.as_ref().map(user_prompt::info_chrome_label)
            };
            let mut lines = user_prompt::lines(body.trim(), chrome, width);
            for _ in &row.images {
                lines.push(placeholder("[image]"));
            }
            lines.into()
        }
        _ => answer_lines(row, key, width, is_story, folds),
    }
}

/// An answer, written or being written: its parts, separated by a blank line.
fn answer_lines(
    row: &ChatRow,
    key: usize,
    width: usize,
    is_story: bool,
    folds: &Folds<'_>,
) -> RenderedRow {
    let mut out_lines = Vec::new();
    let mut thinking_headers = Vec::new();
    let mut tool_headers = Vec::new();
    let mut first = true;
    let mut marked_reply = false;
    for part in &row.parts {
        let block_idx = part.block.unwrap_or(0) as usize;
        let is_thinking = part.kind == "thinking";
        let opened = folds.is_open(key, block_idx, is_thinking);
        if let Some(node) = folds
            .registry
            .render_part(part, row.live, opened)
            .or_else(|| {
                (part.kind == "tui")
                    .then(|| part.text.as_deref())
                    .flatten()
                    .and_then(|json| serde_json::from_str::<crate::component::TuiNode>(json).ok())
            })
        {
            let compiled = crate::component::compile(&node, width);
            if compiled.lines.is_empty() {
                continue;
            }
            if !first {
                out_lines.push(blank_line(width));
            }
            first = false;
            let base = out_lines.len();
            thinking_headers.extend(
                compiled
                    .thinking_headers
                    .into_iter()
                    .map(|(line, b)| (base + line, b)),
            );
            tool_headers.extend(
                compiled
                    .tool_headers
                    .into_iter()
                    .map(|(line, b)| (base + line, b)),
            );
            out_lines.extend(compiled.lines);
            continue;
        }
        let lines: Vec<Line<'static>> = match part.kind.as_str() {
            "markdown" => {
                let has_text = part
                    .text
                    .as_deref()
                    .is_some_and(|text| !text.trim().is_empty());
                let is_lead = has_text && !marked_reply;
                if has_text {
                    marked_reply = true;
                }
                markdown_lines(part, width, is_story, is_lead)
            }
            "say" => say_lines(part, row.live, width),
            "thinking" => crate::chat::thinking_block::lines(part, width, opened, row.live),
            "tool" => tool_lines(part, key, width, folds),
            "ask" => ask_lines(part, width),
            "image" => vec![placeholder("[image]")],
            "file" => vec![placeholder(&file_placeholder(part))],
            "video" => vec![placeholder("▶ video")],
            _ => Vec::new(),
        };
        if lines.is_empty() {
            continue;
        }
        if !first {
            out_lines.push(blank_line(width));
        }
        first = false;
        if part.kind == "thinking" {
            thinking_headers.push((out_lines.len(), part.block.unwrap_or_default() as usize));
        }
        if part.kind == "tool" {
            tool_headers.push((out_lines.len(), part.block.unwrap_or_default() as usize));
        }
        out_lines.extend(lines);
    }
    RenderedRow {
        lines: out_lines.into(),
        thinking_headers: thinking_headers.into(),
        tool_headers: tool_headers.into(),
    }
}

/// A reply's prose at the body's lead; its first line opens on a hollow
/// circle, the mark of an answer.
fn markdown_lines(part: &ChatPart, width: usize, is_story: bool, lead: bool) -> Vec<Line<'static>> {
    let text = part.text.as_deref().unwrap_or_default();
    let indent = CONTENT_PAD + LEAD;
    let mut lines = if is_story {
        let theme = crate::theme::MarkdownTheme {
            text_fg: crate::theme::MUTED_FG,
            ..crate::theme::MD_NORMAL
        };
        crate::markdown::render_lines_at(text, width, theme, indent)
    } else {
        crate::markdown::render_lines_at(text, width, crate::theme::MD_NORMAL, indent)
    };
    lines.retain(|line| !line.spans.is_empty());
    if lines.is_empty() {
        lines.push(Line::from(""));
        return lines;
    }
    if lead {
        // The first line's pad opens on the circle instead: the mark of a
        // reply, in the arrow's column, the same width the pad had.
        if let Some(first) = lines.first_mut() {
            if let Some(span) = first.spans.first_mut() {
                if span.content.trim().is_empty() && span.content.len() == indent {
                    *span = lead_span(Some(("●", Style::new().fg(crate::theme::TEXT_FG))), BG);
                }
            }
        }
    }
    lines
}

/// A speech: its name, then its body; the cursor stays while it is written.
fn say_lines(part: &ChatPart, live: bool, width: usize) -> Vec<Line<'static>> {
    let name = part.name.as_deref().unwrap_or_default();
    let body = part.text.as_deref().unwrap_or_default();
    crate::chat::character_dialogue::say_lines(name, body, live && part.streaming, width)
}

/// A tool call, as the view shaped it: what it was, what it said, and what
/// came back — a header that folds, and the account behind it.
fn tool_lines(part: &ChatPart, key: usize, width: usize, folds: &Folds<'_>) -> Vec<Line<'static>> {
    let open = folds.is_open(key, part.block.unwrap_or(0) as usize, false);
    ToolView::from(part).lines(width, open)
}

/// A call's questions where the call stands.
fn ask_lines(part: &ChatPart, width: usize) -> Vec<Line<'static>> {
    let body = Style::new()
        .fg(crate::theme::TOOL_FG)
        .bg(crate::theme::TOOL_OK_BG);
    let muted = Style::new()
        .fg(crate::theme::MUTED_FG)
        .bg(crate::theme::TOOL_OK_BG);
    let chosen = Style::new()
        .fg(crate::theme::TEXT_FG)
        .bg(crate::theme::TOOL_OK_BG);
    let inner = width.saturating_sub(CONTENT_PAD).max(1);
    let mut out = Vec::new();
    for (at, question) in part.questions.iter().flatten().enumerate() {
        if at > 0 {
            out.push(Line::from(Span::styled(" ".repeat(width.max(1)), body)));
        }
        out.extend(with_edge(wrapped(&question.question, inner, body, 0), body));
        let given: Vec<&str> = part
            .answers
            .iter()
            .flatten()
            .filter(|row| row.index == at)
            .flat_map(|row| row.answers.iter().map(String::as_str))
            .collect();
        if part.outcome.is_none() {
            for option in &question.options {
                out.extend(with_edge(
                    wrapped(&format!("· {}", option.label), inner, body, 0),
                    body,
                ));
            }
        } else if given.is_empty() {
            let mark = if part.outcome.as_deref() == Some("cancelled") {
                "✗ cancelled"
            } else {
                "· skipped"
            };
            out.extend(with_edge(wrapped(mark, inner, muted, 0), muted));
        } else {
            for answer in given {
                out.extend(with_edge(
                    wrapped(&format!("✓ {answer}"), inner, chosen, 0),
                    chosen,
                ));
                if let Some(option) = question
                    .options
                    .iter()
                    .find(|option| option.label == answer)
                    && !option.description.is_empty()
                {
                    out.extend(with_edge(
                        wrapped(&option.description, inner.saturating_sub(2), muted, 0),
                        muted,
                    ));
                }
            }
        }
    }
    out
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
    use chrono::{DateTime, Utc};
    use ride_kernel::ContentBlock;
    use ride_runtime::store::model::prompts;
    use uuid::Uuid;

    /// A stable test id: uuid order follows the number.
    pub fn uid(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    pub fn record(n: u128, prompt: Prompt) -> prompts::Model {
        prompts::Model {
            id: uid(n),
            parent_id: None,
            created_at: DateTime::<Utc>::from_timestamp_millis(0).unwrap(),
            sender: None,
            prompt,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: Default::default(),
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    pub fn text(text: &str) -> Vec<ContentBlock> {
        vec![ContentBlock::Text { text: text.into() }]
    }

    pub fn user(n: u128, said: &str) -> prompts::Model {
        record(n, provider(Role::User, text(said)))
    }

    pub fn assistant(n: u128, content: Vec<ContentBlock>) -> prompts::Model {
        record(n, provider(Role::Assistant, content))
    }

    pub fn provider(role: Role, content: Vec<ContentBlock>) -> Prompt {
        Prompt::Provider(ride_kernel::Prompt { role, content })
    }

    /// `record`, still being written.
    pub fn writing(mut record: prompts::Model) -> prompts::Model {
        record.state = State::Writing;
        record
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use ride_kernel::{ContentBlock, ToolCall};
    use ride_runtime::store::model::prompts;
    use ride_runtime::{Notice, Sender, SenderInfo};

    /// The id of the answer being written.
    const WRITING: u128 = 99;

    fn history(records: &[prompts::Model], answer: &str) -> Replica {
        if answer.is_empty() {
            return ride_daemon::prompts::history_of(records);
        }
        let writing = with_answer(assistant(WRITING, vec![]), answer);
        history_with(records, &writing)
    }

    /// The history of `records` with `writing` as the answer being written:
    /// the record is in the document as it starts, and its draft is what
    /// streams into it.
    fn history_with(records: &[prompts::Model], writing: &prompts::Model) -> Replica {
        let mut all = records.to_vec();
        all.push(writing.clone());
        ride_daemon::prompts::history_of(&all)
    }

    /// The answer being written, with `answer` its words so far.
    fn with_answer(mut record: prompts::Model, answer: &str) -> prompts::Model {
        if let Prompt::Provider(prompt) = &mut record.prompt {
            prompt.content.push(ContentBlock::Text {
                text: answer.into(),
            });
        }
        record
    }

    fn build(records: &[prompts::Model], answer: &str) -> HistoryList {
        let mut buf = HistoryList::default();
        buf.rebuild(
            &Rows {
                replica: Some(&history(records, answer)),
                help: None,
            },
            80,
        );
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
        prompt.sender = Some(SenderInfo::now(Sender::Client {
            connect_id: "771dd5c9".into(),
            machine: "mq7f3a@c1".into(),
        }));
        let buf = build(&[prompt], "");
        assert!(!all_text(&buf).contains("771dd5c9"));
    }

    #[test]
    fn the_answer_being_written_follows_the_history() {
        let buf = build(&[user(1, "hi")], "partial");
        assert_eq!(buf.row_ids(), vec![0, 1]);
        assert!(all_text(&buf).contains("partial"));
    }

    #[test]
    fn tool_call_joins_its_result_row() {
        let call = assistant(
            1,
            vec![ContentBlock::ToolCall(ToolCall {
                id: "toolu_1".into(),
                name: "bash".into(),
                input: serde_json::json!({ "command": "echo hi" }),
            })],
        );
        let outcome = ride_daemon::tools::BashOutcome {
            exit_code: 0,
            stdout: "hi\n".into(),
            stderr: String::new(),
            cut: false,
        };
        let result = record(
            2,
            provider(
                Role::ToolResult,
                vec![ContentBlock::ToolResult(ToolResult {
                    tool_use_id: "toolu_1".into(),
                    name: "bash".into(),
                    content: text(&serde_json::to_string(&outcome).unwrap()),
                    is_error: false,
                    ..Default::default()
                })],
            ),
        );
        let buf = build(&[call, result], "");
        assert_eq!(buf.row_ids(), vec![0], "the result renders in the card");
        let text = all_text(&buf);
        assert!(text.contains("echo hi"), "tool title renders: {text}");
    }

    #[test]
    fn a_result_that_has_not_answered_is_still_its_call_card() {
        let call = assistant(
            1,
            vec![ContentBlock::ToolCall(ToolCall {
                id: "toolu_1".into(),
                name: "bash".into(),
                input: serde_json::json!({ "command": "echo hi" }),
            })],
        );
        let mut result = record(
            2,
            provider(
                Role::ToolResult,
                vec![ContentBlock::ToolResult(ToolResult {
                    tool_use_id: "toolu_1".into(),
                    name: "bash".into(),
                    content: text("printed so far"),
                    is_error: false,
                    ..Default::default()
                })],
            ),
        );
        result.state = State::Writing;
        let buf = build(&[call, result], "");
        assert_eq!(
            buf.row_ids(),
            vec![0],
            "a running call is drawn once, in its own card"
        );
    }

    #[test]
    fn a_tool_card_folds_to_its_header_and_opens_on_its_own() {
        let call = assistant(
            1,
            vec![ContentBlock::ToolCall(ToolCall {
                id: "toolu_1".into(),
                name: "bash".into(),
                input: serde_json::json!({ "command": "echo hi" }),
            })],
        );
        let outcome = ride_daemon::tools::BashOutcome {
            exit_code: 0,
            stdout: "done\n".into(),
            stderr: String::new(),
            cut: false,
        };
        let result = record(
            2,
            provider(
                Role::ToolResult,
                vec![ContentBlock::ToolResult(ToolResult {
                    tool_use_id: "toolu_1".into(),
                    name: "bash".into(),
                    content: text(&serde_json::to_string(&outcome).unwrap()),
                    is_error: false,
                    ..Default::default()
                })],
            ),
        );
        let records = [call, result];
        let history = history(&records, "");
        let rows = Rows {
            replica: Some(&history),
            help: None,
        };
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
            Prompt::Notice(Notice::Failed {
                message: "provider down".into(),
            }),
        );
        let buf = build(&[failed], "");
        assert!(all_text(&buf).contains("provider down"));
    }

    /// A notice stands where the conversation's words stand: the block's
    /// edge and the lead, with the mark on the lead saying it is a notice.
    #[test]
    fn a_notice_takes_the_body_front_and_opens_on_a_mark() {
        let buf = build(&[record(1, Prompt::Notice(Notice::Interrupted))], "");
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

    #[test]
    fn a_streaming_answer_rerenders_every_rebuild() {
        let records = vec![user(1, "hi")];
        let mut history = history(&records, "hel");
        let mut buf = HistoryList::default();
        buf.rebuild(
            &Rows {
                replica: Some(&history),
                help: None,
            },
            80,
        );
        let first = buf.total_lines();

        let grown = with_answer(
            assistant(WRITING, vec![]),
            "hello more text that wraps across the eighty column viewport width for sure yes it does",
        );
        history = history_with(&records, &grown);
        buf.rebuild(
            &Rows {
                replica: Some(&history),
                help: None,
            },
            80,
        );
        assert!(
            buf.total_lines() > first,
            "the streamed answer must grow the buffer, not replay the first frame"
        );
    }

    #[test]
    fn cache_survives_rebuild_with_same_width() {
        let records = [user(1, "hello"), assistant(2, text("world"))];
        let history = history(&records, "");
        let rows = Rows {
            replica: Some(&history),
            help: None,
        };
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

    fn thinking(text: &str) -> ContentBlock {
        ContentBlock::Thinking(ride_kernel::Thinking {
            text: text.into(),
            signature: None,
        })
    }

    #[test]
    fn thinking_toggles_independently_across_cached_rebuilds_and_resize() {
        let records = [assistant(
            1,
            vec![thinking("first thought"), thinking("second thought")],
        )];
        let history = history(&records, "");
        let rows = Rows {
            replica: Some(&history),
            help: None,
        };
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
        let rebuild = |buf: &mut HistoryList, history: &Replica| {
            buf.rebuild(
                &Rows {
                    replica: Some(history),
                    help: None,
                },
                80,
            );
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
        history = ride_daemon::prompts::history_of(&[assistant(
            1,
            vec![thinking("initial continuation")],
        )]);
        rebuild(&mut buf, &history);
        assert!(!all_text(&buf).contains("initial"));
        assert!(buf.toggle_thinking_at(0));
        rebuild(&mut buf, &history);
        assert!(all_text(&buf).contains("initial continuation"));
    }

    /// A user's message carries no sender on any screen, story or not: the
    /// machine it came from is the agent's to read, in the #[info] line.
    /// The story chrome still drops around it.
    #[test]
    fn story_mode_drops_sender_chrome_and_invalidates_cached_agent_rows() {
        let mut prompt = user(1, "hello");
        prompt.sender = Some(SenderInfo::now(Sender::Client {
            connect_id: "sender123".into(),
            machine: "mq7f3a@c1".into(),
        }));
        let records = [prompt, assistant(2, text("<say name='Sophy'>Hi</say>"))];
        let mut buf = build(&records, "");
        assert!(!all_text(&buf).contains("sender123"));
        let history = history(&records, "");
        let rows = Rows {
            replica: Some(&history),
            help: None,
        };
        buf.set_story(true);
        buf.rebuild(&rows, 80);
        assert!(!all_text(&buf).contains("sender123"));
        assert!(all_text(&buf).contains("Sophy") && all_text(&buf).contains("Hi"));
        buf.set_story(false);
        buf.rebuild(&rows, 80);
        assert!(!all_text(&buf).contains("sender123"));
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
                        ContentBlock::Text {
                            text: "Here is the detailed analysis:\n\n- First item\n- Second item\n\n```rust\nfn example() {}\n```"
                                .into(),
                        },
                    ],
                ));
            }
        }
        let replica = ride_daemon::prompts::history_of(&records);
        let mut buf = HistoryList::default();
        // Cold open with a 30-line viewport: only the tail rows needed to fill
        // the viewport are decoded from Loro, leaving earlier rows untouched.
        buf.rebuild_viewport(
            &Rows {
                replica: Some(&replica),
                help: None,
            },
            80,
            30,
            None,
        );
        assert!(
            buf.decoded_count() < 20,
            "cold open decoded {} rows instead of just the viewport tail",
            buf.decoded_count()
        );
        assert!(buf.first_loaded > 480);

        // Resize to 100 columns still only re-renders the loaded viewport window.
        buf.rebuild_viewport(
            &Rows {
                replica: Some(&replica),
                help: None,
            },
            100,
            30,
            None,
        );
        assert!(buf.decoded_count() < 20);
    }
}

/// What a file part reads as before a client opens it: its name and, when it
/// knows them, its bytes. The file itself waits for a client that downloads.
fn file_placeholder(part: &ChatPart) -> String {
    let name = part.name.as_deref().unwrap_or_default();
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
