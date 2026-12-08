//! Top route tabs, bottom status bar Chrome, and Layer 2 viewport geometry.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ride_client::ConnectionState;
use ride_tui_widgets::text::truncate_to_display_width;
use ride_tui_widgets::theme::{
    BG, BORDER_FG, CODE_BLOCK_BG, CODE_FG, ERROR_FG, MUTED_FG, RIDE_ORANGE, TEXT_FG, TOOL_WARN_FG,
};

use super::router::{RegisteredRoute, RouteId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellRects {
    pub top_bar: Rect,
    pub content: Rect,
    pub bottom_bar: Rect,
    pub modal_outer: Rect,
    pub modal_inner: Rect,
}

impl ShellRects {
    pub fn compute(area: Rect) -> Self {
        let [top_bar, content, bottom_bar] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(area);

        let modal_w = ((content.width as u32 * 80) / 100)
            .clamp(12, 100)
            .min(content.width as u32) as u16;
        let modal_h = ((content.height as u32 * 80) / 100)
            .clamp(5, 32)
            .min(content.height as u32) as u16;
        let mx = content.x + content.width.saturating_sub(modal_w) / 2;
        let my = content.y + content.height.saturating_sub(modal_h) / 2;
        let modal_outer = Rect::new(mx, my, modal_w, modal_h);
        let modal_inner = Rect::new(
            modal_outer.x.saturating_add(1),
            modal_outer.y.saturating_add(1),
            modal_outer.width.saturating_sub(2).max(1),
            modal_outer.height.saturating_sub(2).max(1),
        );

        Self {
            top_bar,
            content,
            bottom_bar,
            modal_outer,
            modal_inner,
        }
    }

    pub fn split_panes(content: Rect, left_pct: u16) -> (Rect, Rect, Rect) {
        let pct = left_pct.clamp(20, 80);
        let [left, divider, right] = Layout::horizontal([
            Constraint::Percentage(pct),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(content);
        (left, divider, right)
    }
}

pub fn render_top_bar(
    frame: &mut Frame,
    area: Rect,
    pages: &[&RegisteredRoute],
    active: Option<&RouteId>,
    split_active: bool,
) {
    if area.height == 0 {
        return;
    }
    let w = area.width as usize;
    let mut spans = vec![Span::styled(
        " Ride ",
        Style::new().fg(RIDE_ORANGE).bg(CODE_BLOCK_BG).bold(),
    )];
    for (idx, route) in pages.iter().enumerate() {
        let is_active = active == Some(&route.id);
        let style = if is_active {
            Style::new().fg(TEXT_FG).bg(RIDE_ORANGE).bold()
        } else {
            Style::new().fg(MUTED_FG).bg(CODE_BLOCK_BG)
        };
        spans.push(Span::styled(
            format!(" [{}] {} ", idx + 1, route.label),
            style,
        ));
    }
    if split_active {
        spans.push(Span::styled(
            " [SPLIT] ",
            Style::new().fg(CODE_FG).bg(CODE_BLOCK_BG).bold(),
        ));
    }
    let used: usize = spans.iter().map(|s| s.width()).sum();
    let right_hint = "[Ctrl+D] Daemon ";
    if w > used + right_hint.len() {
        spans.push(Span::styled(
            " ".repeat(w - used - right_hint.len()),
            Style::new().bg(CODE_BLOCK_BG),
        ));
        spans.push(Span::styled(
            right_hint,
            Style::new().fg(MUTED_FG).bg(CODE_BLOCK_BG),
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::new().bg(CODE_BLOCK_BG)),
        area,
    );
}

pub fn render_bottom_bar(
    frame: &mut Frame,
    area: Rect,
    conn_state: &ConnectionState,
    active_uri: Option<&str>,
    capturing_text_input: bool,
    modal_depth: usize,
) {
    if area.height == 0 {
        return;
    }
    let w = area.width as usize;
    let (dot, dot_color) = match conn_state {
        ConnectionState::Connected { .. } => ("●", CODE_FG),
        ConnectionState::Syncing | ConnectionState::Connecting => ("◐", TOOL_WARN_FG),
        ConnectionState::Disconnected => ("○", MUTED_FG),
        ConnectionState::Error { .. } => ("!", ERROR_FG),
    };
    let uri = active_uri.unwrap_or("-");
    let input_badge = if capturing_text_input { " [TEXT]" } else { "" };
    let modal_badge = if modal_depth > 0 {
        format!(" [MODAL:{modal_depth}]")
    } else {
        String::new()
    };
    let left = format!(" {dot} {uri}{modal_badge}{input_badge}");
    let right = " Ctrl+K Palette · Ctrl+Tab Switch · Ctrl+D Daemon · Ctrl+C Quit ";
    let gap = w.saturating_sub(left.chars().count() + right.chars().count());
    let spans = vec![
        Span::styled(
            truncate_to_display_width(&left, w),
            Style::new().fg(dot_color).bg(CODE_BLOCK_BG),
        ),
        Span::styled(" ".repeat(gap), Style::new().bg(CODE_BLOCK_BG)),
        Span::styled(right, Style::new().fg(MUTED_FG).bg(CODE_BLOCK_BG)),
    ];
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::new().bg(CODE_BLOCK_BG)),
        area,
    );
}

pub fn render_split_divider(frame: &mut Frame, divider: Rect, focus_right: bool) {
    if divider.width == 0 || divider.height == 0 {
        return;
    }
    let color = if focus_right { RIDE_ORANGE } else { BORDER_FG };
    let lines: Vec<Line<'static>> = (0..divider.height)
        .map(|_| Line::from(Span::styled("│", Style::new().fg(color).bg(BG))))
        .collect();
    frame.render_widget(Paragraph::new(lines), divider);
}
