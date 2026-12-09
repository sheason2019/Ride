//! Single-layer `Clear` + `BorderType::Plain` centered modal primitives
//! with Charm `huh`-style borderless left-rail input fields.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ride_tui_widgets::text::wrap_chunks;
use ride_tui_widgets::theme::{BG, ERROR_FG, MUTED_FG, RIDE_ORANGE, TOOL_WARN_FG};
use unicode_width::UnicodeWidthStr;

use super::{PRIMARY_FG, fit_ellipsis, rail_span, styled_line};

pub fn render_modal_frame(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    max_w: u16,
    body: Vec<Line<'static>>,
) {
    if area.width < 12 || area.height < 5 {
        return;
    }
    let w = area
        .width
        .saturating_sub(4)
        .clamp(12, max_w)
        .min(area.width);
    let inner_w = w.saturating_sub(4).max(1) as usize;
    let body_len = body.len() as u16;
    let h = (body_len + 4).min(area.height).max(5);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    let rect = Rect::new(x, y, w, h);

    frame.render_widget(Clear, rect);
    let block = Block::default()
        .title(fit_ellipsis(&format!(" {title} "), inner_w + 2))
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .border_style(Style::new().fg(RIDE_ORANGE).bg(BG))
        .style(Style::new().bg(BG).fg(PRIMARY_FG));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    if inner.height < 2 || inner.width < 2 {
        return;
    }
    let padded = Rect::new(
        inner.x + 1,
        inner.y + u16::from(inner.height > 2),
        inner.width.saturating_sub(2).max(1),
        inner
            .height
            .saturating_sub(if inner.height > 2 { 2 } else { 0 }),
    );
    let [content_rect] = Layout::vertical([Constraint::Fill(1)]).areas(padded);
    frame.render_widget(
        Paragraph::new(body).style(Style::new().bg(BG).fg(PRIMARY_FG)),
        content_rect,
    );
}

pub fn huh_input_lines(
    label: &str,
    value: &str,
    cursor_byte: Option<usize>,
    focused: bool,
    placeholder: &str,
    width: usize,
) -> Vec<Line<'static>> {
    let label_style = if focused {
        Style::new().fg(PRIMARY_FG).bg(BG).bold()
    } else {
        Style::new().fg(MUTED_FG).bg(BG)
    };
    let val_line = if value.is_empty() && !focused {
        vec![
            rail_span(false),
            Span::styled(
                fit_ellipsis(placeholder, width.saturating_sub(2)),
                Style::new().fg(MUTED_FG).bg(BG),
            ),
        ]
    } else if value.is_empty() && focused {
        vec![
            rail_span(true),
            Span::styled("▏", Style::new().fg(RIDE_ORANGE).bg(BG)),
            Span::styled(
                fit_ellipsis(placeholder, width.saturating_sub(3)),
                Style::new().fg(MUTED_FG).bg(BG),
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
            Style::new().fg(PRIMARY_FG).bg(BG)
        } else {
            Style::new().fg(MUTED_FG).bg(BG)
        };
        vec![rail_span(focused), Span::styled(visible, style)]
    };

    vec![
        styled_line(vec![Span::styled(label.to_string(), label_style)], width),
        styled_line(val_line, width),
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
    let mut used = 1usize; // reserve 1 col for leading ellipsis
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

pub fn error_lines(error: Option<&str>, width: usize) -> Vec<Line<'static>> {
    let Some(msg) = error else {
        return Vec::new();
    };
    let body_w = width.saturating_sub(2).max(1);
    wrap_chunks(msg, body_w)
        .into_iter()
        .map(|chunk| {
            styled_line(
                vec![
                    Span::styled("! ", Style::new().fg(ERROR_FG).bg(BG).bold()),
                    Span::styled(chunk, Style::new().fg(ERROR_FG).bg(BG)),
                ],
                width,
            )
        })
        .collect()
}

pub fn warn_line(msg: &str, width: usize) -> Line<'static> {
    styled_line(
        vec![
            Span::styled("⚠ ", Style::new().fg(TOOL_WARN_FG).bg(BG).bold()),
            Span::styled(
                fit_ellipsis(msg, width.saturating_sub(2)),
                Style::new().fg(TOOL_WARN_FG).bg(BG),
            ),
        ],
        width,
    )
}

pub fn choice_line(
    focused: bool,
    marker: &str,
    label: &str,
    detail: Option<&str>,
    accent_color: Color,
    width: usize,
) -> Line<'static> {
    let mut spans = vec![rail_span(focused)];
    if !marker.is_empty() {
        spans.push(Span::styled(
            format!("{marker} "),
            Style::new().fg(accent_color).bg(BG).bold(),
        ));
    }
    let label_style = if focused {
        Style::new().fg(PRIMARY_FG).bg(BG).bold()
    } else {
        Style::new().fg(PRIMARY_FG).bg(BG)
    };
    spans.push(Span::styled(label.to_string(), label_style));
    if let Some(extra) = detail {
        spans.push(Span::styled(
            format!("  {extra}"),
            Style::new().fg(MUTED_FG).bg(BG),
        ));
    }
    styled_line(spans, width)
}

pub fn modal_buttons_line(buttons: &[(&str, bool)], width: usize) -> Line<'static> {
    let mut spans = Vec::new();
    for (idx, &(label, primary)) in buttons.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled("   ", Style::new().bg(BG)));
        }
        let style = if primary {
            Style::new().fg(RIDE_ORANGE).bg(BG).bold()
        } else {
            Style::new().fg(MUTED_FG).bg(BG)
        };
        spans.push(Span::styled(format!("[ {label} ]"), style));
    }
    styled_line(spans, width)
}
