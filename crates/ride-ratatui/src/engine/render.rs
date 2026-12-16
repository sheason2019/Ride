//! Synchronous Ratatui buffer painter for the declarative Terminal DOM.

use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style as RStyle};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Widget};
use unicode_width::UnicodeWidthStr;

use super::dom::{NodeId, NodeKind, SurfaceDom};
use super::layout::{LayoutRect, SurfaceLayout};
pub use super::render_card::{
    apply_backdrop_scrim, guard_rect_edges, guard_wide_glyph_at, paint_card_shadow,
    paint_two_tone_card, resolve_rgb,
};
use super::style::{BorderStyle, Style, SurfaceTone, TextAlign, TextWrap};
use super::theme::SurfaceTheme;
use super::widgets::editor::{all_wrapped_rows, cursor_visual_pos};
use super::widgets::markdown::render_lines_at;
use super::widgets::text::{CONTENT_PAD, clip_display_width, fit_ellipsis, wrap_chunks};

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub struct RenderOutput {
    pub cursor: Option<(u16, u16)>,
}

pub fn paint_surface(
    dom: &mut SurfaceDom,
    layout: &SurfaceLayout,
    theme: &SurfaceTheme,
    buf: &mut Buffer,
    viewport: Rect,
    tick_ms: u64,
) -> RenderOutput {
    let mut out = RenderOutput { cursor: None };
    let Some(root_id) = dom.committed.root else {
        return out;
    };
    let focused = dom.committed.focused;
    let inherited_bg = theme.canvas_bg();
    let mut deferred_modals = Vec::new();
    let mut ctx = PaintCtx {
        layout,
        theme,
        buf,
        focused,
        tick_ms,
        deferred_modals: &mut deferred_modals,
        out: &mut out,
    };
    paint_node(dom, &mut ctx, viewport, root_id, inherited_bg);
    for modal_id in deferred_modals {
        paint_modal_node(
            dom, layout, theme, buf, viewport, modal_id, focused, tick_ms, &mut out,
        );
    }
    out
}

struct PaintCtx<'a> {
    layout: &'a SurfaceLayout,
    theme: &'a SurfaceTheme,
    buf: &'a mut Buffer,
    focused: Option<NodeId>,
    tick_ms: u64,
    deferred_modals: &'a mut Vec<NodeId>,
    out: &'a mut RenderOutput,
}

