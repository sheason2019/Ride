//! Viewport-scoped lazy history state with `ChatScroll` anchoring & per-part cache.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ride_tui_sdk::host_api;
use ride_tui_widgets::text::blank_line_bg;
use ride_tui_widgets::theme::WidgetTheme;
use serde_json::json;

use crate::chat_scroll::ChatScroll;
use crate::help_card::{self, HelpCard};
use crate::model::{CLIENT_BUNDLE, CLIENT_MODULE, PromptStatus, PromptView, StepMove, now_utc_ms};
use crate::row_render::{
    CachedPart, RenderCtx, RenderedRow, part_has_live_clock, render_prompt_row,
};

const HELP_ROW_KEY: usize = usize::MAX - 1;
const MSG_GAP: usize = 1;

#[derive(Default)]
struct PlaceSlot {
    view: Option<PromptView>,
    was_last: bool,
    rendered: Option<RenderedRow>,
    parts: Vec<CachedPart>,
}

impl PlaceSlot {
    fn has_live_clock(&self) -> bool {
        let Some(view) = &self.view else {
            return false;
        };
        let streaming = view.status == PromptStatus::Streaming;
        view.parts.iter().any(|p| part_has_live_clock(p, streaming))
    }

    fn is_row(&self) -> bool {
        self.view.is_some()
    }

    fn update_view(&mut self, view: Option<PromptView>) {
        if self.view != view {
            self.view = view;
            self.rendered = None;
        }
    }

    fn render_into(&mut self, is_last: bool, ctx: &RenderCtx<'_>) -> usize {
        let Some(row) = self.view.as_ref() else {
            return 0;
        };
        if self.rendered.is_none() || self.was_last != is_last {
            let mut parts = std::mem::take(&mut self.parts);
            self.rendered = Some(render_prompt_row(row, ctx, &mut parts));
            self.parts = parts;
            self.was_last = is_last;
        }
        self.rendered.as_ref().map_or(0, |r| r.lines.len())
    }
}

#[derive(Debug, Clone)]
pub struct VisibleToggle {
    pub screen_y: u16,
    pub key: String,
}

#[derive(Default)]
pub struct HistoryState {
    slots: Vec<Option<PlaceSlot>>,
    first_loaded: usize,
    extra_above: usize,
    changed: BTreeSet<usize>,
    whole: bool,
    clocks_only: bool,
    open_activity: HashMap<String, bool>,
    scroll: ChatScroll,
    ordered: Vec<(usize, Range<usize>, RenderedRow)>,
    total_lines: usize,
    width: usize,
    cached_help: Option<(HelpCard, u16, WidgetTheme, RenderedRow)>,
    visible_toggles: Vec<VisibleToggle>,
}

impl HistoryState {
    pub fn reset(&mut self, row_count: usize) {
        self.slots.clear();
        self.slots.resize_with(row_count, || None);
        self.first_loaded = row_count;
        self.extra_above = 0;
        self.changed.clear();
        self.whole = false;
        self.clocks_only = false;
        self.ordered.clear();
        self.total_lines = 0;
        self.scroll.stick_to_bottom();
        self.visible_toggles.clear();
    }

    pub fn invalidate_theme(&mut self) {
        for slot in self.slots.iter_mut().flatten() {
            slot.rendered = None;
            slot.parts.clear();
        }
        self.cached_help = None;
    }

    pub fn is_following_tail(&self) -> bool {
        self.scroll.is_following()
    }

    pub fn jump_to_bottom(&mut self) {
        self.scroll.stick_to_bottom();
    }

    pub fn scroll_up(&mut self, lines: usize, viewport_height: usize) {
        let ranges = self.ordered_ranges();
        let at_newest = true;
        self.scroll.scroll(
            lines as i32,
            self.total_lines,
            viewport_height,
            &ranges,
            at_newest,
        );
        if self.scroll.top_line() < 4 && self.first_loaded > 0 {
            self.extra_above = self.extra_above.max(lines.saturating_add(12));
        }
    }

    pub fn scroll_down(&mut self, lines: usize, viewport_height: usize) {
        let ranges = self.ordered_ranges();
        self.scroll.scroll(
            -(lines as i32),
            self.total_lines,
            viewport_height,
            &ranges,
            true,
        );
    }

    pub fn apply_step(&mut self, row_count: usize, step: &StepMove) {
        match step {
            StepMove::Whole => self.whole = true,
            StepMove::Moved { data } => {
                self.resize_slots(row_count);
                for &idx in &data.changed {
                    self.changed.insert(idx);
                }
                if let Some(idx) = data.listing {
                    self.changed.insert(idx);
                }
            }
            StepMove::Live => {
                self.resize_slots(row_count);
                if row_count > 0 {
                    self.changed.insert(row_count - 1);
                }
            }
        }
    }

