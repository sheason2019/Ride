//! Offscreen buffer patching, CJK right-edge wide-glyph clipping, cursor
//! offset placement, and isolated per-viewport `ErrorPane` rendering.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap};
use ride_tui_sdk::types::{FramePatch, decode_color};
use ride_tui_widgets::theme::{BG, ERROR_FG, MUTED_FG, RIDE_ORANGE, TEXT_FG};
use unicode_width::UnicodeWidthStr;

/// Applies an incremental or full [`FramePatch`] onto a route's offscreen buffer.
pub fn apply_frame_patch(buf: &mut Buffer, patch: &FramePatch) {
    let target_area = Rect::new(0, 0, patch.width, patch.height);
    if patch.full_redraw || buf.area != target_area {
        *buf = Buffer::empty(target_area);
    }

    for update in &patch.cells {
        if update.x >= patch.width || update.y >= patch.height {
            continue;
        }
        let fg = decode_color(update.fg);
        let bg = decode_color(update.bg);
        let modifier = Modifier::from_bits_truncate(update.modifiers);
        let width = UnicodeWidthStr::width(update.symbol.as_str()).max(1) as u16;

        let cell = &mut buf[(update.x, update.y)];
        if width >= 2 && update.x.saturating_add(1) >= patch.width {
            cell.set_symbol(" ");
        } else {
            cell.set_symbol(&update.symbol);
        }
        cell.set_fg(fg);
        cell.set_bg(bg);
        cell.modifier = modifier;

        if width >= 2 && update.x.saturating_add(1) < patch.width {
            let trail_end = update.x.saturating_add(width).min(patch.width);
            for tx in (update.x + 1)..trail_end {
                buf[(tx, update.y)].reset();
                buf[(tx, update.y)].set_bg(bg);
            }
        }
    }
}

/// Composites `src` clipped into `viewport` on `dst`, clipping wide CJK glyphs
/// at the right boundary to spaces so they never bleed past the viewport.
pub fn composite_into(src: &Buffer, dst: &mut Buffer, viewport: Rect) {
    let copy_w = viewport.width.min(src.area.width);
    let copy_h = viewport.height.min(src.area.height);

    for dy in 0..copy_h {
        let mut dx = 0u16;
        while dx < copy_w {
            let cell = &src[(dx, dy)];
            let dst_x = viewport.x + dx;
            let dst_y = viewport.y + dy;
            let width = UnicodeWidthStr::width(cell.symbol()).max(1) as u16;

            if width >= 2 && dx.saturating_add(1) >= viewport.width {
                let target = &mut dst[(dst_x, dst_y)];
                target.set_symbol(" ");
                target.set_fg(cell.fg);
                target.set_bg(cell.bg);
                target.modifier = cell.modifier;
                dx += 1;
                continue;
            }

            dst[(dst_x, dst_y)] = cell.clone();
            if width >= 2 {
                let trail_end = dx.saturating_add(width).min(viewport.width);
                for tx in (dx + 1)..trail_end {
                    let trail = &mut dst[(viewport.x + tx, dst_y)];
                    trail.reset();
                    trail.set_bg(cell.bg);
                }
            }
            dx = dx.saturating_add(width);
        }
    }
}

/// Translates a route-local cursor `(cx, cy)` to screen coordinates inside `viewport`.
pub fn place_cursor(frame: &mut Frame, viewport: Rect, cursor: Option<(u16, u16)>) {
    let Some((cx, cy)) = cursor else {
        return;
    };
    if cx < viewport.width && cy < viewport.height {
        frame.set_cursor_position(Position::new(viewport.x + cx, viewport.y + cy));
    }
}

/// Draws an isolated fault panel inside `viewport` without disturbing host chrome
/// or sibling Keep-Alive routes.
pub fn render_error_pane(frame: &mut Frame, viewport: Rect, route_label: &str, message: &str) {
    if viewport.width < 4 || viewport.height < 3 {
        return;
    }
    frame.render_widget(Clear, viewport);
    let summary = message.lines().next().unwrap_or(message);
    let lines = vec![
        Line::from(Span::styled(
            format!("Route `{route_label}` faulted"),
            Style::new().fg(ERROR_FG).bg(BG).bold(),
        )),
        Line::from(vec![
            Span::styled("[R]", Style::new().fg(RIDE_ORANGE).bg(BG).bold()),
            Span::styled(" Reload route   ", Style::new().fg(TEXT_FG).bg(BG)),
            Span::styled("[Ctrl+K]", Style::new().fg(MUTED_FG).bg(BG)),
            Span::styled(" Switch route", Style::new().fg(MUTED_FG).bg(BG)),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            summary.to_string(),
            Style::new().fg(TEXT_FG).bg(BG),
        )),
    ];
    let block = Block::default()
        .title(" Isolated Module Fault ")
        .borders(Borders::ALL)
        .border_style(Style::new().fg(ERROR_FG).bg(BG))
        .style(Style::new().bg(BG));
    Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: true })
        .render(viewport, frame.buffer_mut());
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;
    use ride_tui_sdk::types::{CellUpdate, encode_color};

    #[test]
    fn composite_clips_wide_cjk_glyph_at_right_viewport_edge() {
        let mut offscreen = Buffer::empty(Rect::new(0, 0, 5, 1));
        let patch = FramePatch {
            width: 5,
            height: 1,
            full_redraw: true,
            cursor: None,
            capturing_text_input: false,
            cells: vec![
                CellUpdate {
                    x: 0,
                    y: 0,
                    symbol: "中".into(),
                    fg: encode_color(Color::White),
                    bg: encode_color(Color::Black),
                    modifiers: 0,
                },
                CellUpdate {
                    x: 2,
                    y: 0,
                    symbol: "文".into(),
                    fg: encode_color(Color::White),
                    bg: encode_color(Color::Black),
                    modifiers: 0,
                },
                CellUpdate {
                    x: 4,
                    y: 0,
                    symbol: "字".into(),
                    fg: encode_color(Color::White),
                    bg: encode_color(Color::Black),
                    modifiers: 0,
                },
            ],
        };
        apply_frame_patch(&mut offscreen, &patch);
        assert_eq!(offscreen[(4, 0)].symbol(), " ");

        // Also test compositing a 4-col wide buffer into a 3-col viewport.
        let mut src = Buffer::empty(Rect::new(0, 0, 4, 1));
        src[(0, 0)].set_symbol("你");
        src[(2, 0)].set_symbol("好");
        let mut dst = Buffer::empty(Rect::new(0, 0, 6, 1));
        dst[(3, 0)].set_symbol("X");
        composite_into(&src, &mut dst, Rect::new(0, 0, 3, 1));
        assert_eq!(dst[(0, 0)].symbol(), "你");
        assert_eq!(dst[(2, 0)].symbol(), " ");
        assert_eq!(dst[(3, 0)].symbol(), "X");
    }
}
