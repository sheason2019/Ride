//! Borderless elevated surface primitives, CJK display-width alignment, and compact keybar.

pub mod modal;
pub mod surface;
pub mod theme;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use ride_tui_widgets::text::{clip_display_width, truncate_to_display_width};
use unicode_width::UnicodeWidthStr;

pub use surface::{
    apply_backdrop_scrim, card_padding, paint_borderless_card, paint_card_shadow,
    paint_two_tone_card,
};
pub use theme::{SurfaceTheme, ThemeBrightness};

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
    pub fn style(self, theme: &SurfaceTheme) -> (&'static str, Color) {
        match self {
            Self::Ok => ("●", theme.status_ok),
            Self::Sync => ("◐", theme.accent),
            Self::Warn => ("⚠", theme.status_warn),
            Self::Err => ("!", theme.status_err),
            Self::Muted => ("○", theme.fg_muted),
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

/// Computes responsive horizontal/vertical borderless card geometry centered inside `area`,
/// leaving margin on the right and bottom for the soft drop shadow when space permits.
pub fn card_layout(area: Rect, max_w: u16) -> CardLayout {
    let side_margin = if area.width >= max_w + 6 {
        6
    } else if area.width >= 20 {
        4
    } else {
        0
    };
    let w = area
        .width
        .saturating_sub(side_margin)
        .clamp(1, max_w)
        .min(area.width);
    let h_pad: u16 = if w >= 30 {
        2
    } else if w >= 12 {
        1
    } else {
        0
    };
    let v_pad: u16 = u16::from(area.height >= 12);
    let inner_w = w.saturating_sub(2 * h_pad).max(1) as usize;
    let shadow_reserve = u16::from(area.height >= 6);
    let max_content_h = area
        .height
        .saturating_sub(2 * v_pad + shadow_reserve)
        .max(1) as usize;
    let x = area.x + area.width.saturating_sub(w) / 2;
    CardLayout {
        outer: Rect::new(x, area.y, w, area.height),
        inner_w,
        v_pad,
        max_content_h,
    }
}

pub fn card_top_actions(header_bg: Color, theme: &SurfaceTheme) -> Vec<Span<'static>> {
    vec![
        Span::styled("s", Style::new().fg(theme.accent).bg(header_bg).bold()),
        Span::styled(" 设置  ", Style::new().fg(theme.fg_muted).bg(header_bg)),
        Span::styled("?", Style::new().fg(theme.accent).bg(header_bg).bold()),
    ]
}

/// Renders a centered borderless two-tone card (`header_bg` top band + `body_bg` body)
/// with soft outer drop shadow.
#[allow(
    clippy::too_many_arguments,
    reason = "renders a single composite two-tone card frame without extra wrapper structs"
)]
pub fn render_two_tone_card_frame(
    frame: &mut Frame,
    area: Rect,
    layout: &CardLayout,
    header_left: Vec<Span<'static>>,
    header_right: Option<Vec<Span<'static>>>,
    body_lines: Vec<Line<'static>>,
    body_bg: Color,
    theme: &SurfaceTheme,
) {
    let w = layout.inner_w;
    let header_line = match header_right {
        Some(right) if layout.outer.width >= 36 => {
            row_lr_bg(header_left, right, w, theme.card_header_bg)
        }
        _ => styled_line_bg(header_left, w, theme.card_header_bg),
    };

    let top_pad = u16::from(area.height >= 8);
    let seam_pad = u16::from(area.height >= 12);
    let header_outer_h = top_pad + 1 + seam_pad;
    let body_top_pad = u16::from(area.height >= 14);
    let bot_pad = u16::from(area.height >= 8);
    let body_content_h = (body_lines.len() as u16).max(1);
    let shadow_reserve = u16::from(area.height >= 6);
    let avail_h = area.height.saturating_sub(shadow_reserve).max(1);
    let card_h = (header_outer_h + body_top_pad + body_content_h + bot_pad)
        .min(avail_h)
        .max(3);
    let y = area.y + avail_h.saturating_sub(card_h) / 2;
    let rect = Rect::new(layout.outer.x, y, layout.outer.width, card_h);
    render_two_tone_sections(
        frame,
        rect,
        header_outer_h,
        body_top_pad,
        vec![header_line],
        body_lines,
        body_bg,
        theme,
    );
}

#[allow(
    clippy::too_many_arguments,
    reason = "shared two-tone card section renderer reused across Page 1, Page 2, and Modals"
)]
pub fn render_two_tone_sections(
    frame: &mut Frame,
    rect: Rect,
    header_outer_h: u16,
    body_top_pad: u16,
    header_lines: Vec<Line<'static>>,
    body_lines: Vec<Line<'static>>,
    body_bg: Color,
    theme: &SurfaceTheme,
) {
    let (header_inner, body_inner) =
        paint_two_tone_card(frame.buffer_mut(), rect, header_outer_h, body_bg, theme);

    if header_inner.width > 0 && header_inner.height > 0 {
        frame.render_widget(
            Paragraph::new(header_lines).style(Style::new().bg(theme.card_header_bg)),
            header_inner,
        );
    }

    if body_inner.width > 0 && body_inner.height > 0 {
        let pad = body_top_pad.min(body_inner.height.saturating_sub(1));
        let content_y = body_inner.y + pad;
        let content_h = body_inner.height.saturating_sub(pad).max(1);
        frame.render_widget(
            Paragraph::new(body_lines).style(Style::new().bg(body_bg).fg(theme.fg_primary)),
            Rect::new(body_inner.x, content_y, body_inner.width, content_h),
        );
    }
}