    pub fn has_live_clock(&self) -> bool {
        self.ordered
            .iter()
            .filter_map(|(row_idx, _, _)| self.slots.get(*row_idx)?.as_ref())
            .any(PlaceSlot::has_live_clock)
    }

    pub fn tick_clocks(&mut self) -> bool {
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
        }
        moved
    }

    pub fn toggle_key(&mut self, key: &str) -> bool {
        let next = !self.open_activity.get(key).copied().unwrap_or(false);
        self.open_activity.insert(key.to_string(), next);
        for slot in self.slots.iter_mut().flatten() {
            if let Some(rendered) = &slot.rendered
                && rendered.toggles.iter().any(|t| t.key == key)
            {
                slot.rendered = None;
            }
        }
        next
    }

    pub fn toggle_at_y(&mut self, y: u16) -> Option<bool> {
        let key = self
            .visible_toggles
            .iter()
            .find(|t| t.screen_y == y)
            .map(|t| t.key.clone())?;
        Some(self.toggle_key(&key))
    }

    pub fn toggle_latest_visible(&mut self) -> Option<bool> {
        let key = self.visible_toggles.last().map(|t| t.key.clone())?;
        Some(self.toggle_key(&key))
    }

    pub fn render_viewport(
        &mut self,
        buf: &mut Buffer,
        area: Rect,
        agent_id: Option<&str>,
        theme: &WidgetTheme,
        help: Option<&HelpCard>,
        tick_ms: u64,
    ) {
        self.render_viewport_with(
            buf,
            area,
            agent_id,
            theme,
            help,
            tick_ms,
            now_utc_ms(),
            &|idx| agent_id.and_then(|aid| fetch_prompt_at(aid, idx)),
        );
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "viewport render takes target buffer, frame state, and lazy fetch closure"
    )]
    pub(crate) fn render_viewport_with(
        &mut self,
        buf: &mut Buffer,
        area: Rect,
        agent_id: Option<&str>,
        theme: &WidgetTheme,
        help: Option<&HelpCard>,
        tick_ms: u64,
        now_ms: i64,
        fetch: &dyn Fn(usize) -> Option<PromptView>,
    ) {
        self.visible_toggles.clear();
        if area.width == 0 || area.height == 0 {
            return;
        }
        self.fill_background(buf, area, theme);

        if self.slots.is_empty() && help.is_none() {
            let msg = if agent_id.is_some() {
                "会话已就绪，请在下方输入消息并按 Enter 发送。"
            } else {
                "尚未选择会话 — 直接输入消息即可新建，空输入按 ← 打开工作区。"
            };
            buf.set_stringn(
                area.x + 2,
                area.y + area.height / 2,
                msg,
                area.width.saturating_sub(4) as usize,
                Style::new().fg(theme.muted).bg(theme.bg),
            );
            return;
        }

        self.rebuild_viewport(
            area.width,
            area.height as usize,
            theme,
            help,
            tick_ms,
            now_ms,
            fetch,
        );
        let ranges = self.ordered_ranges();
        self.scroll
            .recompute_top_line(self.total_lines, area.height as usize, &ranges);

        let start = self.scroll.top_line();
        let end = (start + area.height as usize).min(self.total_lines);
        let visible_len = end.saturating_sub(start);
        let top_pad = (area.height as usize).saturating_sub(visible_len);
        let blank = blank_line_bg(area.width as usize, theme.bg);

        let start_idx = self.ordered.partition_point(|(_, r, _)| r.end <= start);
        for (_, range, rendered) in &self.ordered[start_idx..] {
            if range.start >= end {
                break;
            }
            let row_from = start.max(range.start);
            let row_to = end.min(range.end);
            for abs_line in row_from..row_to {
                let offset = abs_line - start;
                let local_idx = abs_line - range.start;
                let line = rendered.lines.get(local_idx).unwrap_or(&blank);
                let y = area.y + (top_pad + offset) as u16;
                buf.set_line(area.x, y, line, area.width);
                if let Some(toggle) = rendered.toggles.iter().find(|t| t.local_line == local_idx) {
                    self.visible_toggles.push(VisibleToggle {
                        screen_y: y,
                        key: toggle.key.clone(),
                    });
                }
            }
        }
    }

    fn fill_background(&self, buf: &mut Buffer, area: Rect, theme: &WidgetTheme) {
        let blank = " ".repeat(area.width as usize);
        let bg = Style::new().bg(theme.bg);
        for dy in 0..area.height {
            buf.set_stringn(area.x, area.y + dy, &blank, area.width as usize, bg);
        }
    }

    fn resize_slots(&mut self, total: usize) {
        if total < self.slots.len() {
            self.slots.truncate(total);
            self.first_loaded = self.first_loaded.min(total);
        } else if total > self.slots.len() {
            self.slots.resize_with(total, || None);
        }
    }

    fn ordered_ranges(&self) -> Vec<(usize, Range<usize>)> {
        self.ordered
            .iter()
            .map(|(id, r, _)| (*id, r.clone()))
            .collect()
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "viewport rebuild takes layout bounds, clock state, and lazy fetch closure"
    )]
    fn rebuild_viewport(
        &mut self,
        width: u16,
        viewport_height: usize,
        theme: &WidgetTheme,
        help: Option<&HelpCard>,
        tick_ms: u64,
        now_ms: i64,
        fetch: &dyn Fn(usize) -> Option<PromptView>,
    ) {
        let w = width as usize;
        if self.width != w {
            self.invalidate_theme();
            self.width = w;
        }
        if std::mem::take(&mut self.whole) {
            let total = self.slots.len();
            self.slots.clear();
            self.slots.resize_with(total, || None);
            self.first_loaded = total;
            self.changed.clear();
        }

        let total = self.slots.len();
        let clocks_only = std::mem::take(&mut self.clocks_only);
        let anchor_row = self.scroll.top_row_id();
        if anchor_row.is_none() && self.extra_above == 0 {
            self.first_loaded = total;
        }

        let ctx = RenderCtx {
            width,
            theme,
            open_activity: &self.open_activity,
            tick_ms,
            now_ms,
            clocks_only,
        };

        if total > 0 {
            let target_tail = viewport_height
                .saturating_add(16)
                .saturating_add(self.extra_above);
            if self.first_loaded == total {
                let mut gathered = 0usize;
                let mut idx = total;
                while idx > 0 && gathered < target_tail {
                    idx -= 1;
                    let len = ensure_slot_rendered(
                        &mut self.slots,
                        fetch,
                        idx,
                        total,
                        &ctx,
                        &mut self.changed,
                    );
                    if len > 0 {
                        gathered += len + MSG_GAP;
                    }
                }
                self.first_loaded = idx;
            } else {
                for idx in (self.first_loaded..total).rev() {
                    ensure_slot_rendered(
                        &mut self.slots,
                        fetch,
                        idx,
                        total,
                        &ctx,
                        &mut self.changed,
                    );
                }
            }

            let mut need_anchor = anchor_row.is_some_and(|r| {
                self.slots
                    .get(r)
                    .is_none_or(|s| s.as_ref().is_none_or(|slot| !slot.is_row()))
            });
            let mut extra = std::mem::take(&mut self.extra_above);
            while self.first_loaded > 0 && (need_anchor || extra > 0) {
                self.first_loaded -= 1;
                let idx = self.first_loaded;
                let len = ensure_slot_rendered(
                    &mut self.slots,
                    fetch,
                    idx,
                    total,
                    &ctx,
                    &mut self.changed,
                );
                if let Some(Some(slot)) = self.slots.get(idx)
                    && slot.is_row()
                {
                    if Some(idx) == anchor_row {
                        need_anchor = false;
                    }
                    if !need_anchor && len > 0 {
                        extra = extra.saturating_sub(len + MSG_GAP);
                    }
                }
            }
        }

        self.ordered.clear();
        self.total_lines = 0;
        for (offset, slot) in self
            .slots
            .get(self.first_loaded..total)
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(i, s)| s.as_ref().map(|slot| (i, slot)))
        {
            if !slot.is_row() {
                continue;
            }
            let Some(rendered) = &slot.rendered else {
                continue;
            };
            push_rendered_row(
                &mut self.ordered,
                &mut self.total_lines,
                self.first_loaded + offset,
                rendered.clone(),
            );
        }

        if let Some(card) = help {
            let rendered = match &self.cached_help {
                Some((c, cw, ct, r)) if c == card && *cw == width && ct == theme => r.clone(),
                _ => {
                    let lines = help_card::lines(card, w, theme);
                    let r = RenderedRow {
                        lines: lines.into(),
                        toggles: Vec::new(),
                    };
                    self.cached_help = Some((card.clone(), width, *theme, r.clone()));
                    r
                }
            };
            push_rendered_row(
                &mut self.ordered,
                &mut self.total_lines,
                HELP_ROW_KEY,
                rendered,
            );
        }
    }
}