fn paint_node(
    dom: &mut SurfaceDom,
    ctx: &mut PaintCtx<'_>,
    clip: Rect,
    id: NodeId,
    inherited_bg: Color,
) {
    let Some(entry) = dom.committed.nodes.get(&id).cloned() else {
        return;
    };
    if matches!(entry.kind, NodeKind::Modal(_)) {
        ctx.deferred_modals.push(id);
        return;
    }
    let Some(lrect) = ctx.layout.layout_rects.get(&id).copied() else {
        return;
    };
    let clip_bounds = clip.intersection(ctx.buf.area);
    let Some(clipped) = lrect.intersect_rect(clip_bounds) else {
        return;
    };

    let bg = ctx.theme.resolve_bg(entry.style.bg).unwrap_or(inherited_bg);
    let (inner_lrect, Some(inner)) =
        paint_box_frame_clipped(ctx.buf, lrect, clipped, &entry.style, bg, ctx.theme)
    else {
        return;
    };
    let skip_top = (inner.y as i32 - inner_lrect.y).max(0) as usize;
    let is_focused = ctx.focused == Some(id);

    match &entry.kind {
        NodeKind::Box => {
            for &cid in &entry.children {
                paint_node(dom, ctx, inner, cid, bg);
            }
        }
        NodeKind::Text {
            content,
            wrap,
            align,
        } => {
            let rstyle = to_ratatui_style(&entry.style, bg, ctx.theme);
            paint_text(
                ctx.buf,
                inner,
                inner_lrect.width as usize,
                skip_top,
                content,
                *wrap,
                *align,
                rstyle,
                bg,
            );
        }
        NodeKind::RichText { spans, wrap, align } => {
            if skip_top == 0 {
                paint_rich_text(ctx.buf, inner, spans, *wrap, *align, bg, ctx.theme);
            }
        }
        NodeKind::Markdown {
            content, dimmed, ..
        } => {
            let md_theme = ctx.theme.markdown_theme(Some(bg), *dimmed);
            let layout_w = inner_lrect.width.max(1) as usize;
            let lines = dom
                .widgets
                .markdown_caches
                .get_mut(&id)
                .map(|c| c.render(content, layout_w, md_theme, CONTENT_PAD, false))
                .unwrap_or_else(|| render_lines_at(content, layout_w, md_theme, CONTENT_PAD));
            let start = skip_top.min(lines.len());
            let end = (start + inner.height as usize).min(lines.len());
            paint_lines_safe(ctx.buf, inner, &lines[start..end], bg);
        }
        NodeKind::Input(props) => {
            paint_input(
                dom,
                ctx.buf,
                inner,
                id,
                props,
                &entry.style,
                bg,
                ctx.theme,
                is_focused,
                ctx.out,
            );
        }
        NodeKind::List {
            items,
            selected,
            empty_text,
        } => {
            let st = dom.widgets.list_states.entry(id).or_default();
            paint_list(
                ctx.buf,
                inner,
                items,
                *selected,
                empty_text.as_deref(),
                st,
                bg,
                ctx.theme,
                is_focused,
            );
        }
        NodeKind::Collapsible(props) => {
            paint_collapsible(
                dom,
                ctx,
                inner_lrect,
                inner,
                clip_bounds,
                props,
                &entry.children,
                bg,
            );
        }
        NodeKind::Spinner { label, tone } => {
            if skip_top == 0 {
                let frame_idx = ((ctx.tick_ms / 80) as usize) % SPINNER_FRAMES.len();
                let sym = SPINNER_FRAMES[frame_idx];
                let fg = ctx.theme.resolve_fg(*tone);
                let mut spans = vec![Span::styled(sym, RStyle::new().fg(fg).bg(bg).bold())];
                if let Some(lbl) = label {
                    spans.push(Span::styled(format!(" {lbl}"), RStyle::new().fg(fg).bg(bg)));
                }
                paint_lines_safe(ctx.buf, inner, &[Line::from(spans)], bg);
            }
        }
        NodeKind::Divider { label, vertical } => {
            if *vertical || skip_top == 0 {
                paint_divider(
                    ctx.buf,
                    inner,
                    label.as_deref(),
                    *vertical,
                    &entry.style,
                    bg,
                    ctx.theme,
                );
            }
        }
        NodeKind::Modal(_) => {}
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "modal overlay coordinates and focus state map cleanly in one helper"
)]
fn paint_modal_node(
    dom: &mut SurfaceDom,
    layout: &SurfaceLayout,
    theme: &SurfaceTheme,
    buf: &mut Buffer,
    viewport: Rect,
    modal_id: NodeId,
    focused: Option<NodeId>,
    tick_ms: u64,
    out: &mut RenderOutput,
) {
    let Some(entry) = dom.committed.nodes.get(&modal_id).cloned() else {
        return;
    };
    let NodeKind::Modal(props) = &entry.kind else {
        return;
    };
    let Some(&(outer, header_inner, body_inner)) = layout.modal_cards.get(&modal_id) else {
        return;
    };
    let clipped_vp = viewport.intersection(buf.area);
    apply_backdrop_scrim(buf, clipped_vp, theme);
    let (_, _) = paint_two_tone_card(
        buf,
        outer,
        body_inner.y.saturating_sub(outer.y),
        theme.modal_bg,
        theme,
    );

    if header_inner.width > 0 && header_inner.height > 0 {
        let hw = header_inner.width as usize;
        let title = fit_ellipsis(&props.title, hw.saturating_sub(6));
        let mut left = vec![Span::styled(
            title,
            RStyle::new()
                .fg(theme.fg_primary)
                .bg(theme.card_header_bg)
                .bold(),
        )];
        if let Some(sub) = &props.subtitle {
            left.push(Span::styled(
                format!(" · {sub}"),
                RStyle::new().fg(theme.fg_muted).bg(theme.card_header_bg),
            ));
        }
        let right = if props.dismissible {
            vec![Span::styled(
                "Esc",
                RStyle::new().fg(theme.fg_muted).bg(theme.card_header_bg),
            )]
        } else {
            Vec::new()
        };
        let hdr = row_lr_line(left, right, hw, theme.card_header_bg);
        paint_lines_safe(buf, header_inner, &[hdr], theme.card_header_bg);
    }

    let mut nested = Vec::new();
    let mut ctx = PaintCtx {
        layout,
        theme,
        buf,
        focused,
        tick_ms,
        deferred_modals: &mut nested,
        out,
    };
    for &cid in &entry.children {
        paint_node(dom, &mut ctx, body_inner, cid, theme.modal_bg);
    }
}

