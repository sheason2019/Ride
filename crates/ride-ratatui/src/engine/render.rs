//! Synchronous Ratatui buffer painter for the declarative Terminal DOM.

use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style as RStyle};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Widget};
use unicode_width::UnicodeWidthStr;

use super::dom::{NodeId, NodeKind, SurfaceDom};
use super::focus::{HoverTarget, resolve_hover_target};
use super::layout::{LayoutRect, SurfaceLayout};
pub use super::render_card::{
    apply_backdrop_scrim, guard_rect_edges, guard_wide_glyph_at, paint_card_shadow,
    paint_two_tone_card, resolve_rgb,
};
use super::style::{BorderStyle, Dimension, Style, SurfaceTone, TextAlign, TextWrap, Tone};
use super::theme::{SurfaceTheme, ThemeBrightness};
use super::widgets::editor::{all_wrapped_rows, cursor_visual_pos};
use super::widgets::text::{clip_display_width, fit_ellipsis, wrap_chunks};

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
    let hover = resolve_hover_target(dom, layout);
    let inherited_bg = theme.canvas_bg();
    let mut deferred_modals = Vec::new();
    {
        let mut ctx = PaintCtx {
            layout,
            theme,
            buf,
            focused,
            hover: &hover,
            tick_ms,
            deferred_modals: &mut deferred_modals,
            out: &mut out,
        };
        paint_node(
            dom,
            &mut ctx,
            viewport,
            root_id,
            inherited_bg,
            HoverState::default(),
        );
    }
    for modal_id in deferred_modals {
        let mut nested = Vec::new();
        let mut modal_ctx = PaintCtx {
            layout,
            theme,
            buf,
            focused,
            hover: &hover,
            tick_ms,
            deferred_modals: &mut nested,
            out: &mut out,
        };
        paint_modal_node(dom, &mut modal_ctx, viewport, modal_id);
    }
    out
}

struct PaintCtx<'a> {
    layout: &'a SurfaceLayout,
    theme: &'a SurfaceTheme,
    buf: &'a mut Buffer,
    focused: Option<NodeId>,
    hover: &'a HoverTarget,
    tick_ms: u64,
    deferred_modals: &'a mut Vec<NodeId>,
    out: &'a mut RenderOutput,
}

#[derive(Clone, Copy, Default)]
struct HoverState {
    fg: bool,
    surface: bool,
}

impl HoverState {
    fn any(self) -> bool {
        self.fg || self.surface
    }
}

fn resolve_node_hover(
    entry: &super::dom::NodeEntry,
    id: NodeId,
    host_vnode: bool,
    hover: &HoverTarget,
    inherited_bg: Color,
    ancestor: HoverState,
    theme: &SurfaceTheme,
) -> (HoverState, Color) {
    let self_hovered = match hover {
        HoverTarget::SemanticId(hid) => entry.style.id.as_deref() == Some(hid.as_str()),
        HoverTarget::Node(nid) => *nid == id,
        _ => false,
    };
    let uses_surface = entry.style.hover_surface
        || entry.style.bg == SurfaceTone::Cta
        || (!host_vnode
            && matches!(entry.kind, NodeKind::RichText { .. })
            && entry.style.width == Dimension::Percent(100.0));
    let self_surface = self_hovered && uses_surface;
    let hstate = HoverState {
        fg: ancestor.fg || (self_hovered && !uses_surface),
        surface: ancestor.surface || self_surface,
    };
    let bg = match theme.resolve_bg(entry.style.bg) {
        Some(explicit) if hstate.surface => theme.hover_bg_for(explicit),
        Some(explicit) => explicit,
        None if self_surface => theme.hover_bg_for(inherited_bg),
        None => inherited_bg,
    };
    (hstate, bg)
}

