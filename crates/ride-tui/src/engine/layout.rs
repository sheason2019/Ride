//! Flexbox layout engine powered by `taffy`, with CJK-aware text/markdown
//! leaf measurement and $O(\text{viewport})$ `VirtualList` slot layout.

use std::collections::HashMap;

use ratatui::layout::Rect;
use taffy::compute_leaf_layout;
use taffy::prelude::*;
use taffy::style_helpers::{length, percent};
use unicode_width::UnicodeWidthStr;

use super::dom::{NodeEntry, NodeId, NodeKind, SurfaceDom, WidgetRuntimeState};
use super::style::{Align, Dimension, FlexDirection, Justify, Spacing, Style, TextWrap};
use super::theme::SurfaceTheme;
use super::widgets::editor::all_wrapped_rows;
use super::widgets::markdown::render_lines_at;
use super::widgets::text::{CONTENT_PAD, visual_row_count};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewportChange {
    pub node_id: NodeId,
    pub semantic_id: String,
    pub start: u32,
    pub end: u32,
    pub total: u32,
}

#[derive(Debug, Default, Clone)]
pub struct SurfaceLayout {
    pub rects: HashMap<NodeId, Rect>,
    pub virtual_scroll_tops: HashMap<NodeId, usize>,
    pub virtual_inners: HashMap<NodeId, Rect>,
    pub modal_cards: HashMap<NodeId, (Rect, Rect, Rect)>,
    pub viewport_changes: Vec<ViewportChange>,
    pub hit_order: Vec<NodeId>,
    last_key: Option<(u64, Rect)>,
}

impl SurfaceLayout {
    pub fn invalidate(&mut self) {
        self.last_key = None;
    }

    pub fn layout_if_needed(
        &mut self,
        dom: &mut SurfaceDom,
        viewport: Rect,
        theme: &SurfaceTheme,
    ) -> Vec<ViewportChange> {
        let key = (dom.commit_seq, viewport);
        if self.last_key == Some(key) {
            return Vec::new();
        }
        self.recompute(dom, viewport, theme);
        self.last_key = Some(key);
        std::mem::take(&mut self.viewport_changes)
    }