fn paint_box_frame_clipped(
    buf: &mut Buffer,
    lrect: LayoutRect,
    clipped: Rect,
    style: &Style,
    bg: Color,
    theme: &SurfaceTheme,
) -> (LayoutRect, Option<Rect>) {
    guard_rect_edges(buf, clipped);
    let unclipped = clipped.x as i32 == lrect.x
        && clipped.y as i32 == lrect.y
        && clipped.width == lrect.width
        && clipped.height == lrect.height;
    if style.shadow && unclipped {
        paint_card_shadow(buf, clipped, theme);
    }
    if style.bg != SurfaceTone::Transparent {
        Clear.render(clipped, buf);
        for y in clipped.top()..clipped.bottom() {
            for x in clipped.left()..clipped.right() {
                if let Some(cell) = buf.cell_mut((x, y)) {
                    cell.set_bg(bg);
                }
            }
        }
    }
    if style.border != BorderStyle::None && lrect.width >= 2 && lrect.height >= 2 {
        let set = match style.border {
            BorderStyle::Plain | BorderStyle::None => border::PLAIN,
            BorderStyle::Rounded => border::ROUNDED,
            BorderStyle::Double => border::DOUBLE,
            BorderStyle::Thick => border::THICK,
        };
        let bstyle = RStyle::new().fg(theme.resolve_fg(style.border_tone)).bg(bg);
        let lx = lrect.x;
        let rx = lrect.x + lrect.width as i32 - 1;
        let ty = lrect.y;
        let by = lrect.y + lrect.height as i32 - 1;
        let (cl, cr) = (clipped.left() as i32, clipped.right() as i32);
        let (ct, cb) = (clipped.top() as i32, clipped.bottom() as i32);
        let set_cell = |buf: &mut Buffer, x: i32, y: i32, sym: &str| {
            if let Some(cell) = buf.cell_mut((x as u16, y as u16)) {
                cell.set_symbol(sym).set_style(bstyle);
            }
        };
        if ty >= ct && ty < cb {
            for x in cl.max(lx)..cr.min(rx + 1) {
                let sym = if x == lx {
                    set.top_left
                } else if x == rx {
                    set.top_right
                } else {
                    set.horizontal_top
                };
                set_cell(buf, x, ty, sym);
            }
            if let Some(t) = &style.border_title {
                let title = format!(" {t} ");
                let mut tx = lx + 2;
                for ch in title.chars() {
                    let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0) as i32;
                    if cw == 0 {
                        continue;
                    }
                    if tx + cw > rx {
                        break;
                    }
                    if tx >= cl && tx + cw <= cr {
                        let mut s = [0u8; 4];
                        set_cell(buf, tx, ty, ch.encode_utf8(&mut s));
                    }
                    tx += cw;
                }
            }
        }
        if by > ty && by >= ct && by < cb {
            for x in cl.max(lx)..cr.min(rx + 1) {
                let sym = if x == lx {
                    set.bottom_left
                } else if x == rx {
                    set.bottom_right
                } else {
                    set.horizontal_bottom
                };
                set_cell(buf, x, by, sym);
            }
        }
        if lx >= cl && lx < cr {
            for y in ct.max(ty + 1)..cb.min(by) {
                set_cell(buf, lx, y, set.vertical_left);
            }
        }
        if rx > lx && rx >= cl && rx < cr {
            for y in ct.max(ty + 1)..cb.min(by) {
                set_cell(buf, rx, y, set.vertical_right);
            }
        }
    }
    let inner_lrect = lrect.inset(style);
    let inner_clip = inner_lrect.intersect_rect(clipped);
    (inner_lrect, inner_clip)
}

