//! Synchronous frame compositing for `TuiAppHost`: always-visible host tab strip,
//! Layer 1 `CentralScreen`, `EmptyWorkspaceScreen`, and Layer 2 Page/Split/Modal + Overlays.

use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::Span;
use ratatui::widgets::{Block, Clear, Paragraph};
use ride_kernel::ConnectionState;
use unicode_width::UnicodeWidthStr;

use crate::engine::render::{apply_backdrop_scrim, paint_two_tone_card, row_lr_line as row_lr_bg};
use crate::engine::vnode::{self as h, render_vnode_interactive};
use crate::engine::widgets::text::fit_ellipsis;
use crate::engine::{
    BorderStyle, HostHitMap, Style as DomStyle, SurfaceTheme, SurfaceTone, TextSpan, Tone,
    paint_surface,
};
use crate::shell::{
    RouteSlot, ShellRects, SlotState, TabStripItem, TabStripProps, render_split_divider,
    render_tab_strip,
};

use super::TuiAppHost;

impl TuiAppHost {
    pub fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        let has_perm = !self.pending_permissions.is_empty();
        let is_layer1 = self.is_layer1_active();
        let has_modules = self.router.has_modules();
        let has_guest_modal = !is_layer1 && has_modules && !self.router.active_modals().is_empty();
        let rects = ShellRects::compute(area);

        if self.theme.canvas_forced {
            frame.render_widget(
                Block::default().style(Style::new().bg(self.theme.canvas_bg())),
                area,
            );
        }

        // Always render host top tab strip on row 0 (never hidden or scrimmed by guests).
        let tab_hover = if has_perm { None } else { self.mouse_pos };
        let conn_state = self.peer.current_connection_state();
        let tab_items: Vec<TabStripItem<'_>> = (0..self.router.tabs.len())
            .map(|idx| TabStripItem {
                label: self.router.tab_label(idx),
                active: !is_layer1 && self.router.active_tab == Some(idx),
                status: self.router.tab_status(idx),
            })
            .collect();
        let strip_props = TabStripProps {
            central_active: is_layer1,
            pending_count: self.pending_permissions.len(),
            tabs: &tab_items,
            split_active: !is_layer1 && self.router.split.is_some(),
            conn_state: &conn_state,
        };
        render_tab_strip(
            frame,
            rects.top_bar,
            &strip_props,
            &self.theme,
            (&mut self.top_bar_hits, tab_hover),
        );

        let content_hover = if has_perm {
            None
        } else {
            self.mouse_pos
                .filter(|&(x, y)| rects.content.contains((x, y).into()))
        };

        if self.draw_layer1_or_empty(frame, rects.content, &conn_state, has_perm) {
            self.toast.render(frame, area, &self.theme);
            render_pending_permission_modal(
                frame,
                area,
                &self.pending_permissions,
                &self.theme,
                &mut self.perm_hits,
                self.mouse_pos,
            );
            return;
        }

        let base_hover = if has_guest_modal { None } else { content_hover };
        let tick_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        self.fault_hits = HostHitMap::default();
        let mut cursor_target: Option<(u16, u16)> = None;
        if let Some(split) = self.router.split.clone() {
            let (left_r, divider, right_r) = ShellRects::split_panes(rects.content, split.left_pct);
            if let Some(left_slot) = self.router.keep_alive.get_mut(&split.left) {
                let lh = base_hover.filter(|&(x, y)| left_r.contains((x, y).into()));
                let fhits = (!split.focus_right).then_some(&mut self.fault_hits);
                let c = draw_slot(frame, left_slot, left_r, &self.theme, tick_ms, lh, fhits);
                if !split.focus_right {
                    cursor_target = c;
                }
            }
            let div_hovered = self.dragging_split_divider
                || base_hover.is_some_and(|(x, y)| divider.contains((x, y).into()));
            render_split_divider(frame, divider, split.focus_right, div_hovered, &self.theme);
            if let Some(right_slot) = self.router.keep_alive.get_mut(&split.right) {
                let rh = base_hover.filter(|&(x, y)| right_r.contains((x, y).into()));
                let fhits = split.focus_right.then_some(&mut self.fault_hits);
                let c = draw_slot(frame, right_slot, right_r, &self.theme, tick_ms, rh, fhits);
                if split.focus_right {
                    cursor_target = c;
                }
            }
        } else if let Some(page_id) = self.router.active_page_id().cloned()
            && let Some(slot) = self.router.keep_alive.get_mut(&page_id)
        {
            cursor_target = draw_slot(
                frame,
                slot,
                rects.content,
                &self.theme,
                tick_ms,
                base_hover,
                Some(&mut self.fault_hits),
            );
        }

