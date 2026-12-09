//! Layer 2 fallback screen when connected to a daemon with 0 TUI modules.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Span;

use super::kit::{
    SurfaceTheme, card_layout, rail_span, render_keybar, render_two_tone_card_frame,
    split_page_areas, styled_line_bg,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmptyAction {
    None,
    OpenDaemonScreen,
    Quit,
}

#[derive(Debug, Default)]
pub struct EmptyWorkspaceScreen;

impl EmptyWorkspaceScreen {
    pub fn handle_key(&self, key: KeyEvent) -> EmptyAction {
        match key.code {
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char('b' | 'B' | 'd' | 'D') => {
                EmptyAction::OpenDaemonScreen
            }
            KeyCode::Char('q' | 'Q') => EmptyAction::Quit,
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
        let (body_area, foot_area) = split_page_areas(frame, area, theme);

        if body_area.height >= 5 && body_area.width >= 18 {
            let layout = card_layout(body_area, 64);
            let w = layout.inner_w;
            let body_bg = theme.card_bg;
            let mut lines = vec![
                styled_line_bg(
                    vec![
                        rail_span(true, body_bg, theme),
                        Span::styled(
                            "工作区暂无 TUI 视图",
                            Style::new().fg(theme.fg_primary).bg(body_bg).bold(),
                        ),
                    ],
                    w,
                    body_bg,
                ),
                styled_line_bg(
                    vec![
                        rail_span(true, body_bg, theme),
                        Span::styled(
                            format!("{url} · {module_count} 个后端模块"),
                            Style::new().fg(theme.fg_secondary).bg(body_bg),
                        ),
                    ],
                    w,
                    body_bg,
                ),
            ];
            if layout.max_content_h >= 6 {
                lines.push(styled_line_bg(Vec::new(), w, body_bg));
            }
            lines.push(styled_line_bg(
                vec![
                    rail_span(true, body_bg, theme),
                    Span::styled(
                        "[ ↵ 返回节点 ]",
                        Style::new().fg(theme.cta_fg).bg(theme.cta_bg).bold(),
                    ),
                    Span::styled("   ", Style::new().bg(body_bg)),
                    Span::styled("q 退出", Style::new().fg(theme.fg_muted).bg(body_bg)),
                ],
                w,
                body_bg,
            ));
            let header_left = vec![
                Span::styled(
                    "Ride",
                    Style::new()
                        .fg(theme.accent)
                        .bg(theme.card_header_bg)
                        .bold(),
                ),
                Span::styled(
                    " · 工作区",
                    Style::new().fg(theme.fg_muted).bg(theme.card_header_bg),
                ),
            ];
            render_two_tone_card_frame(
                frame,
                body_area,
                &layout,
                header_left,
                None,
                lines,
                body_bg,
                theme,
            );
        }

        render_keybar(
            frame,
            foot_area,
            &[("↵/Esc/Ctrl+D", "返回节点"), ("q", "退出")],
            theme,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::DaemonScreen;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn buffer_text(buf: &ratatui::buffer::Buffer) -> String {
        use unicode_width::UnicodeWidthStr;
        let mut out = String::new();
        for y in 0..buf.area.height {
            let mut x = 0u16;
            while x < buf.area.width {
                let sym = buf[(x, y)].symbol();
                out.push_str(sym);
                x = x.saturating_add(sym.width().max(1) as u16);
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_empty_footer_and_clears_daemon_footer() {
        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = SurfaceTheme::dark(None);

        let mut daemon = DaemonScreen::default();
        daemon.open_detail();
        terminal
            .draw(|frame| daemon.render(frame, frame.area(), &theme))
            .unwrap();

        let empty = EmptyWorkspaceScreen;
        let completed = terminal
            .draw(|frame| empty.render(frame, frame.area(), "http://127.0.0.1:17433", 11, &theme))
            .unwrap();
        let text = buffer_text(completed.buffer);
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
            "DaemonScreen footer leaked into EmptyWorkspaceScreen:\n{text}"
        );
    }
}
