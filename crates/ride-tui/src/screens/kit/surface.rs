//! Buffer-level borderless elevated surface, soft drop shadow, and backdrop scrim primitives.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, Padding, Widget};
use unicode_width::UnicodeWidthStr;

use super::theme::{SurfaceTheme, ThemeBrightness, lerp_tuple};

#[inline]
pub fn lerp_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> Color {
    let (r, g, b) = lerp_tuple(a, b, t);
    Color::Rgb(r, g, b)
}

#[inline]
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

/// Clears any 2-column CJK glyph whose left half sits at `x - 1` so overwriting `x`
/// never leaves an orphan half-wide symbol on screen.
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

fn guard_rect_edges(buf: &mut Buffer, rect: Rect) {
    let bounds = buf.area;
    let left = rect.left().max(bounds.left());
    let top = rect.top().max(bounds.top());
    let bottom = rect.bottom().min(bounds.bottom());
    for y in top..bottom {
        guard_wide_glyph_at(buf, left, y, bounds);
    }
}

/// Dims underlying `fg + bg` cells toward `theme.scrim_target` while preserving symbols
/// so CJK glyphs never tear and underlying context remains subtly legible.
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
            cell.fg = lerp_rgb(fg, theme.scrim_target, theme.scrim_alpha);
            cell.bg = lerp_rgb(bg, theme.scrim_target, theme.scrim_alpha);
        }
    }
}

/// Renders a 2-column feathered right shadow (symbol-preserving) and a 0.5-row `▀`
/// bottom drop shadow compensating for 1:2 terminal cell aspect ratio.
pub fn paint_card_shadow(buf: &mut Buffer, card_area: Rect, theme: &SurfaceTheme) {
    if card_area.width == 0 || card_area.height == 0 {
        return;
    }
    let bounds = buf.area;
    let (right_alphas, bottom_main, bottom_tip) = match theme.brightness {
        ThemeBrightness::Light => ([0.55_f32, 0.30_f32], 0.52_f32, 0.26_f32),
        ThemeBrightness::Dark => ([0.55_f32, 0.28_f32], 0.55_f32, 0.28_f32),
    };

    for (col_offset, &alpha) in right_alphas.iter().enumerate() {
        let x = card_area.right().saturating_add(col_offset as u16);
        if x >= bounds.right() {
            break;
        }
        let y_start = card_area.top().saturating_add(1).max(bounds.top());
        let y_end = card_area.bottom().min(bounds.bottom());
        for y in y_start..y_end {
            if let Some(cell) = buf.cell_mut((x, y)) {
                let bg = resolve_rgb(cell.bg, theme.canvas_bg_rgb);
                let fg = resolve_rgb(cell.fg, bg);
                cell.bg = lerp_rgb(bg, theme.shadow_tint, alpha);
                cell.fg = lerp_rgb(fg, theme.shadow_tint, alpha);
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
                let alpha = if x >= card_area.right().saturating_add(1) {
                    bottom_tip
                } else {
                    bottom_main
                };
                let shadow_fg = lerp_rgb(underlying_bg, theme.shadow_tint, alpha);
                let preserved_bg = match cell.bg {
                    Color::Reset => Color::Reset,
                    _ => Color::Rgb(underlying_bg.0, underlying_bg.1, underlying_bg.2),
                };
                cell.set_symbol("▀").set_fg(shadow_fg).set_bg(preserved_bg);
                cell.modifier = Modifier::empty();
            }
        }
    }
}

pub fn card_padding(area: Rect) -> Padding {
    let h_pad = if area.width >= 30 {
        2
    } else if area.width >= 12 {
        1
    } else {
        0
    };
    let v_pad = u16::from(area.height >= 8);
    Padding::new(h_pad, h_pad, v_pad, v_pad)
}

/// Paints a borderless opaque card (`Clear` + fill + responsive `Padding::proportional(1)`
/// + optional soft outer drop shadow) and returns its inner content `Rect`.
pub fn paint_borderless_card(
    buf: &mut Buffer,
    area: Rect,
    surface_bg: Color,
    fg: Color,
    cast_shadow: bool,
    theme: &SurfaceTheme,
) -> Rect {
    let clipped = area.intersection(buf.area);
    if clipped.width == 0 || clipped.height == 0 {
        return Rect::ZERO;
    }
    guard_rect_edges(buf, clipped);
    if cast_shadow {
        paint_card_shadow(buf, clipped, theme);
    }
    Clear.render(clipped, buf);
    let block = Block::default()
        .borders(Borders::NONE)
        .padding(card_padding(clipped))
        .style(Style::new().bg(surface_bg).fg(fg));
    let inner = block.inner(clipped);
    block.render(clipped, buf);
    inner
}

/// Paints a seamless two-tone Stained-Glass card (`theme.card_header_bg` upper section
/// directly joined with `body_bg` lower section, unified soft drop shadow, zero border lines).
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

    let pad = card_padding(clipped);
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
            .style(Style::new().bg(theme.card_header_bg).fg(theme.fg_primary))
            .render(header_rect, buf);
    }
    if body_rect.height > 0 {
        Block::default()
            .borders(Borders::NONE)
            .style(Style::new().bg(body_bg).fg(theme.fg_primary))
            .render(body_rect, buf);
    }

    let h_pad = pad.left.min(clipped.width.saturating_sub(1) / 2);
    let top_pad = pad.top.min(header_rect.height.saturating_sub(1));
    let bot_pad = pad.bottom.min(body_rect.height.saturating_sub(1));
    let inner_w = clipped.width.saturating_sub(2 * h_pad).max(1);
    let header_inner = Rect::new(
        header_rect.x + h_pad,
        header_rect.y + top_pad,
        inner_w,
        header_rect.height.saturating_sub(top_pad),
    );
    let body_inner = Rect::new(
        body_rect.x + h_pad,
        body_rect.y,
        inner_w,
        body_rect.height.saturating_sub(bot_pad),
    );
    (header_inner, body_inner)
}