fn push_rendered_row(
    ordered: &mut Vec<(usize, Range<usize>, RenderedRow)>,
    total_lines: &mut usize,
    row_key: usize,
    rendered: RenderedRow,
) {
    if rendered.lines.is_empty() {
        return;
    }
    if !ordered.is_empty() {
        *total_lines += MSG_GAP;
    }
    let start = *total_lines;
    let end = start + rendered.lines.len();
    *total_lines = end;
    ordered.push((row_key, start..end, rendered));
}

fn ensure_slot_rendered(
    slots: &mut [Option<PlaceSlot>],
    fetch: &dyn Fn(usize) -> Option<PromptView>,
    index: usize,
    total: usize,
    ctx: &RenderCtx<'_>,
    changed: &mut BTreeSet<usize>,
) -> usize {
    let is_last = index + 1 == total;
    let should_fetch = match &slots[index] {
        None => true,
        Some(_) if ctx.clocks_only => false,
        Some(existing) => is_last || existing.was_last != is_last || changed.contains(&index),
    };
    if should_fetch {
        changed.remove(&index);
        let fetched = fetch(index);
        match slots[index].as_mut() {
            Some(existing) => existing.update_view(fetched),
            None => {
                slots[index] = Some(PlaceSlot {
                    view: fetched,
                    was_last: is_last,
                    rendered: None,
                    parts: Vec::new(),
                });
            }
        }
    }
    slots[index]
        .as_mut()
        .map_or(0, |slot| slot.render_into(is_last, ctx))
}