    pub fn recompute(&mut self, dom: &mut SurfaceDom, viewport: Rect, theme: &SurfaceTheme) {
        self.rects.clear();
        self.virtual_scroll_tops.clear();
        self.virtual_inners.clear();
        self.modal_cards.clear();
        self.viewport_changes.clear();
        self.hit_order.clear();

        let Some(root_id) = dom.committed.root else {
            return;
        };
        if viewport.width == 0 || viewport.height == 0 {
            return;
        }

        let mut tree: TaffyTree<NodeId> = TaffyTree::new();
        let mut taffy_to_dom = HashMap::new();
        let mut modals = Vec::new();
        if let Some(root_tid) = build_taffy_subtree(
            &dom.committed.nodes,
            root_id,
            &mut tree,
            &mut taffy_to_dom,
            &mut modals,
        ) {
            let avail = Size {
                width: AvailableSpace::Definite(viewport.width as f32),
                height: AvailableSpace::Definite(viewport.height as f32),
            };
            let _ = compute_taffy_with_measure(
                &mut tree,
                root_tid,
                avail,
                &dom.committed.nodes,
                &mut dom.widgets,
                theme,
            );
            collect_screen_rects(
                &tree,
                root_tid,
                viewport.x as i32,
                viewport.y as i32,
                &dom.committed.nodes,
                &mut self.rects,
                &mut self.hit_order,
            );
        }

        for modal_id in modals {
            self.layout_modal_overlay(dom, modal_id, viewport, theme);
        }

        let vlist_ids: Vec<NodeId> = self
            .rects
            .keys()
            .copied()
            .filter(|id| {
                matches!(
                    dom.committed.nodes.get(id),
                    Some(NodeEntry {
                        kind: NodeKind::VirtualList(_),
                        ..
                    })
                )
            })
            .collect();
        for vid in vlist_ids {
            self.layout_virtual_list(dom, vid, theme);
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
                let wrap_st = taffy_style(&Style::col().w(inner_w).gap(entry.style.gap), false);
                let content_h = if let Ok(probe_root) = tree.new_with_children(wrap_st, &child_tids)
                {
                    let _ = compute_taffy_with_measure(
                        &mut tree,
                        probe_root,
                        Size {
                            width: AvailableSpace::Definite(inner_w as f32),
                            height: AvailableSpace::MaxContent,
                        },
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
            &dom.committed.nodes,
            &mut dom.widgets,
            theme,
        );
        for ctid in child_tids {
            collect_screen_rects(
                &tree,
                ctid,
                body_inner.x as i32,
                body_inner.y as i32,
                &dom.committed.nodes,
                &mut self.rects,
                &mut self.hit_order,
            );
        }
    }

    fn layout_virtual_list(&mut self, dom: &mut SurfaceDom, vid: NodeId, theme: &SurfaceTheme) {
        let Some(outer_rect) = self.rects.get(&vid).copied() else {
            return;
        };
        let Some(entry) = dom.committed.nodes.get(&vid).cloned() else {
            return;
        };
        let NodeKind::VirtualList(props) = &entry.kind else {
            return;
        };
        let inset = entry.style.border_inset();
        let inner = Rect::new(
            outer_rect.x + inset + entry.style.padding.left,
            outer_rect.y + inset + entry.style.padding.top,
            outer_rect.width.saturating_sub(entry.style.inset_x()),
            outer_rect.height.saturating_sub(entry.style.inset_y()),
        );
        self.virtual_inners.insert(vid, inner);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        let sem_id = dom.node_semantic_id(vid);
        let (req_start, req_end, mut scroll_top_row) = {
            let st = dom.widgets.vlist_states.entry(vid).or_default();
            let (rs, re, top_row) = st.visible_range(
                props.total_count,
                props.estimated_item_height,
                props.stick_to_bottom,
                props.overscan,
                inner.height,
            );
            let tuple = (rs, re, props.total_count);
            if st.last_reported_range != Some(tuple) {
                st.last_reported_range = Some(tuple);
                self.viewport_changes.push(ViewportChange {
                    node_id: vid,
                    semantic_id: sem_id,
                    start: rs,
                    end: re,
                    total: props.total_count,
                });
            }
            (rs, re, top_row)
        };

        for idx in req_start..req_end {
            let Some(&slot_id) = entry.virtual_slots.get(&idx) else {
                continue;
            };
            let mut tree: TaffyTree<NodeId> = TaffyTree::new();
            let mut map = HashMap::new();
            let mut nested = Vec::new();
            let Some(tid) = build_taffy_subtree(
                &dom.committed.nodes,
                slot_id,
                &mut tree,
                &mut map,
                &mut nested,
            ) else {
                continue;
            };
            let avail = Size {
                width: AvailableSpace::Definite(inner.width as f32),
                height: AvailableSpace::MaxContent,
            };
            let _ = compute_taffy_with_measure(
                &mut tree,
                tid,
                avail,
                &dom.committed.nodes,
                &mut dom.widgets,
                theme,
            );
            if let Ok(tl) = tree.layout(tid) {
                let h = (tl.size.height.ceil() as u16).max(1);
                if let Some(st) = dom.widgets.vlist_states.get_mut(&vid) {
                    st.measured_heights.insert(idx, h);
                }
            }
        }

        if props.stick_to_bottom
            && let Some(st) = dom.widgets.vlist_states.get_mut(&vid)
        {
            let total_rows = st.total_rows(props.total_count, props.estimated_item_height);
            scroll_top_row = total_rows.saturating_sub(inner.height as usize);
            st.scroll_from_top_rows = scroll_top_row;
        }
        self.virtual_scroll_tops.insert(vid, scroll_top_row);

        // Second pass positions mounted visible slots cleanly using measured heights.
        let inner_bot = (inner.y + inner.height) as isize;
        let inner_top = inner.y as isize;
        for idx in req_start..req_end {
            let Some(&slot_id) = entry.virtual_slots.get(&idx) else {
                continue;
            };
            let item_top_abs = dom
                .widgets
                .vlist_states
                .get(&vid)
                .map(|st| st.item_top_offset(idx, props.estimated_item_height))
                .unwrap_or(0);
            let rel_y = (item_top_abs as isize) - (scroll_top_row as isize);
            let screen_y = inner_top + rel_y;
            let item_h = dom
                .widgets
                .vlist_states
                .get(&vid)
                .map(|st| st.item_height(idx, props.estimated_item_height))
                .unwrap_or(1);
            if screen_y + (item_h as isize) <= inner_top || screen_y >= inner_bot {
                continue;
            }
            let mut tree: TaffyTree<NodeId> = TaffyTree::new();
            let mut map = HashMap::new();
            let mut nested = Vec::new();
            if let Some(tid) = build_taffy_subtree(
                &dom.committed.nodes,
                slot_id,
                &mut tree,
                &mut map,
                &mut nested,
            ) {
                let avail = Size {
                    width: AvailableSpace::Definite(inner.width as f32),
                    height: AvailableSpace::MaxContent,
                };
                let _ = compute_taffy_with_measure(
                    &mut tree,
                    tid,
                    avail,
                    &dom.committed.nodes,
                    &mut dom.widgets,
                    theme,
                );
                collect_screen_rects(
                    &tree,
                    tid,
                    inner.x as i32,
                    screen_y as i32,
                    &dom.committed.nodes,
                    &mut self.rects,
                    &mut self.hit_order,
                );
            }
        }
    }
}

fn build_taffy_subtree(
    nodes: &HashMap<NodeId, NodeEntry>,
    id: NodeId,
    tree: &mut TaffyTree<NodeId>,
    taffy_to_dom: &mut HashMap<taffy::NodeId, NodeId>,
    modals: &mut Vec<NodeId>,
) -> Option<taffy::NodeId> {
    let entry = nodes.get(&id)?;
    if matches!(entry.kind, NodeKind::Modal(_)) {
        modals.push(id);
        return tree.new_leaf(taffy::Style::default()).ok();
    }

    let collapsed = matches!(&entry.kind, NodeKind::Collapsible(p) if p.collapsed);
    let mut child_tids = Vec::new();
    if !collapsed && !matches!(entry.kind, NodeKind::VirtualList(_)) {
        for &cid in &entry.children {
            if let Some(ctid) = build_taffy_subtree(nodes, cid, tree, taffy_to_dom, modals) {
                child_tids.push(ctid);
            }
        }
    }

    let expanded_collapsible =
        matches!(&entry.kind, NodeKind::Collapsible(p) if !p.collapsed && !child_tids.is_empty());
    let style = taffy_style(&entry.style, expanded_collapsible);
    let tid = if child_tids.is_empty() {
        tree.new_leaf_with_context(style, id).ok()?
    } else {
        let tid = tree.new_with_children(style, &child_tids).ok()?;
        let _ = tree.set_node_context(tid, Some(id));
        tid
    };
    taffy_to_dom.insert(tid, id);
    Some(tid)
}

fn compute_taffy_with_measure(
    tree: &mut TaffyTree<NodeId>,
    root_tid: taffy::NodeId,
    avail: Size<AvailableSpace>,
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
            |known, avail_space| measure_node(dom_id, entry, known, avail_space, widgets, theme),
        )
    })
}

