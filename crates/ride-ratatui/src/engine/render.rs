//! Synchronous Ratatui buffer painter for the declarative Terminal DOM.

use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style as RStyle};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Widget};
use unicode_width::UnicodeWidthStr;

use super::dom::{NodeId, NodeKind, SurfaceDom};
use super::layout::SurfaceLayout;
use super::style::{BorderStyle, Style, SurfaceTone, TextAlign, TextWrap};
use super::theme::{SurfaceTheme, ThemeBrightness, lerp_tuple};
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
    let Some(rect) = ctx.layout.rects.get(&id).copied() else {
        return;
    };
    let clipped = rect.intersection(clip).intersection(ctx.buf.area);
    if clipped.width == 0 || clipped.height == 0 {
        return;
    }

    let bg = ctx.theme.resolve_bg(entry.style.bg).unwrap_or(inherited_bg);
    let inner = paint_box_frame(ctx.buf, clipped, &entry.style, bg, ctx.theme);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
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
            paint_text(ctx.buf, inner, content, *wrap, *align, rstyle, bg);
        }
        NodeKind::RichText { spans, wrap, align } => {
            paint_rich_text(ctx.buf, inner, spans, *wrap, *align, bg, ctx.theme);
        }
        NodeKind::Markdown {
            content, dimmed, ..
        } => {
            let md_theme = ctx.theme.markdown_theme(Some(bg), *dimmed);
            let lines = dom
                .widgets
                .markdown_caches
                .get_mut(&id)
                .map(|c| c.render(content, inner.width as usize, md_theme, CONTENT_PAD, false))
                .unwrap_or_else(|| {
                    render_lines_at(content, inner.width as usize, md_theme, CONTENT_PAD)
                });
            paint_lines_safe(ctx.buf, inner, &lines, bg);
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
        NodeKind::VirtualList(props) => {
            if let Some(st) = dom.widgets.vlist_states.get(&id).cloned() {
                let (req_start, req_end) = st
                    .last_reported_range
                    .map(|(s, e, _)| (s, e))
                    .unwrap_or((0, props.total_count.min(32)));
                for idx in req_start..req_end {
                    if let Some(&slot_id) = entry.virtual_slots.get(&idx) {
                        paint_node(dom, ctx, inner, slot_id, bg);
                    }
                }
            }
        }
        NodeKind::Collapsible(props) => {
            paint_collapsible(dom, ctx, inner, props, &entry.children, bg);
        }
        NodeKind::Spinner { label, tone } => {
            let frame_idx = ((ctx.tick_ms / 80) as usize) % SPINNER_FRAMES.len();
            let sym = SPINNER_FRAMES[frame_idx];
            let fg = ctx.theme.resolve_fg(*tone);
            let mut spans = vec![Span::styled(sym, RStyle::new().fg(fg).bg(bg).bold())];
            if let Some(lbl) = label {
                spans.push(Span::styled(format!(" {lbl}"), RStyle::new().fg(fg).bg(bg)));
            }
            paint_lines_safe(ctx.buf, inner, &[Line::from(spans)], bg);
        }
        NodeKind::Divider { label, vertical } => {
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

fn paint_box_frame(
    buf: &mut Buffer,
    area: Rect,
    style: &Style,
    bg: Color,
    theme: &SurfaceTheme,
) -> Rect {
    guard_rect_edges(buf, area);
    if style.shadow {
        paint_card_shadow(buf, area, theme);
    }
    if style.bg != SurfaceTone::Transparent {
        Clear.render(area, buf);
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                if let Some(cell) = buf.cell_mut((x, y)) {
                    cell.set_bg(bg);
                }
            }
        }
    }
    let mut block = Block::default().style(RStyle::new().bg(bg));
    if style.border != BorderStyle::None {
        let btype = match style.border {
            BorderStyle::Plain | BorderStyle::None => BorderType::Plain,
            BorderStyle::Rounded => BorderType::Rounded,
            BorderStyle::Double => BorderType::Double,
            BorderStyle::Thick => BorderType::Thick,
        };
        block = block
            .borders(Borders::ALL)
            .border_type(btype)
            .border_style(RStyle::new().fg(theme.resolve_fg(style.border_tone)).bg(bg));
        if let Some(t) = &style.border_title {
            block = block.title(format!(" {t} "));
        }
    }
    let inner = block.inner(area);
    block.render(area, buf);
    Rect::new(
        inner.x + style.padding.left,
        inner.y + style.padding.top,
        inner
            .width
            .saturating_sub(style.padding.left + style.padding.right),
        inner
            .height
            .saturating_sub(style.padding.top + style.padding.bottom),
    )
}

fn paint_text(
    buf: &mut Buffer,
    area: Rect,
    content: &str,
    wrap: TextWrap,
    align: TextAlign,
    rstyle: RStyle,
    bg: Color,
) {
    let w = area.width as usize;
    let lines: Vec<Line<'static>> = match wrap {
        TextWrap::Wrap => content
            .split('\n')
            .flat_map(|hard| wrap_chunks(hard, w.max(1)))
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
    let alignment = match align {
        TextAlign::Left => Alignment::Left,
        TextAlign::Center => Alignment::Center,
        TextAlign::Right => Alignment::Right,
    };
    let mut temp = Buffer::empty(Rect::new(0, 0, area.width, area.height));
    Paragraph::new(lines)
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

fn paint_collapsible(
    dom: &mut SurfaceDom,
    ctx: &mut PaintCtx<'_>,
    inner: Rect,
    props: &super::dom::CollapsibleProps,
    children: &[NodeId],
    bg: Color,
) {
    let w = inner.width as usize;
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
    let hdr_rect = Rect::new(inner.x, inner.y, inner.width, 1);
    paint_lines_safe(ctx.buf, hdr_rect, &[row_lr_line(left, right, w, bg)], bg);

    if !props.collapsed && inner.height > 1 {
        let body = Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 1);
        for &cid in children {
            paint_node(dom, ctx, body, cid, bg);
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