        if has_guest_modal {
            cursor_target = self.draw_layer2_guest_modal(frame, rects, content_hover, tick_ms);
        }

        self.toast.render(frame, area, &self.theme);
        render_pending_permission_modal(
            frame,
            area,
            &self.pending_permissions,
            &self.theme,
            &mut self.perm_hits,
            self.mouse_pos,
        );

        if !has_perm && let Some((cx, cy)) = cursor_target {
            frame.set_cursor_position(Position::new(cx, cy));
        }
    }

    fn draw_layer1_or_empty(
        &mut self,
        frame: &mut Frame,
        content: Rect,
        conn_state: &ConnectionState,
        has_perm: bool,
    ) -> bool {
        if self.is_layer1_active() {
            self.fault_hits = HostHitMap::default();
            let prev_hover = self.central_screen.hover_pos();
            let gated_hover = if has_perm {
                None
            } else {
                self.mouse_pos.or(prev_hover)
            };
            self.central_screen.set_hover_pos(gated_hover);
            self.central_screen.render(frame, content, &self.theme);
            self.central_screen.set_hover_pos(prev_hover);
            return true;
        }
        if !self.router.has_modules() {
            self.fault_hits = HostHitMap::default();
            let count = match conn_state {
                ConnectionState::Connected { module_count, .. } => *module_count,
                _ => 0,
            };
            let prev_hover = self.empty_screen.hover_pos();
            let gated_hover = if has_perm {
                None
            } else {
                self.mouse_pos.or(prev_hover)
            };
            self.empty_screen.set_hover_pos(gated_hover);
            self.empty_screen
                .render(frame, content, self.peer.url(), count, &self.theme);
            self.empty_screen.set_hover_pos(prev_hover);
            return true;
        }
        false
    }

    fn draw_layer2_guest_modal(
        &mut self,
        frame: &mut Frame,
        rects: ShellRects,
        guest_modal_hover: Option<(u16, u16)>,
        tick_ms: u64,
    ) -> Option<(u16, u16)> {
        let tab = self.router.active_tab_mut()?;
        let modal = tab.modal_stack.last_mut()?;
        // Scrim ONLY rects.content so the host top tab strip remains unobstructed.
        apply_backdrop_scrim(frame.buffer_mut(), rects.content, &self.theme);
        let (header_inner, _) = paint_two_tone_card(
            frame.buffer_mut(),
            rects.modal_outer,
            1,
            self.theme.modal_bg,
            &self.theme,
        );
        if header_inner.width > 0 && header_inner.height > 0 {
            let hw = header_inner.width as usize;
            let close_hovered = guest_modal_hover
                .is_some_and(|(x, y)| rects.modal_close_rect().contains((x, y).into()));
            let close_bg = if close_hovered {
                self.theme.hover_bg_for(self.theme.card_header_bg)
            } else {
                self.theme.card_header_bg
            };
            let close_fg = self.theme.resolve_fg_hover(Tone::Muted, close_hovered);
            let title = row_lr_bg(
                vec![Span::styled(
                    fit_ellipsis(&modal.route.label, hw.saturating_sub(12)),
                    Style::new()
                        .fg(self.theme.fg_primary)
                        .bg(self.theme.card_header_bg)
                        .bold(),
                )],
                vec![Span::styled(
                    " Esc 关闭 ",
                    Style::new().fg(close_fg).bg(close_bg),
                )],
                hw,
                self.theme.card_header_bg,
            );
            frame.render_widget(
                Paragraph::new(title).style(Style::new().bg(self.theme.card_header_bg)),
                Rect::new(header_inner.x, header_inner.y, header_inner.width, 1),
            );
        }
        let mh = guest_modal_hover.filter(|&(x, y)| rects.modal_inner.contains((x, y).into()));
        draw_slot(
            frame,
            modal,
            rects.modal_inner,
            &self.theme,
            tick_ms,
            mh,
            Some(&mut self.fault_hits),
        )
    }
}