#[allow(
    clippy::too_many_arguments,
    reason = "text painter supports clipped top offset and full layout width"
)]
fn paint_text(
    buf: &mut Buffer,
    area: Rect,
    layout_w: usize,
    skip_top: usize,
    content: &str,
    wrap: TextWrap,
    align: TextAlign,
    rstyle: RStyle,
    bg: Color,
) {
    let w = layout_w.max(1);
    let lines: Vec<Line<'static>> = match wrap {
        TextWrap::Wrap => content
            .split('\n')
            .flat_map(|hard| wrap_chunks(hard, w))
            .map(|chunk| Line::from(Span::styled(chunk, rstyle)))
            .collect(),
        TextWrap::Truncate => content
            .split('\n')
            .map(|hard| Line::from(Span::styled(fit_ellipsis(hard, w), rstyle)))
            .collect(),
        TextWrap::NoWrap => content
            .split('\n')
            .map(|hard| Line::from(Span::styled(clip_display_width(hard, w), rstyle)))
            .collect(),
    };
    let visible: Vec<Line<'static>> = lines
        .into_iter()
        .skip(skip_top)
        .take(area.height as usize)
        .collect();
    let alignment = match align {
        TextAlign::Left => Alignment::Left,
        TextAlign::Center => Alignment::Center,
        TextAlign::Right => Alignment::Right,
    };
    let mut temp = Buffer::empty(Rect::new(0, 0, area.width, area.height));
    Paragraph::new(visible)
        .alignment(alignment)
        .style(RStyle::new().bg(bg))
        .render(temp.area, &mut temp);
    blit_safe(&temp, buf, area);
}

