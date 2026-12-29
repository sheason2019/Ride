//! Page 1: Centered borderless floating Central Selector card rendered declaratively.

use ratatui::Frame;
use ratatui::layout::Rect;
use ride_kernel::ConnectionState;

use crate::engine::widgets::text::scroll_top;
use crate::engine::{Style, SurfaceTheme, SurfaceTone, TextSpan, Tone, vnode as h};

use super::central::{CentralProbeStatus, CentralScreen};
use super::central_modals::build_modal_vnode;
use super::meta_ui::{
    BadgeTone, append_feedback_rows, blank_row, card_dims, line_row, line_row_id, lr_row_id,
    rail_span, status_spans, two_tone_page_vnode,
};

const LIST_MAX_WIDTH: u16 = 76;

pub(super) fn render_list_page(
    screen: &CentralScreen,
    frame: &mut Frame,
    area: Rect,
    theme: &SurfaceTheme,
) {
    let body_h = area.height.saturating_sub(u16::from(area.height > 1));
    let (card_w, h_pad, w, max_content_h) = card_dims(area.width, body_h, LIST_MAX_WIDTH);

    let (header_rows, body_rows) = if body_h >= 6 && area.width >= 18 {
        build_list_sections(screen, area, w, max_content_h as usize)
    } else {
        (Vec::new(), Vec::new())
    };
    let modal = screen
        .panel
        .as_ref()
        .map(|p| build_modal_vnode(p, screen.resource_stats.as_ref(), area));
    let tree = two_tone_page_vnode(
        area,
        card_w,
        h_pad,
        header_rows,
        body_rows,
        &[
            ("↑↓", "选择"),
            ("↵", "详情"),
            ("a", "添加"),
            ("r", "探测"),
            ("x", "遗忘"),
            ("s", "设置"),
        ],
        modal,
    );
    h::render_vnode_interactive(
        frame,
        area,
        theme,
        tree,
        &mut screen.hit_map.borrow_mut(),
        screen.hover_pos.get(),
    );
}

fn build_list_sections(
    screen: &CentralScreen,
    area: Rect,
    w: usize,
    max_content_h: usize,
) -> (Vec<h::HostVNode>, Vec<h::HostVNode>) {
    let total = screen.saved_centrals.len() + 1;
    let compact = max_content_h < 14;
    let card_h = if compact { 2 } else { 3 };
    let bottom_h = 2 + usize::from(screen.busy.is_some() || screen.notice.is_some());
    let header_reserve = if area.height >= 12 { 3 } else { 2 };
    let list_budget = max_content_h.saturating_sub(header_reserve + bottom_h);
    let shown = (list_budget / card_h).max(1).min(total);
    let top = scroll_top(
        screen.list_scroll.get(),
        screen.list_cursor,
        total,
        shown,
        1,
    );
    screen.list_scroll.set(top);

    let mut rows = Vec::new();
    let end = (top + shown).min(total);
    for idx in top..end {
        let focused = !screen.list_add_focused && screen.list_cursor == idx;
        append_central_row(screen, idx, focused, w, &mut rows);
        if !compact && idx + 1 < end {
            rows.push(blank_row(w, SurfaceTone::Elevated));
        }
    }
    if !compact {
        rows.push(blank_row(w, SurfaceTone::Elevated));
    }

    let add_bg = if screen.list_add_focused {
        SurfaceTone::RowFocus
    } else {
        SurfaceTone::Elevated
    };
    let add_span = if screen.list_add_focused {
        TextSpan::styled("+ 添加 Central", Tone::Accent)
            .with_bg(add_bg)
            .bold()
    } else {
        TextSpan::styled("+ 添加 Central", Tone::Muted).with_bg(add_bg)
    };
    let pos_label = format!("{}/{}", screen.list_cursor + 1, total);
    rows.push(lr_row_id(
        vec![rail_span(screen.list_add_focused, add_bg), add_span],
        vec![TextSpan::styled(pos_label, Tone::Muted).with_bg(add_bg)],
        w,
        add_bg,
        "list:add",
    ));
    append_feedback_rows(
        screen.busy.as_deref(),
        screen.notice.as_ref(),
        w,
        SurfaceTone::Elevated,
        &mut rows,
    );

    let header_left = vec![
        TextSpan::styled("Ride", Tone::Accent)
            .with_bg(SurfaceTone::Header)
            .bold(),
        TextSpan::styled(" · Central", Tone::Muted).with_bg(SurfaceTone::Header),
    ];
    let hdr = if area.width >= 36 {
        let right = h::rich_text(
            vec![
                TextSpan::styled("s", Tone::Accent)
                    .with_bg(SurfaceTone::Header)
                    .bold(),
                TextSpan::styled(" 设置", Tone::Muted).with_bg(SurfaceTone::Header),
            ],
            Style::row()
                .w(6)
                .h(1)
                .bg(SurfaceTone::Header)
                .with_id("top:settings"),
        );
        h::row(
            Style::row()
                .w(w as u16)
                .h(1)
                .bg(SurfaceTone::Header)
                .justify(crate::engine::Justify::SpaceBetween),
            vec![
                h::rich_text_trunc(
                    header_left,
                    Style::row()
                        .w((w.saturating_sub(7)) as u16)
                        .h(1)
                        .bg(SurfaceTone::Header),
                ),
                right,
            ],
        )
    } else {
        line_row(header_left, w, SurfaceTone::Header)
    };
    (vec![hdr], rows)
}