fn fetch_prompt_at(agent_id: &str, index: usize) -> Option<PromptView> {
    let payload = json!({
        "op": "prompt_at",
        "agent_id": agent_id,
        "index": index,
    });
    host_api::rpc_call_json::<_, Option<PromptView>>(
        CLIENT_BUNDLE,
        CLIENT_MODULE,
        "kernel::module_rpc",
        &payload,
    )
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ChatPart, ContentPart, PromptRole, ThinkingPart};

    fn user_row(id: &str, text: &str) -> PromptView {
        PromptView {
            id: id.into(),
            role: PromptRole::User,
            status: PromptStatus::Complete,
            sender: None,
            images: vec![],
            parts: vec![ChatPart::Content(ContentPart { text: text.into() })],
        }
    }

    fn thinking_row(id: &str, text: &str) -> PromptView {
        PromptView {
            id: id.into(),
            role: PromptRole::Assistant,
            status: PromptStatus::Complete,
            sender: None,
            images: vec![],
            parts: vec![
                ChatPart::Thinking(ThinkingPart {
                    text: text.into(),
                    started_at: None,
                    ended_at: None,
                    ended: true,
                }),
                ChatPart::Content(ContentPart {
                    text: "final answer".into(),
                }),
            ],
        }
    }

    fn buf_text(buf: &Buffer, area: Rect) -> String {
        use unicode_width::UnicodeWidthStr;
        (area.y..area.y + area.height)
            .map(|y| {
                let mut row = String::new();
                let mut x = area.x;
                while x < area.x + area.width {
                    let sym = buf[(x, y)].symbol();
                    row.push_str(sym);
                    x += sym.width().max(1) as u16;
                }
                row
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn viewport_anchoring_and_toggle_hit_testing_keep_top_line_steady() {
        let rows = [
            user_row("u0", "first prompt"),
            thinking_row(
                "a1",
                "deep thought line1\ndeep thought line2\ndeep thought line3",
            ),
            user_row("u2", "second prompt"),
            user_row("u3", "third prompt"),
            user_row("u4", "fourth prompt"),
        ];
        let mut h = HistoryState::default();
        h.reset(rows.len());
        let area = Rect::new(0, 0, 50, 5);
        let mut buf = Buffer::empty(area);
        let dark = WidgetTheme::DARK_DEFAULT;
        h.render_viewport_with(&mut buf, area, Some("a"), &dark, None, 0, 0, &|i| {
            rows.get(i).cloned()
        });

        // Scroll up to reveal row a1 (thinking header), verify clicking its screen_y toggles it!
        h.scroll_up(5, 5);
        h.render_viewport_with(&mut buf, area, Some("a"), &dark, None, 0, 0, &|i| {
            rows.get(i).cloned()
        });
        let toggle_y = h
            .visible_toggles
            .iter()
            .find(|t| t.key == "a1:t:0")
            .map(|t| t.screen_y)
            .expect("thinking toggle visible");
        assert!(h.toggle_at_y(toggle_y).unwrap());

        h.render_viewport_with(&mut buf, area, Some("a"), &dark, None, 0, 0, &|i| {
            rows.get(i).cloned()
        });
        let text = buf_text(&buf, area);
        assert!(text.contains("▾ 思考"), "{text}");
    }
}
