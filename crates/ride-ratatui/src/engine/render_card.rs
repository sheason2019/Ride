//! Card frame, backdrop scrim, shadow, and CJK edge-guard rendering primitives.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style as RStyle};
use ratatui::widgets::{Block, Borders, Clear, Widget};
use unicode_width::UnicodeWidthStr;

use super::theme::{SurfaceTheme, ThemeBrightness, lerp_tuple};

pub fn guard_wide_glyph_at(buf: &mut Buffer, x: u16, y: u16, bounds: Rect) {
    if x <= bounds.left() || y < bounds.top() || y >= bounds.bottom() {
        return;
    }
    if let Some(prev) = buf.cell((x - 1, y))
        && prev.symbol().width() >= 2
        && let Some(prev_mut) = buf.cell_mut((x - 1, y))
    {
        prev_mut.set_symbol(" ");
    }
}

pub fn guard_rect_edges(buf: &mut Buffer, rect: Rect) {
    let bounds = buf.area;
    let left = rect.left().max(bounds.left());
    let top = rect.top().max(bounds.top());
    let bottom = rect.bottom().min(bounds.bottom());
    for y in top..bottom {
        guard_wide_glyph_at(buf, left, y, bounds);
    }
}

pub fn apply_backdrop_scrim(buf: &mut Buffer, area: Rect, theme: &SurfaceTheme) {
    let bounds = buf.area;
    let clipped = area.intersection(bounds);
    let fg_fallback = match theme.brightness {
        ThemeBrightness::Light => (24, 24, 27),
        ThemeBrightness::Dark => (228, 228, 231),
    };
    for y in clipped.top()..clipped.bottom() {
        for x in clipped.left()..clipped.right() {
            let Some(cell) = buf.cell_mut((x, y)) else {
                continue;
            };
            let fg = resolve_rgb(cell.fg, fg_fallback);
            let bg = resolve_rgb(cell.bg, theme.canvas_bg_rgb);
            let (fr, fg_c, fb) = lerp_tuple(fg, theme.scrim_target, theme.scrim_alpha);
            let (br, bg_c, bb) = lerp_tuple(bg, theme.scrim_target, theme.scrim_alpha);
            cell.fg = Color::Rgb(fr, fg_c, fb);
            cell.bg = Color::Rgb(br, bg_c, bb);
        }
    }
}

pub fn paint_card_shadow(buf: &mut Buffer, card_area: Rect, theme: &SurfaceTheme) {
    if card_area.width == 0 || card_area.height == 0 {
        return;
    }
    let bounds = buf.area;
    let shadow = theme.shadow_color();
    for col_offset in 0..2u16 {
        let x = card_area.right().saturating_add(col_offset);
        if x >= bounds.right() {
            break;
        }
        let y_start = card_area.top().saturating_add(1).max(bounds.top());
        let y_end = card_area.bottom().min(bounds.bottom());
        for y in y_start..y_end {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.bg = shadow;
                cell.fg = shadow;
            }
        }
    }
    let bottom_y = card_area.bottom();
    if bottom_y < bounds.bottom() && bottom_y >= bounds.top() {
        let start_x = card_area.left().saturating_add(1).max(bounds.left());
        let end_x = card_area.right().saturating_add(2).min(bounds.right());
        for x in start_x..end_x {
            guard_wide_glyph_at(buf, x, bottom_y, bounds);
            if let Some(cell) = buf.cell_mut((x, bottom_y)) {
                let underlying_bg = resolve_rgb(cell.bg, theme.canvas_bg_rgb);
                let preserved_bg = match cell.bg {
                    Color::Reset => Color::Reset,
                    _ => Color::Rgb(underlying_bg.0, underlying_bg.1, underlying_bg.2),
                };
                cell.set_symbol("▀").set_fg(shadow).set_bg(preserved_bg);
                cell.modifier = Modifier::empty();
            }
        }
    }
}

pub fn paint_two_tone_card(
    buf: &mut Buffer,
    area: Rect,
    header_outer_h: u16,
    body_bg: Color,
    theme: &SurfaceTheme,
) -> (Rect, Rect) {
    let clipped = area.intersection(buf.area);
    if clipped.width == 0 || clipped.height == 0 {
        return (Rect::ZERO, Rect::ZERO);
    }
    guard_rect_edges(buf, clipped);
    paint_card_shadow(buf, clipped, theme);
    Clear.render(clipped, buf);

    let h_pad = if clipped.width >= 30 {
        2
    } else if clipped.width >= 12 {
        1
    } else {
        0
    };
    let v_pad = u16::from(clipped.height >= 8);
    let header_h = header_outer_h.min(clipped.height);
    let header_rect = Rect::new(clipped.x, clipped.y, clipped.width, header_h);
    let body_rect = Rect::new(
        clipped.x,
        clipped.y + header_h,
        clipped.width,
        clipped.height.saturating_sub(header_h),
    );
    if header_rect.height > 0 {
        Block::default()
            .borders(Borders::NONE)
            .style(RStyle::new().bg(theme.card_header_bg).fg(theme.fg_primary))
            .render(header_rect, buf);
    }
    if body_rect.height > 0 {
        Block::default()
            .borders(Borders::NONE)
            .style(RStyle::new().bg(body_bg).fg(theme.fg_primary))
            .render(body_rect, buf);
    }
    let hp = h_pad.min(clipped.width.saturating_sub(1) / 2);
    let top_pad = v_pad.min(header_rect.height.saturating_sub(1));
    let bot_pad = v_pad.min(body_rect.height.saturating_sub(1));
    let inner_w = clipped.width.saturating_sub(2 * hp).max(1);
    (
        Rect::new(
            header_rect.x + hp,
            header_rect.y + top_pad,
            inner_w,
            header_rect.height.saturating_sub(top_pad),
        ),
        Rect::new(
            body_rect.x + hp,
            body_rect.y,
            inner_w,
            body_rect.height.saturating_sub(bot_pad),
        ),
    )
}

pub fn resolve_rgb(color: Color, fallback: (u8, u8, u8)) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Black => (0, 0, 0),
        Color::Red => (205, 49, 49),
        Color::Green => (13, 188, 121),
        Color::Yellow => (229, 229, 16),
        Color::Blue => (36, 114, 200),
        Color::Magenta => (188, 63, 188),
        Color::Cyan => (17, 168, 205),
        Color::Gray => (204, 204, 204),
        Color::DarkGray => (118, 118, 118),
        Color::LightRed => (241, 76, 76),
        Color::LightGreen => (35, 209, 139),
        Color::LightYellow => (245, 245, 67),
        Color::LightBlue => (59, 142, 234),
        Color::LightMagenta => (214, 112, 214),
        Color::LightCyan => (41, 184, 219),
        Color::White => (255, 255, 255),
        Color::Reset | Color::Indexed(_) => fallback,
    }
}