fn render_pending_permission_modal(
    frame: &mut Frame,
    area: Rect,
    pending: &[ride_kernel::PendingApprovalRequest],
    theme: &SurfaceTheme,
    hits: &mut HostHitMap,
    hover_pos: Option<(u16, u16)>,
) {
    *hits = HostHitMap::default();
    let Some(req) = pending.first() else {
        return;
    };
    if area.width < 28 || area.height < 10 {
        return;
    }
    apply_backdrop_scrim(frame.buffer_mut(), area, theme);
    let mw = area.width.saturating_sub(4).clamp(28, 78);
    let inner_w = mw.saturating_sub(4);
    let title = if pending.len() > 1 {
        format!("权限审批 (1/{})", pending.len())
    } else {
        "权限审批".to_string()
    };
    let desc = if !req.description.is_empty() {
        req.description.clone()
    } else {
        crate::screens::describe_permission_zh(&req.permission)
    };
    let mut lines = Vec::new();
    if !desc.is_empty() {
        lines.push(h::text(
            desc.clone(),
            DomStyle::col().fg(Tone::Warning).bold(),
        ));
    }
    lines.push(h::text(
        format!("模块: {}  ·  权限: {}", req.caller, req.permission),
        DomStyle::col().fg(Tone::Default),
    ));
    if let Some(detail) = &req.detail {
        lines.push(h::text(
            format!("操作: {detail}"),
            DomStyle::col().fg(Tone::Accent).bold(),
        ));
    }
    if !req.reason.is_empty() && req.reason != desc {
        lines.push(h::text(req.reason.clone(), DomStyle::col().fg(Tone::Muted)));
    }
    lines.push(h::text("", DomStyle::col()));
    let mk_btn = |id: &str, label: &str, tone: Tone| {
        use unicode_width::UnicodeWidthStr;
        h::rich_text(
            vec![crate::engine::TextSpan::styled(label, tone).bold()],
            DomStyle::row().w(label.width() as u16).h(1).with_id(id),
        )
    };
    if inner_w >= 70 {
        lines.push(h::row(
            DomStyle::row().h(1).gap(2),
            vec![
                mk_btn("perm:allow-once", "[1] 仅本次允许", Tone::Accent),
                mk_btn("perm:allow-always", "[2] 始终允许", Tone::Success),
                mk_btn("perm:deny-once", "[3/Esc] 拒绝", Tone::Warning),
                mk_btn("perm:deny-always", "[4] 始终拒绝", Tone::Error),
                mk_btn("perm:open-settings", "[5] 权限设置", Tone::Secondary),
            ],
        ));
    } else {
        lines.push(h::row(
            DomStyle::row().h(1).gap(2),
            vec![
                mk_btn("perm:allow-once", "[1] 仅本次允许", Tone::Accent),
                mk_btn("perm:allow-always", "[2] 始终允许", Tone::Success),
            ],
        ));
        lines.push(h::row(
            DomStyle::row().h(1).gap(2),
            vec![
                mk_btn("perm:deny-once", "[3/Esc] 拒绝", Tone::Warning),
                mk_btn("perm:deny-always", "[4] 始终拒绝", Tone::Error),
                mk_btn("perm:open-settings", "[5] 权限设置", Tone::Secondary),
            ],
        ));
    }
    let mh = (lines.len() as u16)
        .saturating_add(4)
        .max(10)
        .min(area.height.saturating_sub(2));
    let rect = Rect::new(
        area.x + (area.width.saturating_sub(mw)) / 2,
        area.y + (area.height.saturating_sub(mh)) / 2,
        mw,
        mh,
    );
    frame.render_widget(Clear, rect);
    let pane = h::col(
        DomStyle::col()
            .bg(SurfaceTone::Modal)
            .border(BorderStyle::Rounded)
            .border_tone(Tone::Warning)
            .border_title(title)
            .pad(1),
        lines,
    );
    render_vnode_interactive(frame, rect, theme, pane, hits, hover_pos);
    hits.modal = Some((rect, None, true));
}

