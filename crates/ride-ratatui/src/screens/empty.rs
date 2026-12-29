//! Layer 2 fallback screen when connected to a central with 0 TUI modules,
//! rendered declaratively via `crate::engine`.

use std::cell::{Cell, RefCell};

use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

use crate::engine::{
    HostHitMap, HostMouseHit, Style, SurfaceTheme, SurfaceTone, TextSpan, Tone, vnode as h,
};

use super::meta_ui::{blank_row, card_dims, line_row, rail_span, two_tone_page_vnode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmptyAction {
    None,
    OpenCentralScreen,
    Quit,
}

#[derive(Debug, Default)]
pub struct EmptyWorkspaceScreen {
    hit_map: RefCell<HostHitMap>,
    hover_pos: Cell<Option<(u16, u16)>>,
}

impl EmptyWorkspaceScreen {
    pub fn hover_pos(&self) -> Option<(u16, u16)> {
        self.hover_pos.get()
    }

    pub fn set_hover_pos(&self, pos: Option<(u16, u16)>) {
        self.hover_pos.set(pos);
    }

    pub fn handle_key(&self, key: KeyEvent) -> EmptyAction {
        match key.code {
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char('b' | 'B' | 'd' | 'D') => {
                EmptyAction::OpenCentralScreen
            }
            KeyCode::Char('q' | 'Q') => EmptyAction::Quit,
            _ => EmptyAction::None,
        }
    }

    pub fn handle_mouse(&self, mouse: MouseEvent) -> EmptyAction {
        self.hover_pos.set(Some((mouse.column, mouse.row)));
        if !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
            return EmptyAction::None;
        }
        match self.hit_map.borrow().hit_test(mouse.column, mouse.row) {
            HostMouseHit::Target(id) if id == "empty:back" || id == "keybar:↵/Esc/Ctrl+D" => {
                EmptyAction::OpenCentralScreen
            }
            HostMouseHit::Target(id) if id == "empty:quit" || id == "keybar:q" => EmptyAction::Quit,
            _ => EmptyAction::None,
        }
    }

    pub fn render(
        &self,
        frame: &mut Frame,
        area: Rect,
        url: &str,
        module_count: usize,
        theme: &SurfaceTheme,
    ) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let body_h = area.height.saturating_sub(u16::from(area.height > 1));
        let (card_w, h_pad, w, max_content_h) = card_dims(area.width, body_h, 64);

        let keys: &[(&str, &str)] = &[("↵/Esc/Ctrl+D", "返回节点"), ("q", "退出")];

        let (header_rows, body_rows) = if body_h >= 5 && area.width >= 18 {
            let body_bg = SurfaceTone::Elevated;
            let mut rows = vec![
                line_row(
                    vec![
                        rail_span(true, body_bg),
                        TextSpan::styled("工作区暂无 TUI 视图", Tone::Default)
                            .with_bg(body_bg)
                            .bold(),
                    ],
                    w,
                    body_bg,
                ),
                line_row(
                    vec![
                        rail_span(true, body_bg),
                        TextSpan::styled(
                            format!("{url} · {module_count} 个后端模块"),
                            Tone::Secondary,
                        )
                        .with_bg(body_bg),
                    ],
                    w,
                    body_bg,
                ),
            ];
            if max_content_h >= 6 {
                rows.push(blank_row(w, body_bg));
            }
            let back_label = "[ ↵ 返回节点 ]";
            let quit_label = "q 退出";
            rows.push(h::row(
                Style::row().w(w as u16).h(1).bg(body_bg),
                vec![
                    h::rich_text(
                        vec![rail_span(true, body_bg)],
                        Style::row().w(2).h(1).bg(body_bg),
                    ),
                    h::rich_text(
                        vec![
                            TextSpan::styled(back_label, Tone::Inverse)
                                .with_bg(SurfaceTone::Cta)
                                .bold(),
                        ],
                        Style::row()
                            .w(back_label.width() as u16)
                            .h(1)
                            .bg(SurfaceTone::Cta)
                            .with_id("empty:back"),
                    ),
                    h::rich_text(
                        vec![TextSpan::raw("   ").with_bg(body_bg)],
                        Style::row().w(3).h(1).bg(body_bg),
                    ),
                    h::rich_text(
                        vec![TextSpan::styled(quit_label, Tone::Muted).with_bg(body_bg)],
                        Style::row()
                            .w(quit_label.width() as u16)
                            .h(1)
                            .bg(body_bg)
                            .with_id("empty:quit"),
                    ),
                ],
            ));
            let hdr = line_row(
                vec![
                    TextSpan::styled("Ride", Tone::Accent)
                        .with_bg(SurfaceTone::Header)
                        .bold(),
                    TextSpan::styled(" · 工作区", Tone::Muted).with_bg(SurfaceTone::Header),
                ],
                w,
                SurfaceTone::Header,
            );
            (vec![hdr], rows)
        } else {
            (Vec::new(), Vec::new())
        };

        let tree = two_tone_page_vnode(area, card_w, h_pad, header_rows, body_rows, keys, None);
        h::render_vnode_interactive(
            frame,
            area,
            theme,
            tree,
            &mut self.hit_map.borrow_mut(),
            self.hover_pos.get(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::CentralScreen;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn renders_empty_footer_and_clears_central_footer() {
        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = SurfaceTheme::dark(None);

        let mut central = CentralScreen::default();
        central.open_from_workspace();
        terminal
            .draw(|frame| central.render(frame, frame.area(), &theme))
            .unwrap();

        let empty = EmptyWorkspaceScreen::default();
        let completed = terminal
            .draw(|frame| empty.render(frame, frame.area(), "http://127.0.0.1:17433", 11, &theme))
            .unwrap();
        let text = crate::test_buffer_text(completed.buffer);
        let last_line = text.lines().last().unwrap_or_default();

        assert!(!text.contains('┌') && !text.contains('┘'), "{text}");
        assert!(
            text.contains("工作区暂无 TUI 视图"),
            "missing empty workspace body:\n{text}"
        );
        assert!(
            last_line.contains("↵/Esc/Ctrl+D 返回节点") && last_line.contains("q 退出"),
            "expected EmptyWorkspaceScreen footer on bottom row, got:\n{last_line}"
        );
        assert!(
            !text.contains("进入工作区")
                && !text.contains("i 安装")
                && !text.contains("a 添加")
                && !text.contains("t 鉴权"),
            "CentralScreen footer leaked into EmptyWorkspaceScreen:\n{text}"
        );
    }
}
