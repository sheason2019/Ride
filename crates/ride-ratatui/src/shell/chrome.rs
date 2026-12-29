//! Always-visible host tab strip and Layer 2 viewport geometry
//! rendered through the host declarative engine.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Color;
use ride_kernel::ConnectionState;
use unicode_width::UnicodeWidthStr;

use crate::engine::render_card::resolve_rgb;
use crate::engine::theme::lerp_tuple;
use crate::engine::vnode::{self as h, render_vnode_interactive};
use crate::engine::widgets::text::clip_display_width;
use crate::engine::{HostHitMap, Justify, Style, SurfaceTheme, SurfaceTone, TextSpan, Tone};

use super::router::TabStatus;

const TAB_IDEAL_WIDTH: usize = 22;
const TAB_MAX_WIDTH: usize = 32;
const TAB_MIN_WIDTH: usize = 8;
const CENTRAL_PINNED_MIN: usize = 9;
const FADE_WIDTH: usize = 4;
const FADE_ALPHAS: [f32; FADE_WIDTH] = [0.22, 0.46, 0.70, 0.90];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellRects {
    pub top_bar: Rect,
    pub content: Rect,
    pub modal_outer: Rect,
    pub modal_inner: Rect,
}

impl ShellRects {
    pub fn compute(area: Rect) -> Self {
        let [top_bar, content] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);

        let modal_w = ((content.width as u32 * 80) / 100)
            .clamp(12, 100)
            .min(content.width as u32) as u16;
        let modal_h = ((content.height as u32 * 80) / 100)
            .clamp(5, 32)
            .min(content.height as u32) as u16;
        let mx = content.x + content.width.saturating_sub(modal_w) / 2;
        let my = content.y + content.height.saturating_sub(modal_h) / 2;
        let modal_outer = Rect::new(mx, my, modal_w, modal_h);
        let h_pad = if modal_w >= 30 { 2 } else { 1 };
        let modal_inner = Rect::new(
            modal_outer.x.saturating_add(h_pad),
            modal_outer.y.saturating_add(1),
            modal_outer.width.saturating_sub(2 * h_pad).max(1),
            modal_outer.height.saturating_sub(2).max(1),
        );

        Self {
            top_bar,
            content,
            modal_outer,
            modal_inner,
        }
    }

    pub fn split_panes(content: Rect, left_pct: u16) -> (Rect, Rect, Rect) {
        let pct = left_pct.clamp(20, 80);
        let [left, divider, right] = Layout::horizontal([
            Constraint::Percentage(pct),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(content);
        (left, divider, right)
    }

    pub fn modal_close_rect(&self) -> Rect {
        let w = 10.min(self.modal_inner.width);
        Rect::new(
            self.modal_inner.right().saturating_sub(w),
            self.modal_outer.y,
            w,
            1,
        )
    }
}

pub struct TabStripItem<'a> {
    pub label: &'a str,
    pub active: bool,
    pub status: TabStatus,
}

pub struct TabStripProps<'a> {
    pub central_active: bool,
    pub pending_count: usize,
    pub tabs: &'a [TabStripItem<'a>],
    pub split_active: bool,
    pub conn_state: &'a ConnectionState,
}

