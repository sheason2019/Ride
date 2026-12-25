//! Synchronous frame compositing for `TuiAppHost`: Layer 1 `CentralScreen`,
//! `EmptyWorkspaceScreen`, Layer 2 Chrome + Page/Split/Borderless Modal + Overlays.

use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::Span;
use ratatui::widgets::{Block, Clear, Paragraph};
use ride_kernel::ConnectionState;

use crate::engine::render::{apply_backdrop_scrim, paint_two_tone_card, row_lr_line as row_lr_bg};
use crate::engine::vnode::{self as h, render_vnode};
use crate::engine::widgets::text::fit_ellipsis;
use crate::engine::{
    BorderStyle, Style as DomStyle, SurfaceTheme, SurfaceTone, Tone, paint_surface,
};
use crate::shell::{
    RouteId, RouteSlot, ShellRects, SlotState, render_bottom_bar, render_split_divider,
    render_top_bar,
};

use super::TuiAppHost;

impl TuiAppHost {
    pub fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        if self.is_layer1_active() {
            self.central_screen.render(frame, area, &self.theme);
            self.toast.render(frame, area, &self.theme);
            render_pending_permission_modal(frame, area, &self.pending_permissions, &self.theme);
            return;
        }
        if !self.router.has_modules() {
            let count = match self.peer.current_connection_state() {
                ConnectionState::Connected { module_count, .. } => module_count,
                _ => 0,
            };
            self.empty_screen
                .render(frame, area, self.peer.url(), count, &self.theme);
            self.toast.render(frame, area, &self.theme);
            render_pending_permission_modal(frame, area, &self.pending_permissions, &self.theme);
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

        let tick_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let mut cursor_target: Option<(u16, u16)> = None;
        if let Some(split) = self.router.split.clone() {
            let (left_r, divider, right_r) = ShellRects::split_panes(rects.content, split.left_pct);
            if let Some(left_slot) = self.router.keep_alive.get_mut(&split.left) {
                let c = draw_slot(frame, left_slot, left_r, &self.theme, tick_ms);
                if !split.focus_right {
                    cursor_target = c;
                }
            }
            render_split_divider(frame, divider, split.focus_right, &self.theme);
            if let Some(right_slot) = self.router.keep_alive.get_mut(&split.right) {
                let c = draw_slot(frame, right_slot, right_r, &self.theme, tick_ms);
                if split.focus_right {
                    cursor_target = c;
                }
            }
        } else if let Some(page_id) = self.router.active_page.clone()
            && let Some(slot) = self.router.keep_alive.get_mut(&page_id)
        {
            cursor_target = draw_slot(frame, slot, rects.content, &self.theme, tick_ms);
        }

        if show_chrome {
            let active_uri = self.router.focused_route_id().map(RouteId::canonical_path);
            render_bottom_bar(
                frame,
                rects.bottom_bar,
                &self.peer.current_connection_state(),
                active_uri.as_deref(),
                self.router.active_capturing_text_input(),
                self.router.modal_stack.len(),
                &self.theme,
            );
        }

        if let Some(modal) = self.router.modal_stack.last_mut() {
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
            cursor_target = draw_slot(frame, modal, rects.modal_inner, &self.theme, tick_ms);
        }

        self.toast.render(frame, area, &self.theme);
        self.palette.render(frame, area, &self.theme);
        render_pending_permission_modal(frame, area, &self.pending_permissions, &self.theme);

        if !self.palette.is_open()
            && self.pending_permissions.is_empty()
            && let Some((cx, cy)) = cursor_target
        {
            frame.set_cursor_position(Position::new(cx, cy));
        }
    }
}

