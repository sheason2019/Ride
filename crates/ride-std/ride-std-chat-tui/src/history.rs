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
use crate::model::{CLIENT_BUNDLE, CLIENT_MODULE, PromptStatus, PromptView, StepMove};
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
        self.clocks_only = false;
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
        self.clocks_only = false;
        match step {
            StepMove::Whole => {
                self.resize_slots(row_count);
                self.whole = true;
            }
            StepMove::Moved { data } => {
                self.resize_slots(row_count);
                for &idx in &data.changed {
                    self.changed.insert(idx);
                }
                if let Some(idx) = data.listing {
                    self.changed.insert(idx);
                }
                if row_count > 0 {
                    self.changed.insert(row_count - 1);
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
        if moved && self.changed.is_empty() && !self.whole {
            self.clocks_only = true;
        }
        moved
    }

    pub fn toggle_key(&mut self, key: &str) -> bool {
        let next = !self.open_activity.get(key).copied().unwrap_or(false);
        self.open_activity.insert(key.to_string(), next);
        self.clocks_only = false;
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
                area.y,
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
                let y = area.y + offset as u16;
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
        let clocks_only = std::mem::take(&mut self.clocks_only) && self.changed.is_empty();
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
        Some(existing) if existing.was_last != is_last || changed.contains(&index) => true,
        Some(_) if ctx.clocks_only => false,
        Some(_) => false,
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

pub(crate) fn fetch_prompt_at(agent_id: &str, index: usize) -> Option<PromptView> {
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
    use crate::model::{ChatPart, ContentPart, PromptRole, ThinkingPart, parse_rfc3339_ms};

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
        ride_tui_widgets::text::buffer_plain_text(buf, area)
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

    #[test]
    fn empty_state_and_short_transcript_render_from_top_row() {
        let mut h = HistoryState::default();
        let area = Rect::new(0, 0, 72, 12);
        let mut buf = Buffer::empty(area);
        let dark = WidgetTheme::DARK_DEFAULT;

        h.render_viewport_with(&mut buf, area, Some("a1"), &dark, None, 0, 0, &|_| None);
        let empty_text = buf_text(&buf, area);
        let empty_lines: Vec<&str> = empty_text.lines().collect();
        assert!(
            empty_lines[0].contains("会话已就绪"),
            "expected empty hint at row 0, got:\n{empty_text}"
        );

        let rows = [user_row("u0", "top aligned message")];
        h.reset(1);
        h.render_viewport_with(&mut buf, area, Some("a1"), &dark, None, 0, 0, &|i| {
            rows.get(i).cloned()
        });
        let short_text = buf_text(&buf, area);
        let short_lines: Vec<&str> = short_text.lines().collect();
        assert!(
            short_lines[0].contains("top aligned message"),
            "expected short transcript at row 0, got:\n{short_text}"
        );
    }

    #[test]
    fn whole_step_resizes_slots_and_prompt_view_json_contract_renders_all_roles() {
        let payloads = [
            json!({
                "id": "u0",
                "role": "User",
                "status": "Complete",
                "sender": { "label": "alice", "sent_at": "2026-12-09T06:00:00Z" },
                "images": [{ "url": "media/1.png", "width": 100, "height": 80 }],
                "parts": [{ "Content": { "text": "帮我查一下 main.rs", "image_sizes": [] } }]
            }),
            json!({
                "id": "a1",
                "role": "Assistant",
                "status": "Complete",
                "sender": null,
                "images": [],
                "parts": [
                    {
                        "Thinking": {
                            "text": "analyzing",
                            "started_at": "2026-12-09T06:00:01Z",
                            "ended_at": "2026-12-09T06:00:02Z",
                            "ended": true
                        }
                    },
                    {
                        "Tool": {
                            "call_id": "call_1",
                            "name": "bash",
                            "verb": "Run",
                            "summary": "cargo test",
                            "location": "crates/ride-tui",
                            "display_style": "Code",
                            "tail_preview": false,
                            "arguments": "{\"cmd\":\"cargo test\"}",
                            "media": [],
                            "output": "ok",
                            "stderr": null,
                            "exit_code": 0,
                            "status": "Succeeded",
                            "started_at": "2026-12-09T06:00:02Z",
                            "elapsed_ms": 120
                        }
                    },
                    { "Content": { "text": "## 结果\n已找到问题。", "image_sizes": [] } }
                ]
            }),
            json!({
                "id": "r2",
                "role": "Report",
                "status": "Complete",
                "sender": null,
                "images": [],
                "parts": [{ "Content": { "text": "子任务完成", "image_sizes": [] } }]
            }),
            json!({
                "id": "c3",
                "role": "Compaction",
                "status": "Complete",
                "sender": null,
                "images": [],
                "parts": [{ "Content": { "text": "已压缩上下文", "image_sizes": [] } }]
            }),
        ];
        let rows: Vec<PromptView> = payloads
            .iter()
            .map(|v| serde_json::from_value(v.clone()).expect("PromptView json contract"))
            .collect();

        let mut h = HistoryState::default();
        h.reset(0);
        // Simulate ConversationStep { step: StepMove::Whole, live: { row_count: 4 } }
        h.apply_step(rows.len(), &StepMove::Whole);

        let area = Rect::new(0, 0, 72, 20);
        let mut buf = Buffer::empty(area);
        let dark = WidgetTheme::DARK_DEFAULT;
        h.render_viewport_with(&mut buf, area, Some("agent-1"), &dark, None, 0, 0, &|i| {
            rows.get(i).cloned()
        });
        let text = buf_text(&buf, area);
        assert!(text.contains("帮我查一下 main.rs"), "{text}");
        assert!(text.contains("已找到问题。"), "{text}");
        assert!(text.contains("▸ 新进度汇报 子任务"), "{text}");
        assert!(text.contains("已压缩上下文"), "{text}");
        assert!(!text.contains("会话已就绪"), "{text}");
    }

    #[test]
    fn tick_clocks_before_or_after_apply_step_never_suppresses_thinking_completion_fetch() {
        let mut h = HistoryState::default();
        h.reset(2);

        let user = user_row("u0", "为什么一直显示思考中");
        let thinking_streaming = PromptView {
            id: "a1".into(),
            role: PromptRole::Assistant,
            status: PromptStatus::Streaming,
            sender: None,
            images: vec![],
            parts: vec![ChatPart::Thinking(ThinkingPart {
                text: "正在分析原因".into(),
                started_at: Some("2026-12-09T06:00:00Z".into()),
                ended_at: None,
                ended: false,
            })],
        };
        let completed_reply = PromptView {
            id: "a1".into(),
            role: PromptRole::Assistant,
            status: PromptStatus::Complete,
            sender: None,
            images: vec![],
            parts: vec![
                ChatPart::Thinking(ThinkingPart {
                    text: "正在分析原因".into(),
                    started_at: Some("2026-12-09T06:00:00Z".into()),
                    ended_at: Some("2026-12-09T06:00:02Z".into()),
                    ended: true,
                }),
                ChatPart::Content(ContentPart {
                    text: "思考已结束，这是完整回复内容。".into(),
                }),
            ],
        };

        let area = Rect::new(0, 0, 72, 16);
        let mut buf = Buffer::empty(area);
        let dark = WidgetTheme::DARK_DEFAULT;
        let t_start = parse_rfc3339_ms("2026-12-09T06:00:00Z").unwrap();

        // Frame 1: streaming thinking with live clock.
        let step1 = [user.clone(), thinking_streaming];
        h.render_viewport_with(
            &mut buf,
            area,
            Some("a"),
            &dark,
            None,
            100,
            t_start + 500,
            &|i| step1.get(i).cloned(),
        );
        assert!(h.has_live_clock());

        // Simulate idle 100ms tick setting `clocks_only = true` BEFORE stream step arrives,
        // AND another tick AFTER `apply_step` before the next `render_viewport_with`.
        assert!(h.tick_clocks());
        h.apply_step(
            2,
            &StepMove::Moved {
                data: crate::model::MovedData {
                    listing: None,
                    changed: vec![1],
                },
            },
        );
        assert!(h.tick_clocks());

        // Frame 2: with ZERO mouse clicks or key presses, render MUST fetch row 1 and exit thinking.
        let step2 = [user, completed_reply];
        h.render_viewport_with(
            &mut buf,
            area,
            Some("a"),
            &dark,
            None,
            200,
            t_start + 2_500,
            &|i| step2.get(i).cloned(),
        );
        let text = buf_text(&buf, area);
        assert!(text.contains("思考 · 2.0s"), "{text}");
        assert!(text.contains("思考已结束，这是完整回复内容。"), "{text}");
        assert!(!h.has_live_clock());
    }
}