fn paint_rich_text(
    buf: &mut Buffer,
    area: Rect,
    spans: &[super::style::TextSpan],
    wrap: TextWrap,
    align: TextAlign,
    bg: Color,
    theme: &SurfaceTheme,
) {
    let w = area.width as usize;
    let rspans: Vec<Span<'static>> = spans
        .iter()
        .map(|sp| {
            let fg = theme.resolve_fg(sp.fg);
            let sbg = theme.resolve_bg(sp.bg).unwrap_or(bg);
            let mut st = RStyle::new().fg(fg).bg(sbg);
            if sp.bold {
                st = st.add_modifier(Modifier::BOLD);
            }
            if sp.italic {
                st = st.add_modifier(Modifier::ITALIC);
            }
            if sp.dim {
                st = st.add_modifier(Modifier::DIM);
            }
            if sp.underline {
                st = st.add_modifier(Modifier::UNDERLINED);
            }
            Span::styled(sp.text.clone(), st)
        })
        .collect();
    let rspans = if wrap == TextWrap::Truncate {
        clip_spans(rspans, w)
    } else {
        rspans
    };
    let line = Line::from(rspans);
    let _ = wrap;
    let alignment = match align {
        TextAlign::Left => Alignment::Left,
        TextAlign::Center => Alignment::Center,
        TextAlign::Right => Alignment::Right,
    };
    let mut temp = Buffer::empty(Rect::new(0, 0, area.width, area.height));
    Paragraph::new(vec![line])
        .alignment(alignment)
        .style(RStyle::new().bg(bg))
        .render(temp.area, &mut temp);
    if w > 0 {
        blit_safe(&temp, buf, area);
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "input painter requires DOM widgets, area, props, style, theme, focus, and cursor output"
)]
fn paint_input(
    dom: &mut SurfaceDom,
    buf: &mut Buffer,
    area: Rect,
    id: NodeId,
    props: &super::dom::InputProps,
    style: &Style,
    bg: Color,
    theme: &SurfaceTheme,
    is_focused: bool,
    out: &mut RenderOutput,
) {
    let w = area.width.max(1) as usize;
    let h = area.height.max(1) as usize;
    let ed = dom.widgets.editors.entry(id).or_default();
    ed.text_width = w;
    if ed.input != props.value && !is_focused {
        ed.set_text(props.value.clone());
    }
    ed.sync_scroll(h);

    let rstyle = to_ratatui_style(style, bg, theme);
    if ed.input.is_empty() && !props.placeholder.is_empty() && !is_focused {
        paint_text(
            buf,
            area,
            w,
            0,
            &props.placeholder,
            TextWrap::Truncate,
            TextAlign::Left,
            RStyle::new().fg(theme.fg_muted).bg(bg),
            bg,
        );
        return;
    }

    let rendered = if props.password {
        "•".repeat(ed.input.chars().count())
    } else {
        ed.input.clone()
    };
    let rows = all_wrapped_rows(&rendered, w);
    let lines: Vec<Line<'static>> = rows
        .into_iter()
        .skip(ed.scroll)
        .take(h)
        .map(|r| Line::from(Span::styled(r, rstyle)))
        .collect();
    paint_lines_safe(buf, area, &lines, bg);

    if is_focused {
        let (vis_r, vis_c) = cursor_visual_pos(&rendered, ed.cursor, w);
        let rel_r = vis_r.saturating_sub(ed.scroll);
        if rel_r < h {
            let cx = area.x + (vis_c as u16).min(area.width.saturating_sub(1));
            let cy = area.y + (rel_r as u16);
            out.cursor = Some((cx, cy));
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "list painter tracks buffer, area, items, selection, empty placeholder, scroll, theme, and focus"
)]
fn paint_list(
    buf: &mut Buffer,
    area: Rect,
    items: &[super::widgets::list::ListItemData],
    selected: Option<u32>,
    empty_text: Option<&str>,
    st: &mut super::widgets::list::ListState,
    bg: Color,
    theme: &SurfaceTheme,
    focused: bool,
) {
    let w = area.width as usize;
    let h = area.height as usize;
    if items.is_empty() {
        let msg = empty_text.unwrap_or("（空）");
        paint_text(
            buf,
            area,
            w,
            0,
            msg,
            TextWrap::Truncate,
            TextAlign::Left,
            RStyle::new().fg(theme.fg_muted).bg(bg),
            bg,
        );
        return;
    }
    let sel = selected.unwrap_or(0).min((items.len() - 1) as u32) as usize;
    let top = st.clamp_scroll(sel, items.len(), h.max(1));
    let mut lines = Vec::with_capacity(h);
    for (idx, item) in items.iter().enumerate().skip(top).take(h) {
        let picked = selected.is_some() && idx == sel;
        let row_bg = if picked { theme.row_focus_bg } else { bg };
        let rail = if picked && focused {
            Span::styled("┃ ", RStyle::new().fg(theme.accent).bg(row_bg).bold())
        } else if picked {
            Span::styled("▸ ", RStyle::new().fg(theme.accent).bg(row_bg))
        } else {
            Span::styled("  ", RStyle::new().bg(row_bg))
        };
        let fg = if item.disabled {
            theme.fg_muted
        } else {
            theme.fg_primary
        };
        let lbl_st = if picked {
            RStyle::new().fg(fg).bg(row_bg).bold()
        } else {
            RStyle::new().fg(fg).bg(row_bg)
        };
        let mut left = vec![rail, Span::styled(item.label.clone(), lbl_st)];
        if let Some(sub) = &item.subtitle {
            left.push(Span::styled(
                format!("  {sub}"),
                RStyle::new().fg(theme.fg_muted).bg(row_bg),
            ));
        }
        let right = match &item.badge {
            Some(b) => vec![Span::styled(
                b.clone(),
                RStyle::new()
                    .fg(theme.resolve_fg(item.badge_tone))
                    .bg(row_bg),
            )],
            None => Vec::new(),
        };
        lines.push(row_lr_line(left, right, w, row_bg));
    }
    paint_lines_safe(buf, area, &lines, bg);
}

#[allow(
    clippy::too_many_arguments,
    reason = "collapsible painter tracks DOM, layout, clip bounds, header/body rects, and bg"
)]
fn paint_collapsible(
    dom: &mut SurfaceDom,
    ctx: &mut PaintCtx<'_>,
    inner_lrect: LayoutRect,
    inner: Rect,
    clip_bounds: Rect,
    props: &super::dom::CollapsibleProps,
    children: &[NodeId],
    bg: Color,
) {
    let w = inner.width as usize;
    if inner_lrect.y >= clip_bounds.top() as i32 && inner_lrect.y < clip_bounds.bottom() as i32 {
        let arrow = if props.collapsed { "▸ " } else { "▾ " };
        let mut left = vec![
            Span::styled(arrow, RStyle::new().fg(ctx.theme.accent).bg(bg).bold()),
            Span::styled(
                props.header.clone(),
                RStyle::new().fg(ctx.theme.fg_primary).bg(bg).bold(),
            ),
        ];
        if let Some(sum) = &props.summary {
            left.push(Span::styled(
                format!("  {sum}"),
                RStyle::new().fg(ctx.theme.fg_muted).bg(bg),
            ));
        }
        let right = match &props.badge {
            Some(b) => vec![Span::styled(
                b.clone(),
                RStyle::new()
                    .fg(ctx.theme.resolve_fg(props.badge_tone))
                    .bg(bg),
            )],
            None => Vec::new(),
        };
        let hdr_rect = Rect::new(inner.x, inner_lrect.y as u16, inner.width, 1);
        paint_lines_safe(ctx.buf, hdr_rect, &[row_lr_line(left, right, w, bg)], bg);
    }

    if !props.collapsed {
        let body_lrect = LayoutRect {
            x: inner_lrect.x,
            y: inner_lrect.y + 1,
            width: inner_lrect.width,
            height: inner_lrect.height.saturating_sub(1),
        };
        if let Some(body) = body_lrect.intersect_rect(clip_bounds) {
            for &cid in children {
                paint_node(dom, ctx, body, cid, bg);
            }
        }
    }
}

