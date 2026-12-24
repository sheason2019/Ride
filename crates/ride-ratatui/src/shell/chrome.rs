//! Top route tabs, bottom status bar Chrome, and Layer 2 viewport geometry
//! rendered through the host declarative engine.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ride_kernel::ConnectionState;
use unicode_width::UnicodeWidthStr;

use crate::engine::vnode::{self as h, render_vnode};
use crate::engine::{Justify, Style, SurfaceTheme, SurfaceTone, TextSpan, Tone};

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
    if area.height == 0 || area.width == 0 {
        return;
    }
    let mut left_spans = vec![TextSpan::styled(" Ride ", Tone::Accent).bold()];
    for (idx, route) in pages.iter().enumerate() {
        let is_active = active == Some(&route.id);
        let sp = if is_active {
            TextSpan::styled(format!(" [{}] {} ", idx + 1, route.label), Tone::Accent)
                .with_bg(SurfaceTone::RowFocus)
                .bold()
        } else {
            TextSpan::styled(format!(" [{}] {} ", idx + 1, route.label), Tone::Muted)
        };
        left_spans.push(sp);
    }
    if split_active {
        left_spans.push(TextSpan::styled(" [分屏] ", Tone::Success).bold());
    }

    let right_hint = "[Ctrl+D] Central ";
    let show_right = (area.width as usize) > right_hint.width() + 10;
    let mut children = vec![h::rich_text_trunc(
        left_spans,
        Style::row().shrink(1.0).h(1),
    )];
    if show_right {
        children.push(h::rich_text(
            vec![TextSpan::styled(right_hint, Tone::Muted)],
            Style::row().shrink(0.0).w(right_hint.width() as u16).h(1),
        ));
    }
    let tree = h::row(
        Style::row()
            .w(area.width)
            .h(1)
            .bg(SurfaceTone::Header)
            .justify(Justify::SpaceBetween),
        children,
    );
    render_vnode(frame, area, theme, tree);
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
    if area.height == 0 || area.width == 0 {
        return;
    }
    let w = area.width as usize;
    let (dot, dot_tone) = match conn_state {
        ConnectionState::Connected { .. } => ("●", Tone::Success),
        ConnectionState::Syncing | ConnectionState::Connecting => ("◐", Tone::Warning),
        ConnectionState::Disconnected => ("○", Tone::Muted),
        ConnectionState::Error { .. } => ("!", Tone::Error),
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
    let right = " Ctrl+K 命令面板 · Ctrl+Tab 切换 · Ctrl+D Central · Ctrl+C 退出 ";
    let right_w = right.width();
    let show_right = w > right_w + 6;
    let left_w = if show_right {
        w.saturating_sub(right_w + 1)
    } else {
        w
    };

    let left_spans = vec![
        TextSpan::styled(format!(" {dot}"), dot_tone),
        TextSpan::styled(tail, Tone::Secondary),
    ];
    let mut children = vec![h::rich_text_trunc(
        left_spans,
        Style::row().w(left_w as u16).h(1),
    )];
    if show_right {
        children.push(h::rich_text(
            vec![TextSpan::styled(right, Tone::Muted)],
            Style::row().w(right_w as u16).h(1),
        ));
    }
    let tree = h::row(
        Style::row()
            .w(area.width)
            .h(1)
            .bg(SurfaceTone::Header)
            .justify(Justify::SpaceBetween),
        children,
    );
    render_vnode(frame, area, theme, tree);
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
    let tone = if focus_right {
        Tone::Accent
    } else {
        Tone::Muted
    };
    let tree = h::divider(
        None,
        true,
        Style::col()
            .w(divider.width)
            .h(divider.height)
            .fg(tone)
            .bg(SurfaceTone::Canvas),
    );
    render_vnode(frame, divider, theme, tree);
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
        let conn = ConnectionState::Connected { module_count: 11 };
        let theme = SurfaceTheme::dark(None);
        let backend = TestBackend::new(100, 1);
        let mut term = Terminal::new(backend).unwrap();
        let completed = term
            .draw(|f| {
                render_bottom_bar(
                    f,
                    f.area(),
                    &conn,
                    Some("/m/demo-module/对话"),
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
