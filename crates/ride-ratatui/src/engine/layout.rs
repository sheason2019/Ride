//! Flexbox layout engine powered by `taffy`, with CJK-aware text/markdown
//! leaf measurement, `overflow: hidden` clipping, and synchronous DOM measurement.

use std::collections::HashMap;

use ratatui::layout::Rect;
use taffy::compute_leaf_layout;
use taffy::prelude::*;
use taffy::style_helpers::{length, percent};
use unicode_width::UnicodeWidthStr;

use super::dom::{NodeEntry, NodeId, NodeKind, SurfaceDom, WidgetRuntimeState};
use super::style::{Align, Dimension, FlexDirection, Justify, Overflow, Spacing, Style, TextWrap};
use super::theme::SurfaceTheme;
use super::widgets::editor::all_wrapped_rows;
use super::widgets::text::visual_row_count;

/// Signed layout rectangle before viewport/overflow clipping.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LayoutRect {
    pub x: i32,
    pub y: i32,
    pub width: u16,
    pub height: u16,
}

impl LayoutRect {
    pub fn intersect_rect(self, clip: Rect) -> Option<Rect> {
        let left = self.x.max(clip.left() as i32);
        let top = self.y.max(clip.top() as i32);
        let right = (self.x + self.width as i32).min(clip.right() as i32);
        let bottom = (self.y + self.height as i32).min(clip.bottom() as i32);
        if right <= left || bottom <= top {
            None
        } else {
            Some(Rect::new(
                left as u16,
                top as u16,
                (right - left) as u16,
                (bottom - top) as u16,
            ))
        }
    }