fn paint_divider(
    buf: &mut Buffer,
    area: Rect,
    label: Option<&str>,
    vertical: bool,
    style: &Style,
    bg: Color,
    theme: &SurfaceTheme,
) {
    let color = theme.resolve_fg(style.fg);
    let st = RStyle::new().fg(color).bg(bg);
    if vertical {
        let lines: Vec<Line<'static>> = (0..area.height)
            .map(|_| Line::from(Span::styled("│", st)))
            .collect();
        paint_lines_safe(buf, area, &lines, bg);
        return;
    }
    let w = area.width as usize;
    let text = match label {
        Some(l) if w > l.width() + 4 => {
            let rem = w - l.width() - 2;
            let left = rem / 2;
            format!("{} {} {}", "─".repeat(left), l, "─".repeat(rem - left))
        }
        _ => "─".repeat(w),
    };
    paint_lines_safe(buf, area, &[Line::from(Span::styled(text, st))], bg);
}

pub fn paint_lines_safe(buf: &mut Buffer, area: Rect, lines: &[Line<'static>], bg: Color) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let mut temp = Buffer::empty(Rect::new(0, 0, area.width, area.height));
    Paragraph::new(lines.to_vec())
        .style(RStyle::new().bg(bg))
        .render(temp.area, &mut temp);
    blit_safe(&temp, buf, area);
}

/// Composites `src` (with local coordinates `(0,0)`) into `dst` at `viewport`
/// while clipping any 2-column CJK glyph on the right edge to a space so
/// odd-width viewports never bleed half-wide glyphs.
pub fn blit_safe(src: &Buffer, dst: &mut Buffer, viewport: Rect) {
    let clipped = viewport.intersection(dst.area);
    let copy_w = clipped.width.min(src.area.width);
    let copy_h = clipped.height.min(src.area.height);
    for dy in 0..copy_h {
        let mut dx = 0u16;
        while dx < copy_w {
            let cell = &src[(dx, dy)];
            let dst_x = clipped.x + dx;
            let dst_y = clipped.y + dy;
            let width = cell.symbol().width().max(1) as u16;
            if width >= 2 && dx.saturating_add(1) >= clipped.width {
                if let Some(target) = dst.cell_mut((dst_x, dst_y)) {
                    target.set_symbol(" ");
                    target.set_fg(cell.fg);
                    target.set_bg(cell.bg);
                    target.modifier = cell.modifier;
                }
                dx += 1;
                continue;
            }
            if let Some(target) = dst.cell_mut((dst_x, dst_y)) {
                *target = cell.clone();
            }
            if width >= 2 {
                let trail_end = dx.saturating_add(width).min(clipped.width);
                for tx in (dx + 1)..trail_end {
                    if let Some(trail) = dst.cell_mut((clipped.x + tx, dst_y)) {
                        trail.reset();
                        trail.set_bg(cell.bg);
                    }
                }
            }
            dx = dx.saturating_add(width);
        }
    }
}

pub fn row_lr_line(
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
        spans.push(Span::styled(" ".repeat(gap), RStyle::new().bg(row_bg)));
    }
    if show_right {
        spans.extend(right);
    }
    Line::from(spans)
}

fn clip_spans(spans: Vec<Span<'static>>, max_w: usize) -> Vec<Span<'static>> {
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

fn to_ratatui_style(style: &Style, bg: Color, theme: &SurfaceTheme) -> RStyle {
    let mut st = RStyle::new().fg(theme.resolve_fg(style.fg)).bg(bg);
    if style.bold {
        st = st.add_modifier(Modifier::BOLD);
    }
    if style.italic {
        st = st.add_modifier(Modifier::ITALIC);
    }
    if style.dim {
        st = st.add_modifier(Modifier::DIM);
    }
    if style.underline {
        st = st.add_modifier(Modifier::UNDERLINED);
    }
    st
}