fn render_pending_permission_modal(
    frame: &mut Frame,
    area: Rect,
    pending: &[ride_kernel::PendingApprovalRequest],
    theme: &SurfaceTheme,
) {
    let Some(req) = pending.first() else {
        return;
    };
    if area.width < 28 || area.height < 10 {
        return;
    }
    apply_backdrop_scrim(frame.buffer_mut(), area, theme);
    let mw = area.width.saturating_sub(8).clamp(28, 76);
    let mh = 13u16.min(area.height.saturating_sub(2));
    let rect = Rect::new(
        area.x + (area.width.saturating_sub(mw)) / 2,
        area.y + (area.height.saturating_sub(mh)) / 2,
        mw,
        mh,
    );
    frame.render_widget(Clear, rect);
    let title = if pending.len() > 1 {
        format!("权限审批 (1/{})", pending.len())
    } else {
        "权限审批".to_string()
    };
    let mut lines = vec![
        h::text(
            format!("调用方: {}", req.caller),
            DomStyle::col().fg(Tone::Default).bold(),
        ),
        h::text(
            format!("权限:   {}", req.permission),
            DomStyle::col().fg(Tone::Warning).bold(),
        ),
    ];
    if req.call_chain.len() > 1 {
        lines.push(h::text(
            format!("调用链: {}", req.call_chain.join(" → ")),
            DomStyle::col().fg(Tone::Muted),
        ));
    }
    if !req.description.is_empty() {
        lines.push(h::text(
            format!("说明:   {}", req.description),
            DomStyle::col().fg(Tone::Default),
        ));
    }
    if let Some(detail) = &req.detail {
        lines.push(h::text(
            format!("详情:   {detail}"),
            DomStyle::col().fg(Tone::Default),
        ));
    }
    lines.push(h::text("", DomStyle::col()));
    lines.push(h::text(
        "[1] 仅本次允许   [2] 始终允许   [3/Esc] 拒绝   [4] 始终拒绝",
        DomStyle::col().fg(Tone::Muted),
    ));
    let pane = h::col(
        DomStyle::col()
            .bg(SurfaceTone::Modal)
            .border(BorderStyle::Rounded)
            .border_tone(Tone::Warning)
            .border_title(title)
            .pad(1),
        lines,
    );
    render_vnode(frame, rect, theme, pane);
}

fn draw_slot(
    frame: &mut Frame,
    slot: &mut RouteSlot,
    viewport: Rect,
    theme: &SurfaceTheme,
    tick_ms: u64,
) -> Option<(u16, u16)> {
    match &mut slot.state {
        SlotState::Running {
            wasm,
            layout,
            cursor,
            last_area,
        } => {
            let Ok(mut dom) = wasm.session.dom.lock() else {
                return None;
            };
            if *last_area != viewport {
                *last_area = viewport;
            }
            dom.viewport = viewport;
            dom.theme = *theme;
            layout.layout_if_needed(&mut dom, viewport, theme);
            let out = paint_surface(
                &mut dom,
                layout,
                theme,
                frame.buffer_mut(),
                viewport,
                tick_ms,
            );
            *cursor = out.cursor;
            out.cursor
                .filter(|&(x, y)| viewport.contains((x, y).into()))
        }
        SlotState::Faulted { message } => {
            if viewport.width == 0 || viewport.height == 0 {
                return None;
            }
            frame.render_widget(Clear, viewport);
            let pane = h::col(
                DomStyle::col()
                    .bg(SurfaceTone::Elevated)
                    .border(BorderStyle::Rounded)
                    .border_tone(Tone::Error)
                    .border_title("模块隔离故障")
                    .pad(1),
                vec![
                    h::text(
                        format!("路由 `{}` 发生异常", slot.route.label),
                        DomStyle::col().fg(Tone::Error).bold(),
                    ),
                    h::text("", DomStyle::col()),
                    h::text(message.clone(), DomStyle::col().fg(Tone::Default)),
                    h::text("", DomStyle::col()),
                    h::text(
                        "[R] 重新加载路由   [Ctrl+K] 切换路由",
                        DomStyle::col().fg(Tone::Muted),
                    ),
                ],
            );
            render_vnode(frame, viewport, theme, pane);
            None
        }
    }
}
