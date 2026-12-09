//! Borderless elevated modal primitives: backdrop scrim, two-tone tinted header,
//! soft drop shadow, `input_bg` left-rail fields, and solid primary CTA buttons.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ride_tui_widgets::text::wrap_chunks;
use unicode_width::UnicodeWidthStr;

use super::{
    SurfaceTheme, apply_backdrop_scrim, fit_ellipsis, rail_span, render_two_tone_sections,
    row_lr_bg, styled_line_bg,
};

pub fn modal_inner_width(area: Rect, max_w: u16) -> usize {
    let side_margin = if area.width >= max_w + 6 { 6 } else { 4 };
    let w = area
        .width
        .saturating_sub(side_margin)
        .clamp(12, max_w)
        .min(area.width);
    let h_pad: u16 = if w >= 30 {
        2
    } else if w >= 12 {
        1
    } else {
        0
    };
    w.saturating_sub(2 * h_pad).max(1) as usize
}

pub fn render_modal_frame(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    max_w: u16,
    body: Vec<Line<'static>>,
    theme: &SurfaceTheme,
) {
    if area.width < 12 || area.height < 5 {
        return;
    }
    apply_backdrop_scrim(frame.buffer_mut(), area, theme);

    let side_margin = if area.width >= max_w + 6 { 6 } else { 4 };
    let w = area
        .width
        .saturating_sub(side_margin)
        .clamp(12, max_w)
        .min(area.width);
    let top_pad = u16::from(area.height >= 8);
    let seam_pad = u16::from(area.height >= 12);
    let header_outer_h = top_pad + 1 + seam_pad;
    let body_top_pad = u16::from(area.height >= 12);
    let bot_pad = u16::from(area.height >= 8);
    let body_len = (body.len() as u16).max(1);
    let avail_h = area.height.saturating_sub(u16::from(area.height >= 6));
    let h = (header_outer_h + body_top_pad + body_len + bot_pad)
        .min(avail_h)
        .max(4);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + avail_h.saturating_sub(h) / 2;
    let rect = Rect::new(x, y, w, h);

    let hw = w
        .saturating_sub(if w >= 30 {
            4
        } else if w >= 12 {
            2
        } else {
            0
        })
        .max(1) as usize;
    let title_line = row_lr_bg(
        vec![Span::styled(
            fit_ellipsis(title, hw.saturating_sub(6)),
            Style::new()
                .fg(theme.fg_primary)
                .bg(theme.card_header_bg)
                .bold(),
        )],
        vec![Span::styled(
            "Esc",
            Style::new().fg(theme.fg_muted).bg(theme.card_header_bg),
        )],
        hw,
        theme.card_header_bg,
    );
    render_two_tone_sections(
        frame,
        rect,
        header_outer_h,
        body_top_pad,
        vec![title_line],
        body,
        theme.modal_bg,
        theme,
    );
}

#[allow(
    clippy::too_many_arguments,
    reason = "input slot helper maps directly to label/value/cursor/focus/placeholder/width/theme"
)]
pub fn huh_input_lines(
    label: &str,
    value: &str,
    cursor_byte: Option<usize>,
    focused: bool,
    placeholder: &str,
    width: usize,
    theme: &SurfaceTheme,
) -> Vec<Line<'static>> {
    let label_style = if focused {
        Style::new().fg(theme.fg_primary).bg(theme.modal_bg).bold()
    } else {
        Style::new().fg(theme.fg_muted).bg(theme.modal_bg)
    };
    let slot_bg = theme.input_bg;
    let val_line = if value.is_empty() && !focused {
        vec![
            rail_span(false, slot_bg, theme),
            Span::styled(
                fit_ellipsis(placeholder, width.saturating_sub(2)),
                Style::new().fg(theme.fg_muted).bg(slot_bg),
            ),
        ]
    } else if value.is_empty() && focused {
        vec![
            rail_span(true, slot_bg, theme),
            Span::styled("▏", Style::new().fg(theme.accent).bg(slot_bg)),
            Span::styled(
                fit_ellipsis(placeholder, width.saturating_sub(3)),
                Style::new().fg(theme.fg_muted).bg(slot_bg),
            ),
        ]
    } else {
        let mut rendered = value.to_string();
        if focused {
            let pos = cursor_byte.unwrap_or(rendered.len()).min(rendered.len());
            rendered.insert(pos, '▏');
        }
        let body_w = width.saturating_sub(2);
        let visible = tail_fit(&rendered, body_w);
        let style = if focused {
            Style::new().fg(theme.fg_primary).bg(slot_bg)
        } else {
            Style::new().fg(theme.fg_secondary).bg(slot_bg)
        };
        vec![
            rail_span(focused, slot_bg, theme),
            Span::styled(visible, style),
        ]
    };

    vec![
        styled_line_bg(
            vec![Span::styled(label.to_string(), label_style)],
            width,
            theme.modal_bg,
        ),
        styled_line_bg(val_line, width, slot_bg),
    ]
}