fn measure_node(
    dom_id: NodeId,
    entry: &NodeEntry,
    known: Size<Option<f32>>,
    avail: Size<AvailableSpace>,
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
        .unwrap_or(80.0)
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
                .get_mut(&dom_id)
                .map(|c| c.render(content, inner_w, md_theme, CONTENT_PAD, false))
                .unwrap_or_else(|| render_lines_at(content, inner_w, md_theme, CONTENT_PAD));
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
        NodeKind::Box | NodeKind::VirtualList(_) | NodeKind::Modal(_) => (0, 0),
    };
    Size {
        width: known.width.unwrap_or(w as f32),
        height: known.height.unwrap_or(h as f32),
    }
}

fn collect_screen_rects(
    tree: &TaffyTree<NodeId>,
    tid: taffy::NodeId,
    origin_x: i32,
    origin_y: i32,
    nodes: &HashMap<NodeId, NodeEntry>,
    rects: &mut HashMap<NodeId, Rect>,
    hit_order: &mut Vec<NodeId>,
) {
    let Ok(tl) = tree.layout(tid) else {
        return;
    };
    let abs_x = origin_x + tl.location.x.round() as i32;
    let abs_y = origin_y + tl.location.y.round() as i32;
    let w = tl.size.width.round().max(0.0) as u16;
    let h = tl.size.height.round().max(0.0) as u16;
    let rect = Rect::new(abs_x.max(0) as u16, abs_y.max(0) as u16, w, h);

    if let Some(&dom_id) = tree.get_node_context(tid)
        && !matches!(
            nodes.get(&dom_id).map(|e| &e.kind),
            Some(NodeKind::Modal(_))
        )
    {
        rects.insert(dom_id, rect);
        hit_order.push(dom_id);
    }
    if let Ok(children) = tree.children(tid) {
        for ctid in children {
            collect_screen_rects(tree, ctid, abs_x, abs_y, nodes, rects, hit_order);
        }
    }
}

fn taffy_style(s: &Style, is_expanded_collapsible: bool) -> taffy::Style {
    let border_v = s.border_inset() as f32;
    let extra_top = if is_expanded_collapsible { 1.0 } else { 0.0 };
    let extra_left = if is_expanded_collapsible { 2.0 } else { 0.0 };
    taffy::Style {
        flex_direction: match s.direction {
            FlexDirection::Row => taffy::FlexDirection::Row,
            FlexDirection::Column => taffy::FlexDirection::Column,
        },
        flex_grow: s.flex_grow,
        flex_shrink: s.flex_shrink,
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
            width: s.min_width.map(|v| length(v as f32)).unwrap_or_else(auto),
            height: s.min_height.map(|v| length(v as f32)).unwrap_or_else(auto),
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
