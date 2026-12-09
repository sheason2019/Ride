//! Terminal-native card primitives, CJK display-width alignment, and compact keybar.

pub mod modal;

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ride_tui_widgets::text::{clip_display_width, truncate_to_display_width};
use ride_tui_widgets::theme::{
    BG, BORDER_FG, CODE_FG, ERROR_FG, MUTED_FG, RIDE_ORANGE, TOOL_WARN_FG,
};
use unicode_width::UnicodeWidthStr;

/// Native terminal foreground so Layer 1 renders crisply on both light and dark terminals.
pub const PRIMARY_FG: Color = Color::Reset;
pub const FOCUS_RAIL: &str = "┃ ";
pub const IDLE_RAIL: &str = "  ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Sync,
    Warn,
    Err,
    Muted,
}

impl Tone {
    pub fn style(self) -> (&'static str, Color) {
        match self {
            Self::Ok => ("●", CODE_FG),
            Self::Sync => ("◐", RIDE_ORANGE),
            Self::Warn => ("⚠", TOOL_WARN_FG),
            Self::Err => ("!", ERROR_FG),
            Self::Muted => ("○", MUTED_FG),
        }
    }
}

pub fn display_pad(text: &str, width: usize) -> String {
    truncate_to_display_width(text, width)
}

pub fn fit_ellipsis(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if text.width() <= width {
        return text.to_string();
    }
    if width == 1 {
        return "…".to_string();
    }
    let clipped = clip_display_width(text, width - 1);
    format!("{clipped}…")
}

pub struct CardLayout {
    pub outer: Rect,
    pub inner_w: usize,
    pub v_pad: u16,
    pub max_content_h: usize,
}

/// Computes responsive horizontal/vertical card geometry centered inside `area`.
pub fn card_layout(area: Rect, max_w: u16) -> CardLayout {
    let side_margin = if area.width >= max_w + 4 {
        4
    } else if area.width >= 20 {
        2
    } else {
        0
    };
    let w = area
        .width
        .saturating_sub(side_margin)
        .clamp(1, max_w)
        .min(area.width);
    let h_pad: u16 = if w >= 34 {
        2
    } else if w >= 12 {
        1
    } else {
        0
    };
    let v_pad: u16 = if area.height >= 16 { 1 } else { 0 };
    let inner_w = w.saturating_sub(2 + 2 * h_pad).max(1) as usize;
    let max_content_h = area.height.saturating_sub(2 + 2 * v_pad).max(1) as usize;
    let x = area.x + area.width.saturating_sub(w) / 2;
    CardLayout {
        outer: Rect::new(x, area.y, w, area.height),
        inner_w,
        v_pad,
        max_content_h,
    }
}

pub fn card_top_actions() -> Line<'static> {
    Line::from(vec![
        Span::styled(" [s] ", Style::new().fg(RIDE_ORANGE).bg(BG).bold()),
        Span::styled("设置  ", Style::new().fg(MUTED_FG).bg(BG)),
        Span::styled("[?] ", Style::new().fg(RIDE_ORANGE).bg(BG).bold()),
    ])
}

/// Renders a floating `BorderType::Plain` (`BORDER_FG`) card sized tightly to `lines`
/// and centered inside `area`.
pub fn render_card_frame(
    frame: &mut Frame,
    area: Rect,
    layout: &CardLayout,
    title_left: Line<'static>,
    title_right: Option<Line<'static>>,
    lines: Vec<Line<'static>>,
) {
    let content_h = (lines.len() as u16).max(1);
    let card_h = (content_h + 2 + 2 * layout.v_pad).min(area.height).max(3);
    let y = area.y + area.height.saturating_sub(card_h) / 2;
    let rect = Rect::new(layout.outer.x, y, layout.outer.width, card_h);

    frame.render_widget(Clear, rect);
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .border_style(Style::new().fg(BORDER_FG).bg(BG))
        .style(Style::new().bg(BG).fg(PRIMARY_FG))
        .title_top(title_left);
    if rect.width >= 36
        && let Some(right) = title_right
    {
        block = block.title_top(right.alignment(Alignment::Right));
    }
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let h_pad: u16 = if rect.width >= 34 {
        2
    } else if rect.width >= 12 {
        1
    } else {
        0
    };
    let top_pad = layout.v_pad.min(inner.height.saturating_sub(1) / 2);
    let content_rect = Rect::new(
        inner.x + h_pad.min(inner.width.saturating_sub(1)),
        inner.y + top_pad,
        inner.width.saturating_sub(2 * h_pad).max(1),
        inner.height.saturating_sub(2 * top_pad).max(1),
    );
    frame.render_widget(
        Paragraph::new(lines).style(Style::new().bg(BG).fg(PRIMARY_FG)),
        content_rect,
    );
}

pub fn divider_line(width: usize) -> Line<'static> {
    Line::from(Span::styled(
        "─".repeat(width.max(1)),
        Style::new().fg(BORDER_FG).bg(BG),
    ))
}

