//! Layer 2 fallback screen when connected to a daemon with 0 TUI modules.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ride_tui_widgets::text::truncate_to_display_width;
use ride_tui_widgets::theme::{BG, BORDER_FG, MUTED_FG, RIDE_ORANGE};

const PRIMARY_FG: Color = Color::Reset;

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

        let card_w = body_area.width.saturating_sub(4).min(68);
        let card_h = body_area.height.saturating_sub(2).min(9);
        let [_, vmid, _] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(card_h),
            Constraint::Fill(1),
        ])
        .areas(body_area);
        let [_, center, _] = Layout::horizontal([
            Constraint::Fill(1),
            Constraint::Length(card_w),
            Constraint::Fill(1),
        ])
        .areas(vmid);

        let lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                "当前工作区未启用任何 TUI 模块",
                Style::new().fg(PRIMARY_FG).bold(),
            )),
            Line::from(Span::styled(
                format!("已连接到 {url}（已同步 {module_count} 个后端模块）"),
                Style::new().fg(MUTED_FG),
            )),
            Line::from(""),
            Line::from(vec![
                Span::styled(
                    "[Enter / Esc / Ctrl+D]",
                    Style::new().fg(RIDE_ORANGE).bold(),
                ),
                Span::styled(" 返回 Daemon 详情   ", Style::new().fg(PRIMARY_FG)),
                Span::styled("[q]", Style::new().fg(MUTED_FG)),
                Span::styled(" 退出", Style::new().fg(MUTED_FG)),
            ]),
        ];
        let block = Block::default()
            .title(" Ride 工作区（0 个 TUI 视图） ")
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(BORDER_FG).bg(BG))
            .style(Style::new().bg(BG).fg(PRIMARY_FG));
        frame.render_widget(
            Paragraph::new(lines)
                .block(block)
                .alignment(Alignment::Center),
            center,
        );

        if foot_area.height > 0 {
            let w = foot_area.width.max(1) as usize;
            let hint = " Enter / Esc / Ctrl+D 返回 Daemon 详情 · q 退出";
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    truncate_to_display_width(hint, w),
                    Style::new().fg(MUTED_FG).bg(BG),
                )))
                .style(Style::new().bg(BG)),
                foot_area,
            );
        }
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
            text.contains("当前工作区未启用任何 TUI 模块"),
            "missing empty workspace body:\n{text}"
        );
        assert!(
            last_line.contains("Enter / Esc / Ctrl+D 返回 Daemon 详情 · q 退出"),
            "expected EmptyWorkspaceScreen footer on bottom row, got:\n{last_line}"
        );
        assert!(
            !text.contains("c/Enter 工作区")
                && !text.contains("i 安装")
                && !text.contains("a 添加")
                && !text.contains("t 认证"),
            "DaemonScreen footer leaked into EmptyWorkspaceScreen:\n{text}"
        );
    }
}
