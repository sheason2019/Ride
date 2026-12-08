//! Viewport-scoped lazy history cache (`O(viewport)` incremental rendering).

use std::collections::HashMap;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ride_tui_sdk::host_api;
use ride_tui_widgets::markdown::stream::StreamMarkdownCache;
use ride_tui_widgets::theme::{BG, MUTED_FG};
use serde_json::json;

use crate::model::{CLIENT_BUNDLE, CLIENT_MODULE, PromptView, StepMove};
use crate::row_render::{RenderedRow, render_prompt_row};

#[derive(Default)]
struct HistorySlot {
    view: Option<PromptView>,
    rendered: Option<RenderedRow>,
}

#[derive(Debug, Clone)]
pub struct VisibleToggle {
    pub screen_y: u16,
    pub key: String,
}

pub struct HistoryState {
    slots: Vec<HistorySlot>,
    open_activity: HashMap<String, bool>,
    stream_cache: StreamMarkdownCache,
    scroll_from_bottom: usize,
    toggle_rev: u64,
    visible_toggles: Vec<VisibleToggle>,
}

impl Default for HistoryState {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            open_activity: HashMap::new(),
            stream_cache: StreamMarkdownCache::default(),
            scroll_from_bottom: 0,
            toggle_rev: 1,
            visible_toggles: Vec::new(),
        }
    }
}

impl HistoryState {
    pub fn reset(&mut self, row_count: usize) {
        self.slots.clear();
        self.slots.resize_with(row_count, HistorySlot::default);
        self.stream_cache = StreamMarkdownCache::default();
        self.scroll_from_bottom = 0;
        self.visible_toggles.clear();
    }

    pub fn is_following_tail(&self) -> bool {
        self.scroll_from_bottom == 0
    }

    pub fn scroll_up(&mut self, lines: usize) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_add(lines);
    }

    pub fn scroll_down(&mut self, lines: usize) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(lines);
    }

    pub fn jump_to_bottom(&mut self) {
        self.scroll_from_bottom = 0;
    }

    pub fn apply_step(&mut self, row_count: usize, step: &StepMove) {
        match step {
            StepMove::Whole => self.reset(row_count),
            StepMove::Moved { data } => {
                self.slots.resize_with(row_count, HistorySlot::default);
                for &idx in &data.changed {
                    if let Some(slot) = self.slots.get_mut(idx) {
                        slot.view = None;
                        slot.rendered = None;
                    }
                }
                if let Some(idx) = data.listing
                    && let Some(slot) = self.slots.get_mut(idx)
                {
                    slot.view = None;
                    slot.rendered = None;
                }
            }
            StepMove::Live => {
                self.slots.resize_with(row_count, HistorySlot::default);
                if let Some(last) = self.slots.last_mut() {
                    last.view = None;
                    last.rendered = None;
                }
            }
        }
    }

    pub fn toggle_key(&mut self, key: &str) -> bool {
        let next = !self.open_activity.get(key).copied().unwrap_or(false);
        self.open_activity.insert(key.to_string(), next);
        self.toggle_rev = self.toggle_rev.wrapping_add(1);
        for slot in &mut self.slots {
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

    /// Renders ONLY visible viewport rows from tail backwards (`O(viewport)`).
    pub fn render_viewport(&mut self, buf: &mut Buffer, area: Rect, agent_id: Option<&str>) {
        self.visible_toggles.clear();
        if area.width == 0 || area.height == 0 {
            return;
        }
        if self.slots.is_empty() {
            let msg = if agent_id.is_some() {
                "Conversation ready. Type a prompt below and press Enter."
            } else {
                "No agent selected yet — start typing to launch one, or press F2 for Workspace."
            };
            buf.set_stringn(
                area.x + 2,
                area.y + area.height / 2,
                msg,
                area.width.saturating_sub(4) as usize,
                Style::new().fg(MUTED_FG).bg(BG),
            );
            return;
        }

        let target_lines = (area.height as usize).saturating_add(self.scroll_from_bottom);
        let mut collected_rows: Vec<(usize, RenderedRow)> = Vec::new();
        let mut total_collected = 0usize;

        let mut idx = self.slots.len();
        while idx > 0 && total_collected < target_lines {
            idx -= 1;
            if self.slots[idx].view.is_none()
                && let Some(aid) = agent_id
            {
                self.slots[idx].view = fetch_prompt_at(aid, idx);
            }
            let Some(view) = self.slots[idx].view.as_ref() else {
                continue;
            };
            let need_rebuild = match &self.slots[idx].rendered {
                Some(r) => r.width != area.width || r.toggle_rev != self.toggle_rev,
                None => true,
            };
            if need_rebuild {
                let rendered = render_prompt_row(
                    view,
                    area.width,
                    &self.open_activity,
                    &mut self.stream_cache,
                    self.toggle_rev,
                );
                self.slots[idx].rendered = Some(rendered);
            }
            if let Some(rendered) = self.slots[idx].rendered.clone() {
                total_collected = total_collected.saturating_add(rendered.lines.len());
                collected_rows.push((idx, rendered));
            }
        }

        // Flatten only the collected visible rows (<= viewport + scroll_from_bottom).
        let mut flat: Vec<(usize, usize, &Line<'static>)> = Vec::with_capacity(total_collected);
        for (row_idx, rendered) in collected_rows.iter().rev() {
            for (local_idx, line) in rendered.lines.iter().enumerate() {
                flat.push((*row_idx, local_idx, line));
            }
        }

        let total_flat = flat.len();
        let max_scroll = total_flat.saturating_sub(area.height as usize);
        if self.scroll_from_bottom > max_scroll {
            self.scroll_from_bottom = max_scroll;
        }
        let end = total_flat.saturating_sub(self.scroll_from_bottom);
        let start = end.saturating_sub(area.height as usize);
        let visible = &flat[start..end];
        let top_pad = (area.height as usize).saturating_sub(visible.len());

        for (offset, (row_idx, local_idx, line)) in visible.iter().enumerate() {
            let y = area.y + (top_pad + offset) as u16;
            buf.set_line(area.x, y, line, area.width);
            if let Some((_, rendered)) = collected_rows.iter().find(|(r, _)| r == row_idx)
                && let Some(toggle) = rendered.toggles.iter().find(|t| t.local_line == *local_idx)
            {
                self.visible_toggles.push(VisibleToggle {
                    screen_y: y,
                    key: toggle.key.clone(),
                });
            }
        }
    }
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
