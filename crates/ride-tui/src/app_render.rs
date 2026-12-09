//! Synchronous frame compositing for `TuiAppHost`: Layer 1 `DaemonScreen`,
//! `EmptyWorkspaceScreen`, Layer 2 Chrome + Page/Split/Borderless Modal + Overlays.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Span;
use ratatui::widgets::{Block, Paragraph};
use ride_client::ConnectionState;

use crate::runtime::{composite_into, place_cursor, render_error_pane};
use crate::screens::kit::{apply_backdrop_scrim, fit_ellipsis, paint_two_tone_card, row_lr_bg};
use crate::shell::{
    RouteId, RouteSlot, ShellRects, SlotState, render_bottom_bar, render_split_divider,
    render_top_bar,
};

use super::TuiAppHost;

impl TuiAppHost {
    pub fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        if self.is_layer1_active() {
            self.daemon_screen.render(frame, area, &self.theme);
            self.toast.render(frame, area, &self.theme);
            return;
        }
        if !self.router.has_modules() {
            let count = match self.client.current_connection_state() {
                ConnectionState::Connected { module_count, .. } => module_count,
                _ => 0,
            };
            self.empty_screen.render(
                frame,
                area,
                self.client.url(),
                count,
                &self.bundle_catalog.catalog,
                &self.theme,
            );
            self.toast.render(frame, area, &self.theme);
            return;
        }

        if self.theme.canvas_forced {
            frame.render_widget(
                Block::default().style(Style::new().bg(self.theme.canvas_bg())),
                area,
            );
        }
        let show_chrome = self.router.show_chrome();
        let rects = ShellRects::compute_for(area, show_chrome);
        if show_chrome {
            let pages = self.router.page_routes();
            render_top_bar(
                frame,
                rects.top_bar,
                &pages,
                self.router.active_page.as_ref(),
                self.router.split.is_some(),
                &self.theme,
            );
        }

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
            render_split_divider(frame, divider, split.focus_right, &self.theme);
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

        if show_chrome {
            let active_uri = self.router.focused_route_id().map(RouteId::canonical_path);
            render_bottom_bar(
                frame,
                rects.bottom_bar,
                &self.client.current_connection_state(),
                active_uri.as_deref(),
                self.router.active_capturing_text_input(),
                self.router.modal_stack.len(),
                &self.theme,
            );
        }

        if let Some(modal) = self.router.modal_stack.last() {
            apply_backdrop_scrim(frame.buffer_mut(), area, &self.theme);
            let (header_inner, _) = paint_two_tone_card(
                frame.buffer_mut(),
                rects.modal_outer,
                1,
                self.theme.modal_bg,
                &self.theme,
            );
            if header_inner.width > 0 && header_inner.height > 0 {
                let hw = header_inner.width as usize;
                let title = row_lr_bg(
                    vec![Span::styled(
                        fit_ellipsis(&modal.route.label, hw.saturating_sub(10)),
                        Style::new()
                            .fg(self.theme.fg_primary)
                            .bg(self.theme.card_header_bg)
                            .bold(),
                    )],
                    vec![Span::styled(
                        "Esc 关闭",
                        Style::new()
                            .fg(self.theme.fg_muted)
                            .bg(self.theme.card_header_bg),
                    )],
                    hw,
                    self.theme.card_header_bg,
                );
                frame.render_widget(
                    Paragraph::new(title).style(Style::new().bg(self.theme.card_header_bg)),
                    Rect::new(header_inner.x, header_inner.y, header_inner.width, 1),
                );
            }
            draw_slot(frame, modal, rects.modal_inner);
            cursor_target = modal.cursor().map(|c| (rects.modal_inner, c));
        }

        self.toast.render(frame, area, &self.theme);
        self.palette.render(frame, area, &self.theme);
        if let Some(dialog) = &self.confirm {
            dialog.render(frame, area, &self.theme);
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