fn append_central_row(
    screen: &CentralScreen,
    idx: usize,
    focused: bool,
    w: usize,
    out: &mut Vec<h::HostVNode>,
) {
    let (title, meta, tone, badge) = if idx == 0 {
        let (tone, badge) = if screen.active_is_local {
            conn_badge(&screen.conn_state)
        } else {
            probe_badge(screen.probe_cache.get(&screen.local_url).copied(), false)
        };
        let meta = if screen.active_is_local && screen.conn_state.is_ready() {
            format!(
                "{} · {} 模块 · {} 视图",
                screen.local_url,
                screen.modules.len(),
                screen.tui_module_count
            )
        } else {
            screen.local_url.clone()
        };
        ("本机 Central".to_string(), meta, tone, badge)
    } else {
        let saved = &screen.saved_centrals[idx - 1];
        let active_here = !screen.active_is_local && screen.active_url == saved.url;
        let (tone, badge) = if active_here {
            conn_badge(&screen.conn_state)
        } else {
            probe_badge(screen.probe_cache.get(&saved.url).copied(), saved.has_token)
        };
        let label = format_endpoint_label(&saved.url);
        let meta = if active_here && screen.conn_state.is_ready() {
            format!(
                "{} · {} 模块 · {} 视图",
                saved.url,
                screen.modules.len(),
                screen.tui_module_count
            )
        } else if saved.has_token {
            format!("{} · 已存凭证", saved.url)
        } else {
            saved.url.clone()
        };
        (label, meta, tone, badge)
    };

    let row_bg = if focused {
        SurfaceTone::RowFocus
    } else {
        SurfaceTone::Elevated
    };
    let title_span = if focused {
        TextSpan::styled(title, Tone::Default)
            .with_bg(row_bg)
            .bold()
    } else {
        TextSpan::styled(title, Tone::Default).with_bg(row_bg)
    };
    let meta_tone = if focused {
        Tone::Secondary
    } else {
        Tone::Muted
    };
    let row_id = format!("list:central:{idx}");
    out.push(
        lr_row_id(
            vec![rail_span(focused, row_bg), title_span],
            status_spans(tone, &badge, row_bg),
            w,
            row_bg,
            row_id.clone(),
        )
        .hover_surface(),
    );
    out.push(
        line_row_id(
            vec![
                rail_span(focused, row_bg),
                TextSpan::styled(meta, meta_tone).with_bg(row_bg),
            ],
            w,
            row_bg,
            row_id,
        )
        .hover_surface(),
    );
}

pub(super) fn conn_badge(state: &ConnectionState) -> (BadgeTone, String) {
    match state {
        ConnectionState::Connected { .. } => (BadgeTone::Ok, "已连接".to_string()),
        ConnectionState::Syncing => (BadgeTone::Sync, "同步中".to_string()),
        ConnectionState::Connecting => (BadgeTone::Warn, "连接中".to_string()),
        ConnectionState::Disconnected => (BadgeTone::Muted, "未连接".to_string()),
        ConnectionState::Error { message } => {
            if CentralScreen::is_auth_error_message(message) {
                (BadgeTone::Err, "需鉴权".to_string())
            } else {
                (BadgeTone::Err, "异常".to_string())
            }
        }
    }
}

pub(super) fn probe_badge(
    status: Option<CentralProbeStatus>,
    has_token: bool,
) -> (BadgeTone, String) {
    match status.unwrap_or(CentralProbeStatus::Unknown) {
        CentralProbeStatus::Online => (BadgeTone::Ok, "在线".to_string()),
        CentralProbeStatus::AuthRequired => (BadgeTone::Warn, "需鉴权".to_string()),
        CentralProbeStatus::Offline => (BadgeTone::Muted, "离线".to_string()),
        CentralProbeStatus::Unknown => {
            if has_token {
                (BadgeTone::Muted, "已存凭证".to_string())
            } else {
                (BadgeTone::Muted, "未连接".to_string())
            }
        }
    }
}

pub(super) fn format_endpoint_label(url: &str) -> String {
    url.trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string()
}