fn paint_node(
    dom: &mut SurfaceDom,
    ctx: &mut PaintCtx<'_>,
    clip: Rect,
    id: NodeId,
    inherited_bg: Color,
    ancestor: HoverState,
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

    let (hstate, bg) = resolve_node_hover(
        &entry,
        id,
        dom.host_vnode,
        ctx.hover,
        inherited_bg,
        ancestor,
        ctx.theme,
    );
    let (inner_lrect, Some(inner)) =
        paint_box_frame_clipped(ctx.buf, lrect, clipped, &entry.style, bg, hstate, ctx.theme)
    else {
        return;
    };
    let skip_top = (inner.y as i32 - inner_lrect.y).max(0) as usize;
    let is_focused = ctx.focused == Some(id);

    match &entry.kind {
        NodeKind::Box => {
            for &cid in &entry.children {
                paint_node(dom, ctx, inner, cid, bg, hstate);
            }
        }
        NodeKind::Text {
            content,
            wrap,
            align,
        } => {
            let rstyle = to_ratatui_style(&entry.style, bg, hstate.fg, ctx.theme);
            paint_text(
                ctx.buf,
                inner,
                inner_lrect.width as usize,
                skip_top,
                content,
                TextPaint {
                    wrap: *wrap,
                    align: *align,
                    style: rstyle,
                    bg,
                },
            );
        }
        NodeKind::RichText { spans, wrap, align } => {
            if skip_top == 0 {
                paint_rich_text(
                    ctx.buf,
                    inner,
                    spans,
                    *wrap,
                    *align,
                    (bg, hstate),
                    ctx.theme,
                );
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
                .entry(id)
                .or_default()
                .render(content, layout_w, md_theme, 0, false);
            let start = skip_top.min(lines.len());
            let end = (start + inner.height as usize).min(lines.len());
            paint_lines_safe(ctx.buf, inner, &lines[start..end], bg);
        }
        NodeKind::Input(props) => {
            paint_input(dom, ctx, inner, id, props, &entry.style, (bg, hstate.fg));
        }
        NodeKind::List {
            items,
            selected,
            empty_text,
        } => {
            let st = dom.widgets.list_states.entry(id).or_default();
            paint_list(
                ctx,
                (id, inner),
                items,
                *selected,
                empty_text.as_deref(),
                st,
                (bg, is_focused),
            );
        }
        NodeKind::Collapsible(props) => {
            paint_collapsible(
                dom,
                ctx,
                id,
                (inner_lrect, inner, clip_bounds),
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
                    (&entry.style, bg, hstate.fg, ctx.theme, ctx.tick_ms),
                );
            }
        }
        NodeKind::Modal(_) => {}
    }
}

fn paint_modal_node(
    dom: &mut SurfaceDom,
    ctx: &mut PaintCtx<'_>,
    viewport: Rect,
    modal_id: NodeId,
) {
    let Some(entry) = dom.committed.nodes.get(&modal_id).cloned() else {
        return;
    };
    let NodeKind::Modal(props) = &entry.kind else {
        return;
    };
    let Some(&(outer, header_inner, body_inner)) = ctx.layout.modal_cards.get(&modal_id) else {
        return;
    };
    let clipped_vp = viewport.intersection(ctx.buf.area);
    apply_backdrop_scrim(ctx.buf, clipped_vp, ctx.theme);
    let (_, _) = paint_two_tone_card(
        ctx.buf,
        outer,
        body_inner.y.saturating_sub(outer.y),
        ctx.theme.modal_bg,
        ctx.theme,
    );

    if header_inner.width > 0 && header_inner.height > 0 {
        let hw = header_inner.width as usize;
        let title = fit_ellipsis(&props.title, hw.saturating_sub(6));
        let mut left = vec![Span::styled(
            title,
            RStyle::new()
                .fg(ctx.theme.fg_primary)
                .bg(ctx.theme.card_header_bg)
                .bold(),
        )];
        if let Some(sub) = &props.subtitle {
            left.push(Span::styled(
                format!(" · {sub}"),
                RStyle::new()
                    .fg(ctx.theme.fg_muted)
                    .bg(ctx.theme.card_header_bg),
            ));
        }
        let right = if props.dismissible {
            let close_hovered =
                matches!(ctx.hover, HoverTarget::ModalClose(mid) if *mid == modal_id);
            let cbg = ctx.theme.card_header_bg;
            let cfg = ctx.theme.resolve_fg_hover(Tone::Muted, close_hovered);
            let lbl = if hw >= 10 { " Esc " } else { "Esc" };
            vec![Span::styled(lbl, RStyle::new().fg(cfg).bg(cbg))]
        } else {
            Vec::new()
        };
        let hdr = row_lr_line(left, right, hw, ctx.theme.card_header_bg);
        paint_lines_safe(ctx.buf, header_inner, &[hdr], ctx.theme.card_header_bg);
    }

    let modal_bg = ctx.theme.modal_bg;
    for &cid in &entry.children {
        paint_node(dom, ctx, body_inner, cid, modal_bg, HoverState::default());
    }
}