fn tail_fit(text: &str, max_w: usize) -> String {
    if text.width() <= max_w {
        return text.to_string();
    }
    if max_w == 0 {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut kept = Vec::new();
    let mut used = 1usize;
    for &ch in chars.iter().rev() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw > max_w {
            break;
        }
        used += cw;
        kept.push(ch);
    }
    kept.reverse();
    let tail: String = kept.into_iter().collect();
    format!("…{tail}")
}

pub fn error_lines(error: Option<&str>, width: usize, theme: &SurfaceTheme) -> Vec<Line<'static>> {
    let Some(msg) = error else {
        return Vec::new();
    };
    let body_w = width.saturating_sub(2).max(1);
    wrap_chunks(msg, body_w)
        .into_iter()
        .map(|chunk| {
            styled_line_bg(
                vec![
                    Span::styled(
                        "! ",
                        Style::new().fg(theme.status_err).bg(theme.modal_bg).bold(),
                    ),
                    Span::styled(chunk, Style::new().fg(theme.status_err).bg(theme.modal_bg)),
                ],
                width,
                theme.modal_bg,
            )
        })
        .collect()
}

pub fn warn_line(msg: &str, width: usize, theme: &SurfaceTheme) -> Line<'static> {
    styled_line_bg(
        vec![
            Span::styled(
                "⚠ ",
                Style::new().fg(theme.status_warn).bg(theme.modal_bg).bold(),
            ),
            Span::styled(
                fit_ellipsis(msg, width.saturating_sub(2)),
                Style::new().fg(theme.status_warn).bg(theme.modal_bg),
            ),
        ],
        width,
        theme.modal_bg,
    )
}

pub fn choice_line(
    focused: bool,
    marker: &str,
    label: &str,
    detail: Option<&str>,
    accent_color: Color,
    width: usize,
    theme: &SurfaceTheme,
) -> Line<'static> {
    let row_bg = if focused {
        theme.row_focus_bg
    } else {
        theme.modal_bg
    };
    let mut spans = vec![rail_span(focused, row_bg, theme)];
    if !marker.is_empty() {
        spans.push(Span::styled(
            format!("{marker} "),
            Style::new().fg(accent_color).bg(row_bg).bold(),
        ));
    }
    let label_style = if focused {
        Style::new().fg(theme.fg_primary).bg(row_bg).bold()
    } else {
        Style::new().fg(theme.fg_primary).bg(row_bg)
    };
    spans.push(Span::styled(label.to_string(), label_style));
    if let Some(extra) = detail {
        spans.push(Span::styled(
            format!("  {extra}"),
            Style::new().fg(theme.fg_muted).bg(row_bg),
        ));
    }
    styled_line_bg(spans, width, row_bg)
}

pub fn modal_buttons_line(
    buttons: &[(&str, bool)],
    width: usize,
    theme: &SurfaceTheme,
) -> Line<'static> {
    let mut spans = Vec::new();
    for (idx, &(label, primary)) in buttons.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled("   ", Style::new().bg(theme.modal_bg)));
        }
        if primary {
            spans.push(Span::styled(
                format!("[ {label} ]"),
                Style::new().fg(theme.cta_fg).bg(theme.cta_bg).bold(),
            ));
        } else {
            spans.push(Span::styled(
                label.to_string(),
                Style::new().fg(theme.fg_muted).bg(theme.modal_bg),
            ));
        }
    }
    styled_line_bg(spans, width, theme.modal_bg)
}
