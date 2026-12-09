//! Top route tabs, bottom status bar Chrome, and Layer 2 viewport geometry.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ride_client::ConnectionState;
use ride_tui_widgets::text::clip_display_width;
use unicode_width::UnicodeWidthStr;

use crate::screens::kit::SurfaceTheme;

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
        Self::compute_for(area, true)
    }

    pub fn compute_for(area: Rect, show_chrome: bool) -> Self {
        let (top_bar, content, bottom_bar) = if show_chrome {
            let [top_bar, content, bottom_bar] = Layout::vertical([
                Constraint::Length(1),
                Constraint::Fill(1),
                Constraint::Length(1),
            ])
            .areas(area);
            (top_bar, content, bottom_bar)
        } else {
            (
                Rect::new(area.x, area.y, area.width, 0),
                area,
                Rect::new(area.x, area.bottom(), area.width, 0),
            )
        };

        let modal_w = ((content.width as u32 * 80) / 100)
            .clamp(12, 100)
            .min(content.width as u32) as u16;
        let modal_h = ((content.height as u32 * 80) / 100)
            .clamp(5, 32)
            .min(content.height as u32) as u16;
        let mx = content.x + content.width.saturating_sub(modal_w) / 2;
        let my = content.y + content.height.saturating_sub(modal_h) / 2;
        let modal_outer = Rect::new(mx, my, modal_w, modal_h);
        let h_pad = if modal_w >= 30 { 2 } else { 1 };
        let modal_inner = Rect::new(
            modal_outer.x.saturating_add(h_pad),
            modal_outer.y.saturating_add(1),
            modal_outer.width.saturating_sub(2 * h_pad).max(1),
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
    theme: &SurfaceTheme,
) {
    if area.height == 0 {
        return;
    }
    let bar_bg = theme.card_header_bg;
    let w = area.width as usize;
    let mut spans = vec![Span::styled(
        " Ride ",
        Style::new().fg(theme.accent).bg(bar_bg).bold(),
    )];
    for (idx, route) in pages.iter().enumerate() {
        let is_active = active == Some(&route.id);
        let style = if is_active {
            Style::new().fg(theme.accent).bg(theme.row_focus_bg).bold()
        } else {
            Style::new().fg(theme.fg_muted).bg(bar_bg)
        };
        spans.push(Span::styled(
            format!(" [{}] {} ", idx + 1, route.label),
            style,
        ));
    }
    if split_active {
        spans.push(Span::styled(
            " [分屏] ",
            Style::new().fg(theme.status_ok).bg(bar_bg).bold(),
        ));
    }
    let used: usize = spans.iter().map(|s| s.width()).sum();
    let right_hint = "[Ctrl+D] Daemon ";
    let right_w = right_hint.width();
    if w > used + right_w {
        spans.push(Span::styled(
            " ".repeat(w - used - right_w),
            Style::new().bg(bar_bg),
        ));
        spans.push(Span::styled(
            right_hint,
            Style::new().fg(theme.fg_muted).bg(bar_bg),
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::new().bg(bar_bg)),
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
    theme: &SurfaceTheme,
) {
    if area.height == 0 {
        return;
    }
    let bar_bg = theme.card_header_bg;
    let w = area.width as usize;
    let (dot, dot_color) = match conn_state {
        ConnectionState::Connected { .. } => ("●", theme.status_ok),
        ConnectionState::Syncing | ConnectionState::Connecting => ("◐", theme.status_warn),
        ConnectionState::Disconnected => ("○", theme.fg_muted),
        ConnectionState::Error { .. } => ("!", theme.status_err),
    };
    let uri = active_uri.unwrap_or("-");
    let input_badge = if capturing_text_input {
        " [输入]"
    } else {
        ""
    };
    let modal_badge = if modal_depth > 0 {
        format!(" [弹窗:{modal_depth}]")
    } else {
        String::new()
    };
    let tail = format!("{modal_badge}{input_badge} {uri}");
    let right = " Ctrl+K 命令面板 · Ctrl+Tab 切换 · Ctrl+D Daemon · Ctrl+C 退出 ";
    let right_w = right.width();
    let dot_span = Span::styled(format!(" {dot}"), Style::new().fg(dot_color).bg(bar_bg));
    let spans = if w > right_w + 6 {
        let tail_part = clip_display_width(&tail, (w - right_w).saturating_sub(3));
        let gap = w.saturating_sub(2 + tail_part.width() + right_w);
        vec![
            dot_span,
            Span::styled(tail_part, Style::new().fg(theme.fg_secondary).bg(bar_bg)),
            Span::styled(" ".repeat(gap), Style::new().bg(bar_bg)),
            Span::styled(right, Style::new().fg(theme.fg_muted).bg(bar_bg)),
        ]
    } else {
        let tail_part = clip_display_width(&tail, w.saturating_sub(2));
        let gap = w.saturating_sub(2 + tail_part.width());
        vec![
            dot_span,
            Span::styled(tail_part, Style::new().fg(theme.fg_secondary).bg(bar_bg)),
            Span::styled(" ".repeat(gap), Style::new().bg(bar_bg)),
        ]
    };
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::new().bg(bar_bg)),
        area,
    );
}

pub fn render_split_divider(
    frame: &mut Frame,
    divider: Rect,
    focus_right: bool,
    theme: &SurfaceTheme,
) {
    if divider.width == 0 || divider.height == 0 {
        return;
    }
    let color = if focus_right {
        theme.accent
    } else {
        theme.fg_muted
    };
    let canvas_bg = theme.canvas_bg();
    let lines: Vec<Line<'static>> = (0..divider.height)
        .map(|_| Line::from(Span::styled("│", Style::new().fg(color).bg(canvas_bg))))
        .collect();
    frame.render_widget(Paragraph::new(lines), divider);
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    fn row_text(buf: &ratatui::buffer::Buffer, y: u16) -> String {
        let mut out = String::new();
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            out.push_str(sym);
            x = x.saturating_add(sym.width().max(1) as u16);
        }
        out
    }

    #[test]
    fn bottom_bar_keeps_cjk_left_and_right_hints_visible() {
        let conn = ConnectionState::Connected {
            module_count: 11,
            client_module_count: 2,
            ui_module_count: 1,
        };
        let theme = SurfaceTheme::dark(None);
        let backend = TestBackend::new(100, 1);
        let mut term = Terminal::new(backend).unwrap();
        let completed = term
            .draw(|f| {
                render_bottom_bar(
                    f,
                    f.area(),
                    &conn,
                    Some("/m/demo-bundle/对话"),
                    true,
                    1,
                    &theme,
                )
            })
            .unwrap();
        let row = row_text(completed.buffer, 0);
        assert!(row.contains("[弹窗:1] [输入]"), "{row}");
        assert!(row.contains("Ctrl+K 命令面板"), "{row}");
        assert!(row.contains("Ctrl+C 退出"), "{row}");
        assert!(completed.buffer[(99, 0)].symbol().width() <= 1);
    }

    #[test]
    fn bottom_bar_clips_cleanly_on_narrow_odd_width() {
        let conn = ConnectionState::Disconnected;
        let theme = SurfaceTheme::light(None);
        let backend = TestBackend::new(25, 1);
        let mut term = Terminal::new(backend).unwrap();
        let completed = term
            .draw(|f| {
                render_bottom_bar(
                    f,
                    f.area(),
                    &conn,
                    Some("/中文长路径测试/会话视图"),
                    true,
                    0,
                    &theme,
                )
            })
            .unwrap();
        assert!(completed.buffer[(24, 0)].symbol().width() <= 1);
    }

    #[test]
    fn shell_rects_hides_chrome_when_requested() {
        let area = Rect::new(0, 0, 80, 24);
        let with_chrome = ShellRects::compute_for(area, true);
        assert_eq!(with_chrome.top_bar.height, 1);
        assert_eq!(with_chrome.bottom_bar.height, 1);
        assert_eq!(with_chrome.content, Rect::new(0, 1, 80, 22));

        let no_chrome = ShellRects::compute_for(area, false);
        assert_eq!(no_chrome.top_bar.height, 0);
        assert_eq!(no_chrome.bottom_bar.height, 0);
        assert_eq!(no_chrome.content, area);
    }
}
