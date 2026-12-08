//! Synchronous frame compositing for `TuiAppHost`: Layer 1 `DaemonScreen`,
//! `EmptyWorkspaceScreen`, Layer 2 Chrome + Page/Split/Modal + cleared Overlays.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::{Block, Borders, Clear};
use ride_client::ConnectionState;
use ride_tui_widgets::theme::{CODE_BLOCK_BG, RIDE_ORANGE, TEXT_FG};

use crate::runtime::{composite_into, place_cursor, render_error_pane};
use crate::shell::{
    RouteId, RouteSlot, ShellRects, SlotState, render_bottom_bar, render_split_divider,
    render_top_bar,
};

use super::TuiAppHost;

impl TuiAppHost {
    pub fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        if self.is_layer1_active() {
            self.daemon_screen.render(frame, area);
            self.toast.render(frame, area);
            return;
        }
        if !self.router.has_modules() {
            let count = match self.client.current_connection_state() {
                ConnectionState::Connected { module_count, .. } => module_count,
                _ => 0,
            };
            self.empty_screen
                .render(frame, area, self.client.url(), count);
            self.toast.render(frame, area);
            return;
        }

        let rects = ShellRects::compute(area);
        let pages = self.router.page_routes();
        render_top_bar(
            frame,
            rects.top_bar,
            &pages,
            self.router.active_page.as_ref(),
            self.router.split.is_some(),
        );

        let mut cursor_target: Option<(Rect, (u16, u16))> = None;
        if let Some(split) = &self.router.split {
            let (left_r, divider, right_r) = ShellRects::split_panes(rects.content, split.left_pct);
            if let Some(left_slot) = self.router.keep_alive.get(&split.left) {
                draw_slot(frame, left_slot, left_r);
                if !split.focus_right
                    && let Some(c) = left_slot.cursor()
                {
                    cursor_target = Some((left_r, c));
                }
            }
            render_split_divider(frame, divider, split.focus_right);
            if let Some(right_slot) = self.router.keep_alive.get(&split.right) {
                draw_slot(frame, right_slot, right_r);
                if split.focus_right
                    && let Some(c) = right_slot.cursor()
                {
                    cursor_target = Some((right_r, c));
                }
            }
        } else if let Some(page_id) = &self.router.active_page
            && let Some(slot) = self.router.keep_alive.get(page_id)
        {
            draw_slot(frame, slot, rects.content);
            if let Some(c) = slot.cursor() {
                cursor_target = Some((rects.content, c));
            }
        }

        if let Some(modal) = self.router.modal_stack.last() {
            frame.render_widget(Clear, rects.modal_outer);
            let block = Block::default()
                .title(format!(" {} · Esc close ", modal.route.label))
                .borders(Borders::ALL)
                .border_style(Style::new().fg(RIDE_ORANGE).bg(CODE_BLOCK_BG))
                .style(Style::new().bg(CODE_BLOCK_BG).fg(TEXT_FG));
            frame.render_widget(block, rects.modal_outer);
            draw_slot(frame, modal, rects.modal_inner);
            cursor_target = modal.cursor().map(|c| (rects.modal_inner, c));
        }

        let active_uri = self.router.focused_route_id().map(RouteId::canonical_path);
        render_bottom_bar(
            frame,
            rects.bottom_bar,
            &self.client.current_connection_state(),
            active_uri.as_deref(),
            self.router.active_capturing_text_input(),
            self.router.modal_stack.len(),
        );

        self.toast.render(frame, area);
        self.palette.render(frame, area);
        if let Some(dialog) = &self.confirm {
            dialog.render(frame, area);
        }

        if !self.palette.is_open()
            && self.confirm.is_none()
            && let Some((vp, c)) = cursor_target
        {
            place_cursor(frame, vp, Some(c));
        }
    }
}

fn draw_slot(frame: &mut Frame, slot: &RouteSlot, viewport: Rect) {
    match &slot.state {
        SlotState::Running { buffer, .. } => {
            composite_into(buffer, frame.buffer_mut(), viewport);
        }
        SlotState::Faulted { message } => {
            render_error_pane(frame, viewport, &slot.route.label, message);
        }
    }
}