fn overflow_marker_width(count: usize) -> usize {
    if count == 0 {
        0
    } else {
        count.to_string().len() + 2
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TabStripLayout {
    central_w: usize,
    start: usize,
    end: usize,
    widths: Vec<usize>,
    before: usize,
    after: usize,
}

fn distribute_even(total: usize, count: usize) -> Vec<usize> {
    if count == 0 {
        return Vec::new();
    }
    let base = total / count;
    let rem = total % count;
    (0..count).map(|i| base + usize::from(i < rem)).collect()
}

fn solve_tab_window(
    tab_count: usize,
    active_idx: Option<usize>,
    tabs_avail: usize,
) -> (usize, usize, usize, usize, Vec<usize>) {
    let fit = |w: usize| -> usize {
        let n = match active_idx {
            Some(_) => 1 + w.saturating_sub(TAB_IDEAL_WIDTH) / TAB_MIN_WIDTH,
            None => w / TAB_MIN_WIDTH,
        };
        n.clamp(1, tab_count)
    };
    let mut count = fit(tabs_avail);
    let mut start = 0usize;
    for _ in 0..4 {
        let bounded = start.min(tab_count - count);
        start = match active_idx {
            Some(a) if a < bounded => a,
            Some(a) if a >= bounded + count => a + 1 - count,
            _ => bounded,
        }
        .min(tab_count - count);
        let before = start;
        let after = tab_count - start - count;
        let markers = overflow_marker_width(before) + overflow_marker_width(after);
        let next_count = fit(tabs_avail.saturating_sub(markers));
        if next_count == count {
            break;
        }
        count = next_count;
    }
    let before = start;
    let after = tab_count - start - count;
    let content_w = tabs_avail
        .saturating_sub(overflow_marker_width(before) + overflow_marker_width(after))
        .max(1);
    let widths = match active_idx {
        Some(a) if (start..start + count).contains(&a) && count > 1 => {
            let inactive_w =
                (content_w.saturating_sub(TAB_IDEAL_WIDTH) / (count - 1)).clamp(1, TAB_IDEAL_WIDTH);
            let active_w = content_w.saturating_sub(inactive_w * (count - 1));
            (start..start + count)
                .map(|i| if i == a { active_w } else { inactive_w })
                .collect()
        }
        _ => distribute_even(content_w, count),
    };
    (start, start + count, before, after, widths)
}

fn solve_opencode_tab_layout(
    central_active: bool,
    tab_count: usize,
    active_idx: Option<usize>,
    avail_total: usize,
) -> TabStripLayout {
    if tab_count == 0 {
        return TabStripLayout {
            central_w: avail_total.min(TAB_MAX_WIDTH),
            start: 0,
            end: 0,
            widths: Vec::new(),
            before: 0,
            after: 0,
        };
    }
    let total_slots = 1 + tab_count;
    if avail_total >= TAB_IDEAL_WIDTH * total_slots {
        let total = avail_total.min(TAB_MAX_WIDTH * total_slots);
        let all = distribute_even(total, total_slots);
        return TabStripLayout {
            central_w: all[0],
            start: 0,
            end: tab_count,
            widths: all[1..].to_vec(),
            before: 0,
            after: 0,
        };
    }
    if central_active && avail_total >= TAB_IDEAL_WIDTH + TAB_MIN_WIDTH * tab_count {
        let inactive_w =
            ((avail_total - TAB_IDEAL_WIDTH) / tab_count).clamp(TAB_MIN_WIDTH, TAB_IDEAL_WIDTH);
        let central_w = avail_total - inactive_w * tab_count;
        return TabStripLayout {
            central_w,
            start: 0,
            end: tab_count,
            widths: vec![inactive_w; tab_count],
            before: 0,
            after: 0,
        };
    }
    if !central_active
        && let Some(a) = active_idx
        && avail_total >= CENTRAL_PINNED_MIN + TAB_IDEAL_WIDTH + TAB_MIN_WIDTH * (tab_count - 1)
    {
        let rem_for_inactive = avail_total - TAB_IDEAL_WIDTH;
        let est_inactive = (rem_for_inactive / tab_count).clamp(TAB_MIN_WIDTH, TAB_IDEAL_WIDTH);
        let max_central = rem_for_inactive - TAB_MIN_WIDTH * (tab_count - 1);
        let central_w = est_inactive.max(CENTRAL_PINNED_MIN).min(max_central);
        let other_w = if tab_count > 1 {
            ((avail_total - central_w - TAB_IDEAL_WIDTH) / (tab_count - 1)).min(TAB_IDEAL_WIDTH)
        } else {
            0
        };
        let active_w = avail_total - central_w - other_w * (tab_count - 1);
        let widths = (0..tab_count)
            .map(|i| if i == a { active_w } else { other_w })
            .collect();
        return TabStripLayout {
            central_w,
            start: 0,
            end: tab_count,
            widths,
            before: 0,
            after: 0,
        };
    }
    let central_w = if central_active {
        TAB_IDEAL_WIDTH.min(avail_total.saturating_sub(TAB_MIN_WIDTH))
    } else {
        CENTRAL_PINNED_MIN.min(avail_total)
    };
    let tabs_avail = avail_total.saturating_sub(central_w);
    if tabs_avail == 0 {
        return TabStripLayout {
            central_w,
            start: 0,
            end: 0,
            widths: Vec::new(),
            before: 0,
            after: tab_count,
        };
    }
    let (start, end, before, after, widths) = solve_tab_window(tab_count, active_idx, tabs_avail);
    TabStripLayout {
        central_w,
        start,
        end,
        widths,
        before,
        after,
    }
}

fn slot_prefix(status: Option<TabStatus>, pending: bool, tab_w: usize) -> (&'static str, Tone) {
    match (status, pending) {
        (Some(TabStatus::Faulted), _) if tab_w >= 10 => (" ! ", Tone::Error),
        (Some(TabStatus::Faulted), _) => ("! ", Tone::Error),
        (Some(TabStatus::Busy), _) if tab_w >= 10 => (" ◐ ", Tone::Warning),
        (Some(TabStatus::Busy), _) => ("◐ ", Tone::Warning),
        (None, true) if tab_w >= 10 => (" ● ", Tone::Warning),
        (None, true) => ("● ", Tone::Warning),
        _ if tab_w >= 12 => ("  ", Tone::Muted),
        _ => (" ", Tone::Muted),
    }
}

struct TabCellSpec<'a> {
    id: String,
    close_id: Option<String>,
    label: &'a str,
    width: usize,
    active: bool,
    status: Option<TabStatus>,
    pending: bool,
    show_close: bool,
    show_right_divider: bool,
    x: u16,
}

fn build_tab_cell(out: &mut Vec<h::HostVNode>, fades: &mut Vec<(u16, u16)>, spec: TabCellSpec<'_>) {
    if spec.width == 0 {
        return;
    }
    let bg = spec.active.then_some(SurfaceTone::RowFocus);
    let (prefix, ptone) = slot_prefix(spec.status, spec.pending, spec.width);
    let close_w = usize::from(spec.show_close) * 2;
    let divider_w = usize::from(!spec.show_close && spec.show_right_divider);
    let prefix_w = prefix
        .width()
        .min(spec.width.saturating_sub(close_w + divider_w));
    let title_w = spec.width.saturating_sub(prefix_w + close_w + divider_w);

    let mut spans = Vec::new();
    if prefix_w > 0 {
        let p_clip = if prefix.width() <= prefix_w {
            prefix.to_string()
        } else {
            clip_display_width(prefix, prefix_w)
        };
        let mut p_span =
            if matches!(spec.status, Some(TabStatus::Faulted | TabStatus::Busy)) || spec.pending {
                TextSpan::styled(p_clip, ptone).bold()
            } else {
                TextSpan::styled(p_clip, Tone::Muted)
            };
        if let Some(b) = bg {
            p_span = p_span.with_bg(b);
        }
        spans.push(p_span);
    }

    let clipped = clip_display_width(spec.label, title_w);
    let pad = title_w.saturating_sub(clipped.width());
    let padded = format!("{clipped}{}", " ".repeat(pad));
    let mut lbl_span = if let Some(b) = bg {
        TextSpan::styled(padded, Tone::Accent).with_bg(b).bold()
    } else {
        TextSpan::styled(padded, Tone::Muted)
    };
    if spec.status.is_none() && !spec.active {
        lbl_span.fg = Tone::Muted;
    }
    spans.push(lbl_span);

    if divider_w > 0 {
        spans.push(TextSpan::styled("│", Tone::Muted).dim());
    }
    let body_w = (prefix_w + title_w + divider_w) as u16;
    if body_w > 0 {
        out.push(h::rich_text(
            spans,
            Style::row().w(body_w).h(1).with_id(spec.id),
        ));
    }
    if spec.show_close
        && let Some(cid) = spec.close_id
    {
        let mut close_span = TextSpan::styled("× ", Tone::Muted);
        if let Some(b) = bg {
            close_span = close_span.with_bg(b);
        }
        out.push(h::rich_text(
            vec![close_span],
            Style::row().w(2).h(1).with_id(cid),
        ));
    }
    if spec.label.width() > title_w && title_w > FADE_WIDTH {
        let start_x = spec.x.saturating_add(prefix_w as u16);
        fades.push((start_x, start_x.saturating_add(title_w as u16)));
    }
}

fn build_tab_strip_right(props: &TabStripProps<'_>, total_w: usize) -> (Vec<h::HostVNode>, usize) {
    let mut right_children = Vec::new();
    let mut right_w = 0usize;
    let min_left = CENTRAL_PINNED_MIN;
    if props.split_active {
        let lbl = " [分屏] ";
        let lw = lbl.width();
        if total_w > min_left + right_w + lw + 4 {
            right_children.push(h::rich_text(
                vec![TextSpan::styled(lbl, Tone::Success).bold()],
                Style::row().w(lw as u16).h(1),
            ));
            right_w += lw;
        }
    }
    let conn_pill = match props.conn_state {
        ConnectionState::Connected { .. } => None,
        ConnectionState::Syncing | ConnectionState::Connecting => {
            Some((" ◐ 连接中 ", Tone::Warning))
        }
        ConnectionState::Disconnected => Some((" ○ 未连接 ", Tone::Muted)),
        ConnectionState::Error { .. } => Some((" ! 连接异常 ", Tone::Error)),
    };
    if let Some((lbl, tone)) = conn_pill {
        let lw = lbl.width();
        if total_w > min_left + right_w + lw + 2 {
            right_children.push(h::rich_text(
                vec![TextSpan::styled(lbl, tone)],
                Style::row().w(lw as u16).h(1),
            ));
            right_w += lw;
        }
    }
    (right_children, right_w)
}

fn apply_title_fades(buf: &mut Buffer, y: u16, fades: &[(u16, u16)], theme: &SurfaceTheme) {
    if y >= buf.area.height {
        return;
    }
    let fallback_bg = resolve_rgb(theme.card_header_bg, theme.canvas_bg_rgb);
    let fallback_fg = resolve_rgb(theme.fg_primary, (232, 236, 244));
    for &(start_x, end_x) in fades {
        let len = end_x.saturating_sub(start_x) as usize;
        let width = FADE_WIDTH.min(len.saturating_sub(1) / 2);
        if width == 0 {
            continue;
        }
        for i in 0..width {
            let x = end_x.saturating_sub((width - i) as u16);
            if x < start_x || x >= buf.area.width {
                continue;
            }
            let cell = &mut buf[(x, y)];
            if cell.symbol() == " " || cell.symbol().is_empty() {
                continue;
            }
            let alpha = FADE_ALPHAS[FADE_WIDTH - width + i];
            let fg = resolve_rgb(cell.fg, fallback_fg);
            let bg = resolve_rgb(cell.bg, fallback_bg);
            let (r, g, b) = lerp_tuple(fg, bg, alpha);
            cell.set_fg(Color::Rgb(r, g, b));
        }
    }
}

fn hovered_in(hover_pos: Option<(u16, u16)>, y: u16, x: u16, w: usize) -> bool {
    hover_pos.is_some_and(|(hx, hy)| hy == y && hx >= x && (hx as usize) < (x as usize) + w)
}

pub fn render_tab_strip(
    frame: &mut Frame,
    area: Rect,
    props: &TabStripProps<'_>,
    theme: &SurfaceTheme,
    (hits, hover_pos): (&mut HostHitMap, Option<(u16, u16)>),
) {
    *hits = HostHitMap::default();
    if area.height == 0 || area.width == 0 {
        return;
    }
    let total_w = area.width as usize;
    let (right_children, right_w) = build_tab_strip_right(props, total_w);
    let avail_total = total_w.saturating_sub(right_w);
    let active_idx = (!props.central_active)
        .then(|| props.tabs.iter().position(|t| t.active))
        .flatten();
    let layout = solve_opencode_tab_layout(
        props.central_active,
        props.tabs.len(),
        active_idx,
        avail_total,
    );

    let mut left_children = Vec::new();
    let mut fades = Vec::new();
    let mut cursor_x = area.x;
    let central_hovered = hovered_in(hover_pos, area.y, cursor_x, layout.central_w);
    let first_tab_x =
        cursor_x.saturating_add((layout.central_w + overflow_marker_width(layout.before)) as u16);
    let first_tab_inactive_unhovered = layout.start < layout.end
        && !props.tabs[layout.start].active
        && !hovered_in(hover_pos, area.y, first_tab_x, layout.widths[0]);
    build_tab_cell(
        &mut left_children,
        &mut fades,
        TabCellSpec {
            id: "chrome:central".to_string(),
            close_id: None,
            label: "控制台",
            width: layout.central_w,
            active: props.central_active,
            status: None,
            pending: props.pending_count > 0,
            show_close: false,
            show_right_divider: !props.central_active
                && !central_hovered
                && layout.before == 0
                && first_tab_inactive_unhovered,
            x: cursor_x,
        },
    );
    cursor_x = cursor_x.saturating_add(layout.central_w as u16);

    if layout.before > 0 {
        let lbl = format!("‹{} ", layout.before);
        let lw = lbl.width();
        left_children.push(h::rich_text(
            vec![TextSpan::styled(lbl, Tone::Muted)],
            Style::row().w(lw as u16).h(1),
        ));
        cursor_x = cursor_x.saturating_add(lw as u16);
    }
    for (offset, idx) in (layout.start..layout.end).enumerate() {
        let item = &props.tabs[idx];
        let tab_w = layout.widths[offset];
        let is_hovered = hovered_in(hover_pos, area.y, cursor_x, tab_w);
        let next_inactive_unhovered = offset + 1 < layout.widths.len() && {
            let next_idx = idx + 1;
            let next_x = cursor_x.saturating_add(tab_w as u16);
            !props.tabs[next_idx].active
                && !hovered_in(hover_pos, area.y, next_x, layout.widths[offset + 1])
        };
        build_tab_cell(
            &mut left_children,
            &mut fades,
            TabCellSpec {
                id: format!("chrome:tab:{idx}"),
                close_id: Some(format!("chrome:tab-close:{idx}")),
                label: item.label,
                width: tab_w,
                active: item.active,
                status: Some(item.status),
                pending: false,
                show_close: (item.active || is_hovered) && tab_w >= TAB_MIN_WIDTH,
                show_right_divider: !item.active && !is_hovered && next_inactive_unhovered,
                x: cursor_x,
            },
        );
        cursor_x = cursor_x.saturating_add(tab_w as u16);
    }
    if layout.after > 0 {
        let lbl = format!(" {}›", layout.after);
        let lw = lbl.width();
        left_children.push(h::rich_text(
            vec![TextSpan::styled(lbl, Tone::Muted)],
            Style::row().w(lw as u16).h(1),
        ));
    }

    let mut children = vec![h::row(Style::row().shrink(1.0).h(1), left_children)];
    if !right_children.is_empty() {
        children.push(h::row(
            Style::row().shrink(0.0).w(right_w as u16).h(1),
            right_children,
        ));
    }
    let tree = h::row(
        Style::row()
            .w(area.width)
            .h(1)
            .bg(SurfaceTone::Header)
            .justify(Justify::SpaceBetween),
        children,
    );
    render_vnode_interactive(frame, area, theme, tree, hits, hover_pos);
    apply_title_fades(frame.buffer_mut(), area.y, &fades, theme);
}

pub fn render_split_divider(
    frame: &mut Frame,
    divider: Rect,
    focus_right: bool,
    hovered: bool,
    theme: &SurfaceTheme,
) {
    if divider.width == 0 || divider.height == 0 {
        return;
    }
    let tone = if focus_right {
        Tone::Accent
    } else {
        Tone::Muted
    };
    let tree = h::divider(
        None,
        true,
        Style::col()
            .w(divider.width)
            .h(divider.height)
            .fg(tone)
            .bg(SurfaceTone::Canvas)
            .with_id("chrome:split"),
    );
    let mut hits = HostHitMap::default();
    render_vnode_interactive(
        frame,
        divider,
        theme,
        tree,
        &mut hits,
        hovered.then_some((divider.x, divider.y)),
    );
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    fn row_text(buf: &ratatui::buffer::Buffer, y: u16) -> String {
        let mut out = String::new();
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            out.push_str(sym);
            x = x.saturating_add(sym.width().max(1) as u16);
        }
        out
    }

    #[test]
    fn tab_strip_shows_pinned_central_badges_tabs_and_clips_cleanly() {
        let conn = ConnectionState::Connected { module_count: 3 };
        let theme = SurfaceTheme::dark(None);
        let tabs = [
            TabStripItem {
                label: "对话",
                active: true,
                status: TabStatus::Busy,
            },
            TabStripItem {
                label: "崩溃模块",
                active: false,
                status: TabStatus::Faulted,
            },
        ];
        let props = TabStripProps {
            central_active: false,
            pending_count: 1,
            tabs: &tabs,
            split_active: true,
            conn_state: &conn,
        };
        let mut term = Terminal::new(TestBackend::new(100, 1)).unwrap();
        let mut hits = HostHitMap::default();
        let completed = term
            .draw(|f| render_tab_strip(f, f.area(), &props, &theme, (&mut hits, None)))
            .unwrap();
        let row = row_text(completed.buffer, 0);
        assert!(row.contains("● 控制台"), "{row}");
        assert!(row.contains("◐ 对话"), "{row}");
        assert!(row.contains("×"), "{row}");
        assert!(row.contains("! 崩溃模块"), "{row}");
        assert!(row.contains("[分屏]"), "{row}");
        assert!(!row.contains("Ctrl+K"), "{row}");
        assert!(
            hits.targets
                .iter()
                .any(|(_, id)| id == "chrome:tab-close:0")
        );
        assert!(
            !hits
                .targets
                .iter()
                .any(|(_, id)| id == "chrome:tab-close:1"),
            "inactive unhovered tab must hide close hit target to avoid misclicks"
        );
        assert!(!hits.targets.iter().any(|(_, id)| id == "chrome:new-tab"));
        assert!(!hits.targets.iter().any(|(_, id)| id == "chrome:palette"));

        // Hovering inactive tab 1 reveals its close hit target.
        let tab1_rect = hits
            .targets
            .iter()
            .find(|(_, id)| id == "chrome:tab:1")
            .map(|(r, _)| *r)
            .expect("missing chrome:tab:1");
        let mut h_hits = HostHitMap::default();
        let _ = term
            .draw(|f| {
                render_tab_strip(
                    f,
                    f.area(),
                    &props,
                    &theme,
                    (&mut h_hits, Some((tab1_rect.x + 1, 0))),
                )
            })
            .unwrap();
        assert!(
            h_hits
                .targets
                .iter()
                .any(|(_, id)| id == "chrome:tab-close:1"),
            "hovering inactive tab must reveal chrome:tab-close:1"
        );

        // Narrow odd width must never bleed a 2-column CJK glyph off the right edge.
        let mut narrow = Terminal::new(TestBackend::new(25, 1)).unwrap();
        let mut nhits = HostHitMap::default();
        let nprops = TabStripProps {
            central_active: false,
            pending_count: 0,
            tabs: &tabs,
            split_active: false,
            conn_state: &ConnectionState::Disconnected,
        };
        let ncompleted = narrow
            .draw(|f| render_tab_strip(f, f.area(), &nprops, &theme, (&mut nhits, None)))
            .unwrap();
        assert!(ncompleted.buffer[(24, 0)].symbol().width() <= 1);
    }

    #[test]
    fn opencode_adaptive_tab_widths_scale_compress_overflow_and_fade() {
        let conn = ConnectionState::Connected { module_count: 1 };
        let theme = SurfaceTheme::dark(None);

        // 1. 2 slots (控制台 + 1 tab) on 140 cols -> 32 cols each (avail = 129).
        let l2 = solve_opencode_tab_layout(false, 1, Some(0), 129);
        assert_eq!(l2.central_w, 32);
        assert_eq!(l2.widths, vec![32]);

        // 2. 5 slots (控制台 + 4 tabs) on 140 cols -> equal flex 25..=26 cols.
        let l5 = solve_opencode_tab_layout(false, 4, Some(0), 129);
        assert!((25..=26).contains(&l5.central_w), "{l5:?}");
        assert!(l5.widths.iter().all(|&w| (25..=26).contains(&w)), "{l5:?}");
        assert_eq!(l5.central_w + l5.widths.iter().sum::<usize>(), 129);

        // 3. 8 slots (控制台 + 7 tabs) on 140 cols -> active >= 22, inactive >= 8.
        let l8 = solve_opencode_tab_layout(false, 7, Some(3), 129);
        assert!(l8.widths[3] >= TAB_IDEAL_WIDTH, "{l8:?}");
        assert!(l8.central_w >= CENTRAL_PINNED_MIN, "{l8:?}");
        assert!(
            l8.widths
                .iter()
                .enumerate()
                .all(|(i, &w)| i == 3 || w >= TAB_MIN_WIDTH),
            "{l8:?}"
        );
        assert_eq!(l8.central_w + l8.widths.iter().sum::<usize>(), 129);

        // 4. 18 tabs on 120 cols -> 控制台 pinned, overflow badges ‹ / › rendered, active >= 22.
        let many: Vec<TabStripItem<'_>> = (0..18)
            .map(|i| TabStripItem {
                label: if i == 11 {
                    "SuperLongSessionTitleThatOverflows"
                } else {
                    "Tab"
                },
                active: i == 11,
                status: TabStatus::Normal,
            })
            .collect();
        let props = TabStripProps {
            central_active: false,
            pending_count: 0,
            tabs: &many,
            split_active: false,
            conn_state: &conn,
        };
        let mut term = Terminal::new(TestBackend::new(120, 1)).unwrap();
        let mut hits = HostHitMap::default();
        let completed = term
            .draw(|f| render_tab_strip(f, f.area(), &props, &theme, (&mut hits, None)))
            .unwrap();
        let row = row_text(completed.buffer, 0);
        assert!(row.contains("控制台"), "{row}");
        assert!(row.contains('‹') && row.contains('›'), "{row}");

        let active_body = hits
            .targets
            .iter()
            .find(|(_, id)| id == "chrome:tab:11")
            .map(|(r, _)| *r)
            .expect("missing active tab 11");
        let active_close = hits
            .targets
            .iter()
            .find(|(_, id)| id == "chrome:tab-close:11")
            .map(|(r, _)| *r)
            .expect("missing active tab close 11");
        assert!(
            active_body.width + active_close.width >= TAB_IDEAL_WIDTH as u16,
            "active width too small: {} + {}",
            active_body.width,
            active_close.width
        );

        // 5. Overflowing long title fades its trailing non-space fg RGB smoothly toward bg.
        let bg_rgb = resolve_rgb(theme.row_focus_bg, theme.canvas_bg_rgb);
        let dist = |c: Color| {
            let (r, g, b) = resolve_rgb(c, (0, 0, 0));
            (r as i32 - bg_rgb.0 as i32).abs()
                + (g as i32 - bg_rgb.1 as i32).abs()
                + (b as i32 - bg_rgb.2 as i32).abs()
        };
        let mid_x = active_body.x + 5;
        let last_title_x = active_body.right() - 1;
        let mid_dist = dist(completed.buffer[(mid_x, 0)].fg);
        let end_dist = dist(completed.buffer[(last_title_x, 0)].fg);
        assert!(
            end_dist < mid_dist,
            "expected trailing title cell fg closer to bg: mid={mid_dist}, end={end_dist}"
        );
    }

    #[test]
    fn shell_rects_always_reserves_top_tab_strip() {
        let area = Rect::new(0, 0, 80, 24);
        let rects = ShellRects::compute(area);
        assert_eq!(rects.top_bar, Rect::new(0, 0, 80, 1));
        assert_eq!(rects.content, Rect::new(0, 1, 80, 23));
    }
}
