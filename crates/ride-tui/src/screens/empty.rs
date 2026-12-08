//! Layer 2 fallback screen when connected to a daemon with 0 TUI modules.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ride_tui_widgets::theme::{BG, BORDER_FG, MUTED_FG, RIDE_ORANGE, TEXT_FG};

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
            KeyCode::Enter | KeyCode::Char('b' | 'B' | 'd' | 'D') => EmptyAction::OpenDaemonScreen,
            KeyCode::Char('q' | 'Q') => EmptyAction::Quit,
            _ => EmptyAction::None,
        }
    }

    pub fn render(&self, frame: &mut Frame, area: Rect, url: &str, module_count: usize) {
        let card_w = area.width.saturating_sub(4).min(64);
        let card_h = area.height.saturating_sub(2).min(9);
        let [_, vmid, _] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(card_h),
            Constraint::Fill(1),
        ])
        .areas(area);
        let [_, center, _] = Layout::horizontal([
            Constraint::Fill(1),
            Constraint::Length(card_w),
            Constraint::Fill(1),
        ])
        .areas(vmid);

        let lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                "No TUI modules are enabled in this workspace",
                Style::new().fg(TEXT_FG).bold(),
            )),
            Line::from(Span::styled(
                format!("Connected to {url} ({module_count} backend modules synced)"),
                Style::new().fg(MUTED_FG),
            )),
            Line::from(""),
            Line::from(vec![
                Span::styled("[Ctrl+D / Enter]", Style::new().fg(RIDE_ORANGE).bold()),
                Span::styled(" Open Daemon & Bundle Manager   ", Style::new().fg(TEXT_FG)),
                Span::styled("[q]", Style::new().fg(MUTED_FG)),
                Span::styled(" Quit", Style::new().fg(MUTED_FG)),
            ]),
        ];
        let block = Block::default()
            .title(" Ride Workspace (0 TUI views) ")
            .borders(Borders::ALL)
            .border_style(Style::new().fg(BORDER_FG))
            .style(Style::new().bg(BG));
        frame.render_widget(
            Paragraph::new(lines)
                .block(block)
                .alignment(Alignment::Center),
            center,
        );
    }
}