/// Joins left and right span groups to exact `width` display columns on `row_bg`, clipping `left` if needed.
pub fn row_lr_bg(
    left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    width: usize,
    row_bg: Color,
) -> Line<'static> {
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
        spans.push(Span::styled(" ".repeat(gap), Style::new().bg(row_bg)));
    }
    if show_right {
        spans.extend(right);
    }
    Line::from(spans)
}

pub fn styled_line_bg(spans: Vec<Span<'static>>, width: usize, row_bg: Color) -> Line<'static> {
    row_lr_bg(spans, Vec::new(), width, row_bg)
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

pub fn rail_span(focused: bool, row_bg: Color, theme: &SurfaceTheme) -> Span<'static> {
    if focused {
        Span::styled(FOCUS_RAIL, Style::new().fg(theme.accent).bg(row_bg).bold())
    } else {
        Span::styled(IDLE_RAIL, Style::new().bg(row_bg))
    }
}

pub fn status_spans(
    tone: Tone,
    label: &str,
    row_bg: Color,
    theme: &SurfaceTheme,
) -> Vec<Span<'static>> {
    let (dot, color) = tone.style(theme);
    vec![
        Span::styled(format!("{dot} "), Style::new().fg(color).bg(row_bg)),
        Span::styled(label.to_string(), Style::new().fg(color).bg(row_bg)),
    ]
}

pub fn chip_span(key: &str, verb: &str, focused: bool, theme: &SurfaceTheme) -> Span<'static> {
    if focused {
        Span::styled(
            format!(" {key} {verb} "),
            Style::new().fg(theme.accent).bg(theme.row_focus_bg).bold(),
        )
    } else {
        Span::styled(
            format!(" {key} {verb} "),
            Style::new().fg(theme.fg_muted).bg(theme.chip_bg),
        )
    }
}

/// Compact keycap footer: `key` in accent/bold + short verb in muted grey, centered on canvas.
pub fn render_keybar(frame: &mut Frame, area: Rect, items: &[(&str, &str)], theme: &SurfaceTheme) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let canvas_bg = theme.canvas_bg();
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
            item_spans.push(Span::styled("  ", Style::new().bg(canvas_bg)));
            items_w += 2;
        }
        item_spans.push(Span::styled(
            key.to_string(),
            Style::new().fg(theme.accent).bg(canvas_bg).bold(),
        ));
        if !verb.is_empty() {
            item_spans.push(Span::styled(
                format!(" {verb}"),
                Style::new().fg(theme.fg_muted).bg(canvas_bg),
            ));
        }
        items_w += piece_w;
    }
    let left_pad = w.saturating_sub(items_w) / 2;
    let right_pad = w.saturating_sub(left_pad + items_w);
    let mut spans = Vec::with_capacity(item_spans.len() + 2);
    if left_pad > 0 {
        spans.push(Span::styled(
            " ".repeat(left_pad),
            Style::new().bg(canvas_bg),
        ));
    }
    spans.extend(item_spans);
    if right_pad > 0 {
        spans.push(Span::styled(
            " ".repeat(right_pad),
            Style::new().bg(canvas_bg),
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::new().bg(canvas_bg)),
        area,
    );
}

pub fn split_page_areas(frame: &mut Frame, area: Rect, theme: &SurfaceTheme) -> (Rect, Rect) {
    frame.render_widget(Clear, area);
    frame.render_widget(
        Block::default().style(Style::new().bg(theme.canvas_bg())),
        area,
    );
    let footer_h = u16::from(area.height > 1);
    let [body_area, foot_area] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(footer_h)]).areas(area);
    (body_area, foot_area)
}

pub fn append_feedback_line(
    busy: Option<&str>,
    notice: Option<&(bool, String)>,
    w: usize,
    row_bg: Color,
    theme: &SurfaceTheme,
    lines: &mut Vec<Line<'static>>,
) {
    if let Some(label) = busy {
        lines.push(styled_line_bg(
            vec![Span::styled(
                format!("◐ {label}"),
                Style::new().fg(theme.accent).bg(row_bg),
            )],
            w,
            row_bg,
        ));
    } else if let Some((is_err, text)) = notice {
        let color = if *is_err {
            theme.status_err
        } else {
            theme.status_ok
        };
        lines.push(styled_line_bg(
            vec![Span::styled(
                text.clone(),
                Style::new().fg(color).bg(row_bg),
            )],
            w,
            row_bg,
        ));
    }
}