fn draw_slot(
    frame: &mut Frame,
    slot: &mut RouteSlot,
    viewport: Rect,
    theme: &SurfaceTheme,
    tick_ms: u64,
    hover_pos: Option<(u16, u16)>,
    fault_hits: Option<&mut HostHitMap>,
) -> Option<(u16, u16)> {
    match &mut slot.state {
        SlotState::Running {
            wasm,
            layout,
            cursor,
            last_area,
            in_flight,
        } => {
            let mut dom = if in_flight.is_some() {
                match wasm.session.dom.try_lock() {
                    Ok(d) => d,
                    Err(_) => return None,
                }
            } else {
                match wasm.session.dom.lock() {
                    Ok(d) => d,
                    Err(_) => return None,
                }
            };
            if *last_area != viewport {
                *last_area = viewport;
            }
            dom.viewport = viewport;
            dom.theme = *theme;
            dom.hover_pos = hover_pos;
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
            let reload_lbl = "[R] 重新加载路由";
            let close_lbl = "[Alt+W] 关闭标签页";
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
                    h::row(
                        DomStyle::row().h(1).gap(3),
                        vec![
                            h::rich_text(
                                vec![TextSpan::styled(reload_lbl, Tone::Accent).bold()],
                                DomStyle::row()
                                    .w(reload_lbl.width() as u16)
                                    .h(1)
                                    .with_id("fault:reload"),
                            ),
                            h::rich_text(
                                vec![TextSpan::styled(close_lbl, Tone::Warning).bold()],
                                DomStyle::row()
                                    .w(close_lbl.width() as u16)
                                    .h(1)
                                    .with_id("fault:close"),
                            ),
                        ],
                    ),
                ],
            );
            let mut local_hits = HostHitMap::default();
            let hits_ref = fault_hits.unwrap_or(&mut local_hits);
            render_vnode_interactive(frame, viewport, theme, pane, hits_ref, hover_pos);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn pending_permission_modal_shows_all_five_buttons_detail_and_reason_at_80x24_and_64x24() {
        let pending = vec![ride_kernel::PendingApprovalRequest {
            request_id: "req-1".into(),
            caller: "ghcr.io/sheason2019/ride-std-ext-dispatch".into(),
            provider: "host/kernel".into(),
            permission: "kernel/host/fs".into(),
            description: String::new(),
            reason: "读取工作区文件以完成工具调用".into(),
            detail: Some("open src/main.rs".into()),
            call_chain: vec!["ghcr.io/sheason2019/ride-std-ext-dispatch".into()],
            channel: Some("kernel/host/fs".into()),
            created_at_ms: 1,
            expires_at_ms: 2,
        }];
        let theme = SurfaceTheme::dark(None);
        for (w, h) in [(80, 24), (64, 24)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            let mut hits = HostHitMap::default();
            terminal
                .draw(|frame| {
                    render_pending_permission_modal(
                        frame,
                        frame.area(),
                        &pending,
                        &theme,
                        &mut hits,
                        None,
                    );
                })
                .unwrap();
            let text = crate::screens::central_tests::buf_to_text(terminal.backend().buffer());
            assert!(text.contains("open src/main.rs"), "{w}x{h}:\n{text}");
            assert!(
                text.contains("读取工作区文件以完成工具调用"),
                "{w}x{h}:\n{text}"
            );
            assert!(text.contains("[5] 权限设置"), "{w}x{h}:\n{text}");
            let has_settings_hit = hits
                .targets
                .iter()
                .any(|(_, id)| id == "perm:open-settings");
            assert!(has_settings_hit, "{w}x{h}: missing perm:open-settings hit");
        }
    }
}