/// Joins left and right span groups to exact `width` display columns, clipping `left` if needed.
pub fn row_lr(left: Vec<Span<'static>>, right: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let right_w: usize = right.iter().map(Span::width).sum();
    let show_right = right_w > 0 && right_w + 2 <= width;
    let left_budget = if show_right {
        width - right_w - 1
    } else {
        width
    };
    let mut spans = clip_spans(left, left_budget);
    let left_w: usize = spans.iter().map(Span::width).sum();
    let gap = if show_right {
        width.saturating_sub(left_w + right_w)
    } else {
        width.saturating_sub(left_w)
    };
    if gap > 0 {
        spans.push(Span::styled(" ".repeat(gap), Style::new().bg(BG)));
    }
    if show_right {
        spans.extend(right);
    }
    Line::from(spans)
}

pub fn styled_line(spans: Vec<Span<'static>>, width: usize) -> Line<'static> {
    row_lr(spans, Vec::new(), width)
}

pub fn clip_spans(spans: Vec<Span<'static>>, max_w: usize) -> Vec<Span<'static>> {
    let mut out = Vec::with_capacity(spans.len());
    let mut rem = max_w;
    for span in spans {
        if rem == 0 {
            break;
        }
        let w = span.width();
        if w <= rem {
            rem -= w;
            out.push(span);
        } else {
            let clipped = fit_ellipsis(&span.content, rem);
            rem = rem.saturating_sub(clipped.width());
            if !clipped.is_empty() {
                out.push(Span::styled(clipped, span.style));
            }
        }
    }
    out
}

pub fn rail_span(focused: bool) -> Span<'static> {
    if focused {
        Span::styled(FOCUS_RAIL, Style::new().fg(RIDE_ORANGE).bg(BG).bold())
    } else {
        Span::styled(IDLE_RAIL, Style::new().bg(BG))
    }
}

pub fn status_spans(tone: Tone, label: &str) -> Vec<Span<'static>> {
    let (dot, color) = tone.style();
    vec![
        Span::styled(format!("{dot} "), Style::new().fg(color).bg(BG)),
        Span::styled(label.to_string(), Style::new().fg(color).bg(BG)),
    ]
}

pub fn chip_span(key: &str, verb: &str, focused: bool) -> Span<'static> {
    if focused {
        Span::styled(
            format!("[ {key} {verb} ]"),
            Style::new().fg(RIDE_ORANGE).bg(BG).bold(),
        )
    } else {
        Span::styled(
            format!("  {key} {verb}  "),
            Style::new().fg(MUTED_FG).bg(BG),
        )
    }
}

/// Compact keycap footer: `key` in accent/bold + short verb in muted grey, centered when space allows.
pub fn render_keybar(frame: &mut Frame, area: Rect, items: &[(&str, &str)]) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let w = area.width as usize;
    let mut item_spans = Vec::new();
    let mut items_w = 0usize;
    for &(key, verb) in items {
        let sep_w = usize::from(!item_spans.is_empty()) * 2;
        let piece_w = key.width() + usize::from(!verb.is_empty()) + verb.width();
        if 1 + items_w + sep_w + piece_w > w {
            break;
        }
        if sep_w > 0 {
            item_spans.push(Span::styled("  ", Style::new().bg(BG)));
            items_w += 2;
        }
        item_spans.push(Span::styled(
            key.to_string(),
            Style::new().fg(RIDE_ORANGE).bg(BG).bold(),
        ));
        if !verb.is_empty() {
            item_spans.push(Span::styled(
                format!(" {verb}"),
                Style::new().fg(MUTED_FG).bg(BG),
            ));
        }
        items_w += piece_w;
    }
    let left_pad = w.saturating_sub(items_w) / 2;
    let right_pad = w.saturating_sub(left_pad + items_w);
    let mut spans = Vec::with_capacity(item_spans.len() + 2);
    if left_pad > 0 {
        spans.push(Span::styled(" ".repeat(left_pad), Style::new().bg(BG)));
    }
    spans.extend(item_spans);
    if right_pad > 0 {
        spans.push(Span::styled(" ".repeat(right_pad), Style::new().bg(BG)));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::new().bg(BG)),
        area,
    );
}

pub fn split_page_areas(frame: &mut Frame, area: Rect) -> (Rect, Rect) {
    frame.render_widget(Clear, area);
    frame.render_widget(Block::default().style(Style::new().bg(BG)), area);
    let footer_h = u16::from(area.height > 1);
    let [body_area, foot_area] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(footer_h)]).areas(area);
    (body_area, foot_area)
}

pub fn append_feedback_line(
    busy: Option<&str>,
    notice: Option<&(bool, String)>,
    w: usize,
    lines: &mut Vec<Line<'static>>,
) {
    if let Some(label) = busy {
        lines.push(styled_line(
            vec![Span::styled(
                format!("◐ {label}"),
                Style::new().fg(RIDE_ORANGE).bg(BG),
            )],
            w,
        ));
    } else if let Some((is_err, text)) = notice {
        let color = if *is_err { ERROR_FG } else { CODE_FG };
        lines.push(styled_line(
            vec![Span::styled(text.clone(), Style::new().fg(color).bg(BG))],
            w,
        ));
    }
}
