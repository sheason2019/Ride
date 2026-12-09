//! Layer 2 fallback screen when connected to a daemon with 0 TUI modules.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::Span;
use ratatui::widgets::{Block, Clear, Paragraph};
use ride_tui_widgets::theme::{BG, MUTED_FG, RIDE_ORANGE};

use super::kit::{PRIMARY_FG, centered_stage, rail_span, render_keybar, styled_line};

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

    pub fn render(&self, frame: &mut Frame, area: Rect, url: &str, module_count: usize) {
        frame.render_widget(Clear, area);
        frame.render_widget(Block::default().style(Style::new().bg(BG)), area);

        let footer_h = u16::from(area.height > 1);
        let [body_area, foot_area] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(footer_h)]).areas(area);

        if body_area.height >= 4 && body_area.width >= 18 {
            let stage = centered_stage(body_area, 64, 5);
            let w = stage.width as usize;
            let lines = vec![
                styled_line(
                    vec![
                        rail_span(true),
                        Span::styled(
                            "工作区暂无 TUI 视图",
                            Style::new().fg(PRIMARY_FG).bg(BG).bold(),
                        ),
                    ],
                    w,
                ),
                styled_line(
                    vec![
                        rail_span(true),
                        Span::styled(
                            format!("{url} · {module_count} 个后端模块"),
                            Style::new().fg(MUTED_FG).bg(BG),
                        ),
                    ],
                    w,
                ),
                styled_line(Vec::new(), w),
                styled_line(
                    vec![
                        rail_span(true),
                        Span::styled("[ ↵ 返回节点 ]", Style::new().fg(RIDE_ORANGE).bg(BG).bold()),
                        Span::styled("   [ q 退出 ]", Style::new().fg(MUTED_FG).bg(BG)),
                    ],
                    w,
                ),
            ];
            frame.render_widget(
                Paragraph::new(lines).style(Style::new().bg(BG).fg(PRIMARY_FG)),
                stage,
            );
        }

        render_keybar(
            frame,
            foot_area,
            &[("↵/Esc/Ctrl+D", "返回节点"), ("q", "退出")],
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

        let mut daemon = DaemonScreen::default();
        daemon.open_detail();
        terminal
            .draw(|frame| daemon.render(frame, frame.area()))
            .unwrap();

        let empty = EmptyWorkspaceScreen;
        let completed = terminal
            .draw(|frame| empty.render(frame, frame.area(), "http://127.0.0.1:17433", 11))
            .unwrap();
        let text = buffer_text(completed.buffer);
        let last_line = text.lines().last().unwrap_or_default();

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