fn paint_box_frame_clipped(
    buf: &mut Buffer,
    lrect: LayoutRect,
    clipped: Rect,
    style: &Style,
    bg: Color,
    hstate: HoverState,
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
    if style.bg != SurfaceTone::Transparent || hstate.surface {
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
        let border_fg = if style.border_tone == Tone::Muted {
            if hstate.fg {
                theme.fg_secondary
            } else {
                theme.border
            }
        } else {
            theme.resolve_fg_hover(style.border_tone, hstate.fg)
        };
        let bstyle = RStyle::new().fg(border_fg).bg(bg);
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

#[derive(Clone, Copy)]
struct TextPaint {
    wrap: TextWrap,
    align: TextAlign,
    style: RStyle,
    bg: Color,
}

fn paint_text(
    buf: &mut Buffer,
    area: Rect,
    layout_w: usize,
    skip_top: usize,
    content: &str,
    tp: TextPaint,
) {
    let w = layout_w.max(1);
    let lines: Vec<Line<'static>> = match tp.wrap {
        TextWrap::Wrap => content
            .split('\n')
            .flat_map(|hard| wrap_chunks(hard, w))
            .map(|chunk| Line::from(Span::styled(chunk, tp.style)))
            .collect(),
        TextWrap::Truncate => content
            .split('\n')
            .map(|hard| Line::from(Span::styled(fit_ellipsis(hard, w), tp.style)))
            .collect(),
        TextWrap::NoWrap => content
            .split('\n')
            .map(|hard| Line::from(Span::styled(clip_display_width(hard, w), tp.style)))
            .collect(),
    };
    let visible: Vec<Line<'static>> = lines
        .into_iter()
        .skip(skip_top)
        .take(area.height as usize)
        .collect();
    let alignment = match tp.align {
        TextAlign::Left => Alignment::Left,
        TextAlign::Center => Alignment::Center,
        TextAlign::Right => Alignment::Right,
    };
    let mut temp = Buffer::empty(Rect::new(0, 0, area.width, area.height));
    Paragraph::new(visible)
        .alignment(alignment)
        .style(RStyle::new().bg(tp.bg))
        .render(temp.area, &mut temp);
    blit_safe(&temp, buf, area);
}

fn paint_rich_text(
    buf: &mut Buffer,
    area: Rect,
    spans: &[super::style::TextSpan],
    wrap: TextWrap,
    align: TextAlign,
    (bg, hstate): (Color, HoverState),
    theme: &SurfaceTheme,
) {
    let w = area.width as usize;
    let rspans: Vec<Span<'static>> = spans
        .iter()
        .map(|sp| {
            let fg = theme.resolve_fg_hover(sp.fg, hstate.fg);
            let sbg = match theme.resolve_bg(sp.bg) {
                Some(explicit) if hstate.surface => theme.hover_bg_for(explicit),
                Some(explicit) => explicit,
                None => bg,
            };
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
            let text = if sp.hover_only && !hstate.any() {
                " ".repeat(sp.text.width())
            } else {
                sp.text.clone()
            };
            Span::styled(text, st)
        })
        .collect();
    let rspans = if wrap == TextWrap::Truncate {
        clip_spans(rspans, w)
    } else {
        rspans
    };
    let line = Line::from(rspans);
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

fn paint_input(
    dom: &mut SurfaceDom,
    ctx: &mut PaintCtx<'_>,
    area: Rect,
    id: NodeId,
    props: &super::dom::InputProps,
    style: &Style,
    (bg, hovered): (Color, bool),
) {
    let is_focused = ctx.focused == Some(id);
    let w = area.width.max(1) as usize;
    let h = area.height.max(1) as usize;
    let ed = dom.widgets.editors.entry(id).or_default();
    ed.text_width = w;
    if ed.input != props.value && !is_focused {
        ed.set_text(props.value.clone());
    }
    ed.sync_scroll(h);

    let rstyle = to_ratatui_style(style, bg, hovered, ctx.theme);
    if ed.input.is_empty() && !props.placeholder.is_empty() {
        paint_text(
            ctx.buf,
            area,
            w,
            0,
            &props.placeholder,
            TextPaint {
                wrap: TextWrap::Truncate,
                align: TextAlign::Left,
                style: RStyle::new()
                    .fg(ctx.theme.resolve_fg_hover(Tone::Muted, hovered))
                    .bg(bg),
                bg,
            },
        );
        if is_focused {
            ctx.out.cursor = Some((area.x, area.y));
        }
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
    paint_lines_safe(ctx.buf, area, &lines, bg);

    if is_focused {
        let (vis_r, vis_c) = cursor_visual_pos(&rendered, ed.cursor, w);
        let rel_r = vis_r.saturating_sub(ed.scroll);
        if rel_r < h {
            let cx = area.x + (vis_c as u16).min(area.width.saturating_sub(1));
            let cy = area.y + (rel_r as u16);
            ctx.out.cursor = Some((cx, cy));
        }
    }
}

fn paint_list(
    ctx: &mut PaintCtx<'_>,
    (id, area): (NodeId, Rect),
    items: &[super::widgets::list::ListItemData],
    selected: Option<u32>,
    empty_text: Option<&str>,
    st: &mut super::widgets::list::ListState,
    (bg, focused): (Color, bool),
) {
    let w = area.width as usize;
    let h = area.height as usize;
    if items.is_empty() {
        let msg = empty_text.unwrap_or("（空）");
        paint_text(
            ctx.buf,
            area,
            w,
            0,
            msg,
            TextPaint {
                wrap: TextWrap::Truncate,
                align: TextAlign::Left,
                style: RStyle::new().fg(ctx.theme.fg_muted).bg(bg),
                bg,
            },
        );
        return;
    }
    let sel = selected.unwrap_or(0).min((items.len() - 1) as u32) as usize;
    let top = st.clamp_scroll(sel, items.len(), h.max(1));
    let mut lines = Vec::with_capacity(h);
    for (idx, item) in items.iter().enumerate().skip(top).take(h) {
        let picked = selected.is_some() && idx == sel;
        let row_hovered = !item.disabled
            && matches!(ctx.hover, HoverTarget::ListRow { node, item_idx } if *node == id && *item_idx == idx);
        let base_row_bg = if picked { ctx.theme.row_focus_bg } else { bg };
        let row_bg = if row_hovered {
            ctx.theme.hover_bg_for(base_row_bg)
        } else {
            base_row_bg
        };
        let rail = if picked && focused {
            Span::styled("┃ ", RStyle::new().fg(ctx.theme.accent).bg(row_bg).bold())
        } else if picked {
            Span::styled("▸ ", RStyle::new().fg(ctx.theme.accent).bg(row_bg))
        } else {
            Span::styled("  ", RStyle::new().bg(row_bg))
        };
        let fg = if item.disabled {
            ctx.theme.fg_muted
        } else {
            ctx.theme.fg_primary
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
                RStyle::new()
                    .fg(ctx.theme.resolve_fg_hover(Tone::Muted, row_hovered))
                    .bg(row_bg),
            ));
        }
        let right = match &item.badge {
            Some(b) => vec![Span::styled(
                b.clone(),
                RStyle::new()
                    .fg(ctx.theme.resolve_fg(item.badge_tone))
                    .bg(row_bg),
            )],
            None => Vec::new(),
        };
        lines.push(row_lr_line(left, right, w, row_bg));
    }
    paint_lines_safe(ctx.buf, area, &lines, bg);
}

fn paint_collapsible(
    dom: &mut SurfaceDom,
    ctx: &mut PaintCtx<'_>,
    id: NodeId,
    (inner_lrect, inner, clip_bounds): (LayoutRect, Rect, Rect),
    props: &super::dom::CollapsibleProps,
    children: &[NodeId],
    bg: Color,
) {
    let w = inner.width as usize;
    if inner_lrect.y >= clip_bounds.top() as i32 && inner_lrect.y < clip_bounds.bottom() as i32 {
        let hdr_hovered = matches!(ctx.hover, HoverTarget::CollapsibleHeader(nid) if *nid == id);
        let (lead, lead_tone) = if props.collapsed && props.badge_tone == Tone::Accent {
            let frame_idx = ((ctx.tick_ms / 80) as usize) % SPINNER_FRAMES.len();
            (format!("{} ", SPINNER_FRAMES[frame_idx]), Tone::Accent)
        } else {
            let arrow = if props.collapsed { "▸ " } else { "▾ " };
            let tone = if props.badge_tone == Tone::Muted {
                Tone::Secondary
            } else {
                Tone::Accent
            };
            (arrow.to_string(), tone)
        };
        let lead_fg = ctx.theme.resolve_fg_hover(lead_tone, hdr_hovered);
        let header_style = if props.collapsed && props.badge_tone == Tone::Muted {
            RStyle::new()
                .fg(ctx.theme.resolve_fg_hover(Tone::Secondary, hdr_hovered))
                .bg(bg)
        } else {
            let hfg = if hdr_hovered {
                match ctx.theme.brightness {
                    ThemeBrightness::Dark => Color::Rgb(255, 255, 255),
                    ThemeBrightness::Light => Color::Rgb(0, 0, 0),
                }
            } else {
                ctx.theme.fg_primary
            };
            RStyle::new().fg(hfg).bg(bg).bold()
        };
        let mut left = vec![
            Span::styled(lead, RStyle::new().fg(lead_fg).bg(bg).bold()),
            Span::styled(props.header.clone(), header_style),
        ];
        if let Some(sum) = &props.summary {
            left.push(Span::styled(
                format!("  {sum}"),
                RStyle::new()
                    .fg(ctx.theme.resolve_fg_hover(Tone::Muted, hdr_hovered))
                    .bg(bg),
            ));
        }
        let right = match &props.badge {
            Some(b) => vec![Span::styled(
                b.clone(),
                RStyle::new()
                    .fg(ctx.theme.resolve_fg_hover(props.badge_tone, hdr_hovered))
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
                paint_node(dom, ctx, body, cid, bg, HoverState::default());
            }
        }
    }
}

fn paint_divider(
    buf: &mut Buffer,
    area: Rect,
    label: Option<&str>,
    vertical: bool,
    (style, bg, fg_hovered, theme, tick_ms): (&Style, Color, bool, &SurfaceTheme, u64),
) {
    let color = theme.resolve_fg_hover(style.fg, fg_hovered);
    let st = RStyle::new().fg(color).bg(bg);
    if vertical {
        let lines: Vec<Line<'static>> = (0..area.height)
            .map(|_| Line::from(Span::styled("│", st)))
            .collect();
        paint_lines_safe(buf, area, &lines, bg);
        return;
    }
    let w = area.width as usize;
    let Some(l) = label else {
        paint_lines_safe(
            buf,
            area,
            &[Line::from(Span::styled("─".repeat(w), st))],
            bg,
        );
        return;
    };
    let rule_fg = if matches!(style.fg, Tone::Accent | Tone::Warning) {
        theme.fg_secondary
    } else {
        color
    };
    let rule_st = RStyle::new().fg(rule_fg).bg(bg);
    let (label_spans, label_w) = if let Some(rest) = l.strip_prefix("⠋ ") {
        let sym = SPINNER_FRAMES[((tick_ms / 80) as usize) % SPINNER_FRAMES.len()];
        let lw = 1 + sym.width() + 1 + rest.width() + 1;
        (
            vec![
                Span::styled(
                    format!(" {sym} "),
                    RStyle::new().fg(theme.accent).bg(bg).bold(),
                ),
                Span::styled(format!("{rest} "), st),
            ],
            lw,
        )
    } else {
        (vec![Span::styled(format!(" {l} "), st)], l.width() + 2)
    };
    let line = if w > label_w + 3 {
        let mut spans = Vec::with_capacity(label_spans.len() + 2);
        spans.push(Span::styled("──", rule_st));
        spans.extend(label_spans);
        spans.push(Span::styled("─".repeat(w - 2 - label_w), rule_st));
        Line::from(spans)
    } else {
        Line::from(Span::styled("─".repeat(w), rule_st))
    };
    paint_lines_safe(buf, area, &[line], bg);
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

fn to_ratatui_style(style: &Style, bg: Color, hovered: bool, theme: &SurfaceTheme) -> RStyle {
    let mut st = RStyle::new()
        .fg(theme.resolve_fg_hover(style.fg, hovered))
        .bg(bg);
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