    pub fn inset(self, style: &Style) -> Self {
        let b = style.border_inset() as i32;
        Self {
            x: self.x + b + style.padding.left as i32,
            y: self.y + b + style.padding.top as i32,
            width: self.width.saturating_sub(style.inset_x()),
            height: self.height.saturating_sub(style.inset_y()),
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct SurfaceLayout {
    pub rects: HashMap<NodeId, Rect>,
    pub layout_rects: HashMap<NodeId, LayoutRect>,
    pub modal_cards: HashMap<NodeId, (Rect, Rect, Rect)>,
    pub hit_order: Vec<NodeId>,
    last_key: Option<(u64, Rect)>,
}

impl SurfaceLayout {
    pub fn invalidate(&mut self) {
        self.last_key = None;
    }

    pub fn layout_if_needed(&mut self, dom: &mut SurfaceDom, viewport: Rect, theme: &SurfaceTheme) {
        let key = (dom.commit_seq, viewport);
        if self.last_key == Some(key) {
            return;
        }
        self.recompute(dom, viewport, theme);
        self.last_key = Some(key);
    }

    pub fn recompute(&mut self, dom: &mut SurfaceDom, viewport: Rect, theme: &SurfaceTheme) {
        self.rects.clear();
        self.layout_rects.clear();
        self.modal_cards.clear();
        self.hit_order.clear();

        let Some(root_id) = dom.committed.root else {
            return;
        };
        if viewport.width == 0 || viewport.height == 0 {
            return;
        }

        let mut tree: TaffyTree<NodeId> = TaffyTree::new();
        let mut dom_to_taffy = HashMap::new();
        let mut modals = Vec::new();
        if let Some(root_tid) = build_taffy_subtree(
            &dom.committed.nodes,
            root_id,
            &mut tree,
            &mut dom_to_taffy,
            &mut modals,
            false,
            None,
        ) {
            if !dom.host_vnode {
                pin_guest_root_size(
                    &mut tree,
                    root_tid,
                    &dom.committed.nodes,
                    root_id,
                    (viewport.width, viewport.height),
                );
            }
            let avail = Size {
                width: AvailableSpace::Definite(viewport.width as f32),
                height: AvailableSpace::Definite(viewport.height as f32),
            };
            let _ = compute_taffy_with_measure(
                &mut tree,
                root_tid,
                avail,
                viewport.width as f32,
                &dom.committed.nodes,
                &mut dom.widgets,
                theme,
            );
            collect_screen_rects(
                &tree,
                root_tid,
                (viewport.x as i32, viewport.y as i32),
                viewport,
                &dom.committed.nodes,
                self,
            );
        }

        for modal_id in modals {
            self.layout_modal_overlay(dom, modal_id, viewport, theme);
        }
    }

    fn layout_modal_overlay(
        &mut self,
        dom: &mut SurfaceDom,
        modal_id: NodeId,
        viewport: Rect,
        theme: &SurfaceTheme,
    ) {
        let Some(entry) = dom.committed.nodes.get(&modal_id).cloned() else {
            return;
        };
        let NodeKind::Modal(props) = &entry.kind else {
            return;
        };
        let max_w = entry.style.max_width.unwrap_or(100);
        let side_margin = if viewport.width >= max_w + 6 { 6 } else { 4 };
        let modal_w = if props.width_pct > 0 {
            ((viewport.width as u32 * props.width_pct as u32) / 100)
                .clamp(12, max_w as u32)
                .min(viewport.width as u32) as u16
        } else {
            viewport
                .width
                .saturating_sub(side_margin)
                .clamp(12, max_w)
                .min(viewport.width)
        };
        let h_pad = if modal_w >= 30 { 2 } else { 1 };
        let top_pad = u16::from(viewport.height >= 8);
        let seam_pad = u16::from(viewport.height >= 12);
        let inner_w = modal_w.saturating_sub(2 * h_pad).max(1);
        let shadow_reserve = u16::from(viewport.height >= 6);
        let avail_h = viewport.height.saturating_sub(shadow_reserve).max(4);
        let max_h = entry.style.max_height.unwrap_or(34).min(avail_h);

        let mut tree: TaffyTree<NodeId> = TaffyTree::new();
        let mut map = HashMap::new();
        let mut nested_modals = Vec::new();
        let mut child_tids = Vec::new();
        for &cid in &entry.children {
            if let Some(tid) = build_taffy_subtree(
                &dom.committed.nodes,
                cid,
                &mut tree,
                &mut map,
                &mut nested_modals,
                false,
                None,
            ) {
                child_tids.push(tid);
            }
        }
        let body_top_pad = u16::from(viewport.height >= 12);
        let prelim_header_h = (top_pad + 1 + seam_pad).min(max_h.saturating_sub(1)).max(1);
        let bot_pad = u16::from(viewport.height >= 8);

        let modal_h = match entry.style.height {
            Dimension::Cells(h) => h.clamp(4, max_h),
            _ if props.height_pct > 0 && entry.style.max_height.is_none() => {
                ((viewport.height as u32 * props.height_pct as u32) / 100)
                    .clamp(5, max_h as u32)
                    .min(avail_h as u32) as u16
            }
            _ => {
                let wrap_st =
                    taffy_style(&Style::col().w(inner_w).gap(entry.style.gap), false, false);
                let content_h = if let Ok(probe_root) = tree.new_with_children(wrap_st, &child_tids)
                {
                    let _ = compute_taffy_with_measure(
                        &mut tree,
                        probe_root,
                        Size {
                            width: AvailableSpace::Definite(inner_w as f32),
                            height: AvailableSpace::MaxContent,
                        },
                        inner_w as f32,
                        &dom.committed.nodes,
                        &mut dom.widgets,
                        theme,
                    );
                    tree.layout(probe_root)
                        .map(|l| (l.size.height.ceil() as u16).max(1))
                        .unwrap_or(1)
                } else {
                    1
                };
                (prelim_header_h + body_top_pad + content_h + bot_pad).clamp(4, max_h)
            }
        };

        let header_h = prelim_header_h.min(modal_h.saturating_sub(1)).max(1);
        let mx = viewport.x + viewport.width.saturating_sub(modal_w) / 2;
        let my = viewport.y + avail_h.saturating_sub(modal_h) / 2;
        let outer = Rect::new(mx, my, modal_w, modal_h);
        let header_inner = Rect::new(
            outer.x + h_pad.min(modal_w),
            outer.y + top_pad.min(header_h),
            inner_w,
            1,
        );
        let body_pad_y = body_top_pad.min(modal_h.saturating_sub(header_h + 1));
        let body_inner = Rect::new(
            outer.x + h_pad.min(modal_w),
            outer.y + header_h + body_pad_y,
            inner_w,
            modal_h
                .saturating_sub(header_h + body_pad_y + bot_pad)
                .max(1),
        );
        self.rects.insert(modal_id, viewport);
        self.layout_rects.insert(
            modal_id,
            LayoutRect {
                x: viewport.x as i32,
                y: viewport.y as i32,
                width: viewport.width,
                height: viewport.height,
            },
        );
        self.modal_cards
            .insert(modal_id, (outer, header_inner, body_inner));

        if child_tids.is_empty() {
            return;
        }
        let wrapper_style = taffy_style(
            &Style::col()
                .w(body_inner.width)
                .h(body_inner.height)
                .gap(entry.style.gap),
            false,
            false,
        );
        let Ok(root_tid) = tree.new_with_children(wrapper_style, &child_tids) else {
            return;
        };
        let avail = Size {
            width: AvailableSpace::Definite(body_inner.width as f32),
            height: AvailableSpace::Definite(body_inner.height as f32),
        };
        let _ = compute_taffy_with_measure(
            &mut tree,
            root_tid,
            avail,
            body_inner.width as f32,
            &dom.committed.nodes,
            &mut dom.widgets,
            theme,
        );
        for ctid in child_tids {
            collect_screen_rects(
                &tree,
                ctid,
                (body_inner.x as i32, body_inner.y as i32),
                body_inner,
                &dom.committed.nodes,
                self,
            );
        }
    }
}

/// Synchronously measures the natural `(width, height)` of staging node `id` at `max_width`.
pub fn measure_node(dom: &mut SurfaceDom, id: NodeId, max_width: u16) -> (u16, u16) {
    if !dom.staging.nodes.contains_key(&id) {
        return (0, 0);
    }
    let mut tree: TaffyTree<NodeId> = TaffyTree::new();
    let mut dom_to_taffy = HashMap::new();
    let mut modals = Vec::new();
    let Some(root_tid) = build_taffy_subtree(
        &dom.staging.nodes,
        id,
        &mut tree,
        &mut dom_to_taffy,
        &mut modals,
        false,
        None,
    ) else {
        return (0, 0);
    };
    let w = max_width.max(1) as f32;
    if let Some(entry) = dom.staging.nodes.get(&id) {
        let is_shrink_leaf = matches!(
            entry.kind,
            NodeKind::Text { .. } | NodeKind::RichText { .. } | NodeKind::Spinner { .. }
        );
        if (!is_shrink_leaf || matches!(entry.style.width, Dimension::Percent(_)))
            && let Ok(mut st) = tree.style(root_tid).cloned()
        {
            st.size.width = match entry.style.width {
                Dimension::Auto => length(w),
                Dimension::Percent(p) => length(w * (p / 100.0)),
                Dimension::Cells(c) => length(c as f32),
            };
            st.flex_shrink = 0.0;
            let _ = tree.set_style(root_tid, st);
        }
    }
    let avail = Size {
        width: AvailableSpace::Definite(w),
        height: AvailableSpace::MaxContent,
    };
    let _ = compute_taffy_with_measure(
        &mut tree,
        root_tid,
        avail,
        w,
        &dom.staging.nodes,
        &mut dom.widgets,
        &dom.theme,
    );
    tree.layout(root_tid)
        .map(|tl| {
            (
                tl.size.width.ceil().max(0.0) as u16,
                tl.size.height.ceil().max(0.0) as u16,
            )
        })
        .unwrap_or((0, 0))
}

/// Synchronously computes the laid-out inner `(width, height)` of staging node `id`
/// against the surface's current viewport.
pub fn measure_client_size(dom: &mut SurfaceDom, id: NodeId) -> (u16, u16) {
    let Some(root_id) = dom.staging.root else {
        return (0, 0);
    };
    let Some(entry) = dom.staging.nodes.get(&id).cloned() else {
        return (0, 0);
    };
    if dom.viewport.width == 0 || dom.viewport.height == 0 {
        return (0, 0);
    }
    let stop_at = (entry.style.overflow == Overflow::Hidden).then_some(id);
    let mut tree: TaffyTree<NodeId> = TaffyTree::new();
    let mut dom_to_taffy = HashMap::new();
    let mut modals = Vec::new();
    let Some(root_tid) = build_taffy_subtree(
        &dom.staging.nodes,
        root_id,
        &mut tree,
        &mut dom_to_taffy,
        &mut modals,
        false,
        stop_at,
    ) else {
        return (0, 0);
    };
    if !dom.host_vnode {
        pin_guest_root_size(
            &mut tree,
            root_tid,
            &dom.staging.nodes,
            root_id,
            (dom.viewport.width, dom.viewport.height),
        );
    }
    let avail = Size {
        width: AvailableSpace::Definite(dom.viewport.width as f32),
        height: AvailableSpace::Definite(dom.viewport.height as f32),
    };
    let _ = compute_taffy_with_measure(
        &mut tree,
        root_tid,
        avail,
        dom.viewport.width as f32,
        &dom.staging.nodes,
        &mut dom.widgets,
        &dom.theme,
    );
    let Some(&tid) = dom_to_taffy.get(&id) else {
        return (0, 0);
    };
    tree.layout(tid)
        .map(|tl| {
            let w = tl.size.width.round().max(0.0) as u16;
            let h = tl.size.height.round().max(0.0) as u16;
            (
                w.saturating_sub(entry.style.inset_x()),
                h.saturating_sub(entry.style.inset_y()),
            )
        })
        .unwrap_or((0, 0))
}

fn pin_guest_root_size(
    tree: &mut TaffyTree<NodeId>,
    root_tid: taffy::NodeId,
    nodes: &HashMap<NodeId, NodeEntry>,
    root_id: NodeId,
    (vp_w, vp_h): (u16, u16),
) {
    let Some(root_entry) = nodes.get(&root_id) else {
        return;
    };
    let Ok(mut st) = tree.style(root_tid).cloned() else {
        return;
    };
    st.size.width = match root_entry.style.width {
        Dimension::Auto => length(vp_w as f32),
        Dimension::Cells(c) => length(c as f32),
        Dimension::Percent(p) => length(vp_w as f32 * (p / 100.0)),
    };
    st.size.height = match root_entry.style.height {
        Dimension::Auto => length(vp_h as f32),
        Dimension::Cells(c) => length(c as f32),
        Dimension::Percent(p) => length(vp_h as f32 * (p / 100.0)),
    };
    let _ = tree.set_style(root_tid, st);
}

fn build_taffy_subtree(
    nodes: &HashMap<NodeId, NodeEntry>,
    id: NodeId,
    tree: &mut TaffyTree<NodeId>,
    dom_to_taffy: &mut HashMap<NodeId, taffy::NodeId>,
    modals: &mut Vec<NodeId>,
    parent_clips: bool,
    stop_children_at: Option<NodeId>,
) -> Option<taffy::NodeId> {
    let entry = nodes.get(&id)?;
    if matches!(entry.kind, NodeKind::Modal(_)) {
        modals.push(id);
        return tree.new_leaf(taffy::Style::default()).ok();
    }

    let clips = entry.style.overflow == Overflow::Hidden;
    let collapsed = matches!(&entry.kind, NodeKind::Collapsible(p) if p.collapsed);
    let skip_children = collapsed || stop_children_at == Some(id);
    let mut child_tids = Vec::new();
    if !skip_children {
        for &cid in &entry.children {
            if let Some(ctid) = build_taffy_subtree(
                nodes,
                cid,
                tree,
                dom_to_taffy,
                modals,
                clips,
                stop_children_at,
            ) {
                child_tids.push(ctid);
            }
        }
    }

    let expanded_collapsible =
        matches!(&entry.kind, NodeKind::Collapsible(p) if !p.collapsed && !child_tids.is_empty());
    let style = taffy_style(&entry.style, expanded_collapsible, parent_clips);
    let tid = if child_tids.is_empty() {
        tree.new_leaf_with_context(style, id).ok()?
    } else {
        let tid = tree.new_with_children(style, &child_tids).ok()?;
        let _ = tree.set_node_context(tid, Some(id));
        tid
    };
    dom_to_taffy.insert(id, tid);
    Some(tid)
}

fn compute_taffy_with_measure(
    tree: &mut TaffyTree<NodeId>,
    root_tid: taffy::NodeId,
    avail: Size<AvailableSpace>,
    fallback_width: f32,
    nodes: &HashMap<NodeId, NodeEntry>,
    widgets: &mut WidgetRuntimeState,
    theme: &SurfaceTheme,
) -> taffy::TaffyResult<()> {
    tree.compute_layout_with_measure(root_tid, avail, |inputs, _tid, ctx, style| {
        let Some(&dom_id) = ctx.as_deref() else {
            return compute_leaf_layout(inputs, style, |_, _| 0.0, |_, _| Size::ZERO);
        };
        let Some(entry) = nodes.get(&dom_id) else {
            return compute_leaf_layout(inputs, style, |_, _| 0.0, |_, _| Size::ZERO);
        };
        compute_leaf_layout(
            inputs,
            style,
            |_, _| 0.0,
            |known, avail_space| {
                measure_leaf_node(
                    dom_id,
                    entry,
                    known,
                    avail_space,
                    fallback_width,
                    widgets,
                    theme,
                )
            },
        )
    })
}

fn measure_leaf_node(
    dom_id: NodeId,
    entry: &NodeEntry,
    known: Size<Option<f32>>,
    avail: Size<AvailableSpace>,
    fallback_width: f32,
    widgets: &mut WidgetRuntimeState,
    theme: &SurfaceTheme,
) -> Size<f32> {
    let inset_x = entry.style.inset_x();
    let avail_w = known
        .width
        .or(match avail.width {
            AvailableSpace::Definite(w) => Some(w),
            _ => None,
        })
        .unwrap_or(fallback_width)
        .max(1.0) as usize;
    let inner_w = avail_w.saturating_sub(inset_x as usize).max(1);

    let (w, h): (usize, usize) = match &entry.kind {
        NodeKind::Text { content, wrap, .. } => {
            if *wrap == TextWrap::Wrap {
                let rows = visual_row_count(content, inner_w);
                let max_line = content.lines().map(|l| l.width()).max().unwrap_or(0);
                (max_line.min(inner_w), rows)
            } else {
                (content.width().min(inner_w), content.lines().count().max(1))
            }
        }
        NodeKind::RichText { spans, wrap, .. } => {
            let joined: String = spans.iter().map(|s| s.text.as_str()).collect();
            if *wrap == TextWrap::Wrap {
                let rows = visual_row_count(&joined, inner_w);
                (joined.width().min(inner_w), rows)
            } else {
                (joined.width().min(inner_w), joined.lines().count().max(1))
            }
        }
        NodeKind::Markdown {
            content, dimmed, ..
        } => {
            let bg = theme.resolve_bg(entry.style.bg);
            let md_theme = theme.markdown_theme(bg, *dimmed);
            let lines = widgets
                .markdown_caches
                .entry(dom_id)
                .or_default()
                .render(content, inner_w, md_theme, 0, false);
            (inner_w, lines.len().max(1))
        }
        NodeKind::Input(props) => {
            if !props.multiline {
                (inner_w, 1)
            } else {
                let text = widgets
                    .editors
                    .get(&dom_id)
                    .map(|e| e.input.as_str())
                    .unwrap_or(props.value.as_str());
                let rows = all_wrapped_rows(text, inner_w).len().max(1);
                let capped = rows.min(props.max_lines.max(1) as usize);
                (inner_w, capped)
            }
        }
        NodeKind::List { items, .. } => (inner_w, items.len().max(1)),
        NodeKind::Collapsible(_) => (inner_w, 1),
        NodeKind::Spinner { label, .. } => {
            let lw = label.as_deref().map(|s| s.width() + 2).unwrap_or(1);
            (lw.min(inner_w), 1)
        }
        NodeKind::Divider { vertical, .. } => {
            if *vertical {
                (1, 1)
            } else {
                (inner_w, 1)
            }
        }
        NodeKind::Box | NodeKind::Modal(_) => (0, 0),
    };
    Size {
        width: known.width.unwrap_or(w as f32),
        height: known.height.unwrap_or(h as f32),
    }
}

fn collect_screen_rects(
    tree: &TaffyTree<NodeId>,
    tid: taffy::NodeId,
    (origin_x, origin_y): (i32, i32),
    clip: Rect,
    nodes: &HashMap<NodeId, NodeEntry>,
    out: &mut SurfaceLayout,
) {
    let Ok(tl) = tree.layout(tid) else {
        return;
    };
    let abs_x = origin_x + tl.location.x.round() as i32;
    let abs_y = origin_y + tl.location.y.round() as i32;
    let w = tl.size.width.round().max(0.0) as u16;
    let h = tl.size.height.round().max(0.0) as u16;
    let lrect = LayoutRect {
        x: abs_x,
        y: abs_y,
        width: w,
        height: h,
    };

    let mut child_origin_x = abs_x;
    let mut child_origin_y = abs_y;
    let mut child_clip = clip;
    let mut recurse = true;

    if let Some(&dom_id) = tree.get_node_context(tid)
        && let Some(entry) = nodes.get(&dom_id)
        && !matches!(entry.kind, NodeKind::Modal(_))
    {
        out.layout_rects.insert(dom_id, lrect);
        if let Some(vis) = lrect.intersect_rect(clip) {
            out.rects.insert(dom_id, vis);
            out.hit_order.push(dom_id);
        }
        if entry.style.overflow == Overflow::Hidden {
            child_origin_x -= entry.scroll_offset.0;
            child_origin_y -= entry.scroll_offset.1;
            if let Some(ic) = lrect.inset(&entry.style).intersect_rect(clip) {
                child_clip = ic;
            } else {
                recurse = false;
            }
        }
    }
    if recurse && let Ok(children) = tree.children(tid) {
        for ctid in children {
            collect_screen_rects(
                tree,
                ctid,
                (child_origin_x, child_origin_y),
                child_clip,
                nodes,
                out,
            );
        }
    }
}

fn taffy_style(s: &Style, is_expanded_collapsible: bool, parent_clips: bool) -> taffy::Style {
    let border_v = s.border_inset() as f32;
    let extra_top = if is_expanded_collapsible { 1.0 } else { 0.0 };
    let extra_left = if is_expanded_collapsible { 2.0 } else { 0.0 };
    let clips = s.overflow == Overflow::Hidden;
    let zero_min = clips || s.flex_grow > 0.0;
    taffy::Style {
        flex_direction: match s.direction {
            FlexDirection::Row => taffy::FlexDirection::Row,
            FlexDirection::Column => taffy::FlexDirection::Column,
        },
        flex_grow: s.flex_grow,
        flex_shrink: if parent_clips && s.flex_grow == 0.0 {
            0.0
        } else {
            s.flex_shrink
        },
        overflow: if clips {
            taffy::Point {
                x: taffy::Overflow::Hidden,
                y: taffy::Overflow::Hidden,
            }
        } else {
            taffy::Point::default()
        },
        align_items: match s.align_items {
            Align::Start => AlignItems::START,
            Align::Center => AlignItems::CENTER,
            Align::End => AlignItems::END,
            Align::Stretch => AlignItems::STRETCH,
        },
        justify_content: match s.justify_content {
            Justify::Start => JustifyContent::START,
            Justify::Center => JustifyContent::CENTER,
            Justify::End => JustifyContent::END,
            Justify::SpaceBetween => JustifyContent::SPACE_BETWEEN,
            Justify::SpaceAround => JustifyContent::SPACE_AROUND,
        },
        size: Size {
            width: to_taffy_dim(s.width),
            height: to_taffy_dim(s.height),
        },
        min_size: Size {
            width: s
                .min_width
                .map(|v| length(v as f32))
                .unwrap_or_else(|| if zero_min { length(0.0) } else { auto() }),
            height: s
                .min_height
                .map(|v| length(v as f32))
                .unwrap_or_else(|| if zero_min { length(0.0) } else { auto() }),
        },
        max_size: Size {
            width: s.max_width.map(|v| length(v as f32)).unwrap_or_else(auto),
            height: s.max_height.map(|v| length(v as f32)).unwrap_or_else(auto),
        },
        gap: Size {
            width: length(s.gap as f32),
            height: length(s.gap as f32),
        },
        padding: taffy::Rect {
            left: length(s.padding.left as f32 + extra_left),
            right: length(s.padding.right as f32),
            top: length(s.padding.top as f32 + extra_top),
            bottom: length(s.padding.bottom as f32),
        },
        margin: to_taffy_rect(s.margin),
        border: taffy::Rect {
            left: length(border_v),
            right: length(border_v),
            top: length(border_v),
            bottom: length(border_v),
        },
        ..Default::default()
    }
}

fn to_taffy_dim(d: Dimension) -> taffy::Dimension {
    match d {
        Dimension::Auto => auto(),
        Dimension::Cells(c) => length(c as f32),
        Dimension::Percent(p) => percent(p / 100.0),
    }
}

fn to_taffy_rect(sp: Spacing) -> taffy::Rect<taffy::LengthPercentageAuto> {
    taffy::Rect {
        left: length(sp.left as f32),
        right: length(sp.right as f32),
        top: length(sp.top as f32),
        bottom: length(sp.bottom as f32),
    }
}
