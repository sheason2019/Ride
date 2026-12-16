//! Page 2: Centered borderless two-tone Stained-Glass Daemon Detail & Bundles view.

use ratatui::Frame;
use ratatui::layout::Rect;
use ride_kernel::{BundleSyncState, ConnectionState};

use crate::engine::{SurfaceTheme, SurfaceTone, TextSpan, Tone, vnode as h};

use super::daemon::{DaemonScreen, DetailZone};
use super::daemon_detail_bundles::append_zone2_bundles;
use super::daemon_list_view::{conn_badge, format_endpoint_label};
use super::daemon_modals::build_modal_vnode;
use super::meta_ui::{
    BadgeTone, append_feedback_rows, blank_row, card_dims, card_top_actions, line_row, lr_row,
    rail_span, status_spans, two_tone_page_vnode,
};

const DETAIL_MAX_WIDTH: u16 = 90;

pub(super) fn render_detail_page(
    screen: &DaemonScreen,
    frame: &mut Frame,
    area: Rect,
    theme: &SurfaceTheme,
) {
    let body_h = area.height.saturating_sub(u16::from(area.height > 1));
    let (card_w, h_pad, w, _) = card_dims(area.width, body_h, DETAIL_MAX_WIDTH);

    let (zone1, zone2) = if body_h >= 6 && area.width >= 18 {
        build_detail_sections(screen, area, body_h, w)
    } else {
        (Vec::new(), Vec::new())
    };
    let footer = detail_footer_items(screen);
    let modal = screen.panel.as_ref().map(|p| build_modal_vnode(p, area));
    let tree = two_tone_page_vnode(
        area.width,
        area.height,
        card_w,
        h_pad,
        zone1,
        zone2,
        footer,
        modal,
    );
    h::render_vnode(frame, area, theme, tree);
}

fn build_detail_sections(
    screen: &DaemonScreen,
    area: Rect,
    body_h: u16,
    w: usize,
) -> (Vec<h::HostVNode>, Vec<h::HostVNode>) {
    let matches_active = screen.detail_matches_active();
    let ready = matches_active && screen.conn_state.is_ready();
    let zone1_focused = screen.detail_zone == DetailZone::Node;

    let mut zone1 = build_zone1_rows(screen, matches_active, ready, zone1_focused, area, w);
    let top_pad = u16::from(area.height >= 8);
    let seam_pad = u16::from(area.height >= 12);
    let header_outer_h = (top_pad + zone1.len() as u16 + seam_pad).min(area.height / 2 + 2);
    zone1.truncate(header_outer_h.saturating_sub(top_pad) as usize);

    let body_top_pad = u16::from(area.height >= 14);
    let bot_pad = u16::from(area.height >= 8);
    let shadow_reserve = u16::from(body_h >= 6);
    let avail_h = body_h.saturating_sub(shadow_reserve).max(1);
    let reserve_feedback = usize::from(screen.busy.is_some() || screen.notice.is_some());
    let max_zone2_rows = (avail_h as usize)
        .saturating_sub(header_outer_h as usize + body_top_pad as usize + bot_pad as usize);
    let zone2_budget = max_zone2_rows.saturating_sub(reserve_feedback);

    let mut zone2 = Vec::new();
    append_zone2_bundles(screen, matches_active, zone2_budget, w, &mut zone2);
    append_feedback_rows(
        screen.busy.as_deref(),
        screen.notice.as_ref(),
        w,
        SurfaceTone::Elevated,
        &mut zone2,
    );
    (zone1, zone2)
}

fn build_zone1_rows(
    screen: &DaemonScreen,
    matches_active: bool,
    ready: bool,
    focused: bool,
    area: Rect,
    w: usize,
) -> Vec<h::HostVNode> {
    let hdr_bg = SurfaceTone::Header;
    let arrow_tone = if focused { Tone::Accent } else { Tone::Muted };
    let breadcrumb = vec![
        TextSpan::styled("← ", arrow_tone).with_bg(hdr_bg).bold(),
        TextSpan::styled("守护进程", Tone::Secondary).with_bg(hdr_bg),
    ];
    let header_row = if area.width >= 36 {
        lr_row(breadcrumb, card_top_actions(hdr_bg), w, hdr_bg)
    } else {
        line_row(breadcrumb, w, hdr_bg)
    };

    let mut rows = vec![header_row];
    if area.height >= 16 {
        rows.push(blank_row(w, hdr_bg));
    }

    let name = if screen.detail_is_local {
        "本地守护进程".to_string()
    } else {
        format_endpoint_label(&screen.detail_url)
    };
    let (tone, badge) = if matches_active {
        conn_badge(&screen.conn_state)
    } else if screen.busy.is_some() {
        (BadgeTone::Sync, "连接中".to_string())
    } else {
        (BadgeTone::Muted, "未连接".to_string())
    };
    rows.push(lr_row(
        vec![
            rail_span(focused, hdr_bg),
            TextSpan::styled(name, Tone::Default).with_bg(hdr_bg).bold(),
        ],
        status_spans(tone, &badge, hdr_bg),
        w,
        hdr_bg,
    ));

    let sub = node_summary_line(screen, matches_active);
    let sub_tone = if matches!(screen.conn_state, ConnectionState::Error { .. }) && matches_active {
        Tone::Error
    } else {
        Tone::Secondary
    };
    rows.push(line_row(
        vec![
            rail_span(focused, hdr_bg),
            TextSpan::styled(sub, sub_tone).with_bg(hdr_bg),
        ],
        w,
        hdr_bg,
    ));

    if area.height >= 18 {
        rows.push(blank_row(w, hdr_bg));
    }

    let enter_disabled = ready && !screen.has_available_routes;
    let cta_label = if enter_disabled {
        "↵ 进入工作区（无可用路由）"
    } else if ready {
        "↵ 进入工作区"
    } else {
        "↵ 连接节点"
    };
    let cta_primary = !enter_disabled && (!focused || screen.zone_action_idx == 0);
    let cta_span = if enter_disabled {
        TextSpan::styled(format!(" {cta_label} "), Tone::Muted).with_bg(SurfaceTone::Chip)
    } else if cta_primary {
        TextSpan::styled(format!(" {cta_label} "), Tone::Inverse)
            .with_bg(SurfaceTone::Cta)
            .bold()
    } else {
        TextSpan::styled(format!(" {cta_label} "), Tone::Accent)
            .with_bg(SurfaceTone::Chip)
            .bold()
    };

    let mut cta_spans = vec![
        rail_span(focused, hdr_bg),
        cta_span,
        TextSpan::raw("  ").with_bg(hdr_bg),
    ];
    for (idx, chip) in secondary_chips(screen, focused, ready)
        .into_iter()
        .enumerate()
    {
        if idx > 0 {
            cta_spans.push(TextSpan::raw(" ").with_bg(hdr_bg));
        }
        cta_spans.push(chip);
    }
    rows.push(line_row(cta_spans, w, hdr_bg));
    rows
}

fn secondary_chips(screen: &DaemonScreen, zone1_focused: bool, ready: bool) -> Vec<TextSpan> {
    let refresh_verb = if ready { "刷新" } else { "重连" };
    let chip = |k: &str, v: &str, act: bool| {
        if act {
            TextSpan::styled(format!(" {k} {v} "), Tone::Accent)
                .with_bg(SurfaceTone::RowFocus)
                .bold()
        } else {
            TextSpan::styled(format!(" {k} {v} "), Tone::Muted).with_bg(SurfaceTone::Chip)
        }
    };
    let mut out = vec![
        chip(
            "r",
            refresh_verb,
            zone1_focused && screen.zone_action_idx == 1,
        ),
        chip("t", "鉴权", zone1_focused && screen.zone_action_idx == 2),
        chip("e", "地址", zone1_focused && screen.zone_action_idx == 3),
    ];
    if !screen.detail_is_local {
        out.push(chip(
            "x",
            "遗忘",
            zone1_focused && screen.zone_action_idx == 4,
        ));
    }
    out
}

fn node_summary_line(screen: &DaemonScreen, matches_active: bool) -> String {
    if !matches_active {
        return screen.detail_url.clone();
    }
    let sync_note = match &screen.sync_state {
        BundleSyncState::Downloading {
            completed,
            total,
            current,
            ..
        } => format!("下载 {completed}/{total} · {current}"),
        BundleSyncState::Mounting {
            completed,
            total,
            current,
        } => format!("挂载 {completed}/{total} · {current}"),
        BundleSyncState::FetchingManifest => "同步清单…".to_string(),
        BundleSyncState::Error { message } => message.clone(),
        _ => String::new(),
    };
    match &screen.conn_state {
        ConnectionState::Connected { module_count, .. } => {
            let base = format!(
                "{} · {} 个后端模块 · {} 个 TUI 视图",
                screen.detail_url, module_count, screen.tui_module_count
            );
            if sync_note.is_empty() {
                base
            } else {
                format!("{base} · {sync_note}")
            }
        }
        ConnectionState::Error { message } => format!("{} · {message}", screen.detail_url),
        _ if !sync_note.is_empty() => format!("{} · {sync_note}", screen.detail_url),
        _ => screen.detail_url.clone(),
    }
}

fn detail_footer_items(screen: &DaemonScreen) -> &'static [(&'static str, &'static str)] {
    if screen.filter_active {
        return &[
            ("/", "过滤中"),
            ("↵", "锁定"),
            ("Ctrl+U", "清空"),
            ("Esc", "清除"),
        ];
    }
    match screen.detail_zone {
        DetailZone::Node => {
            let ready = screen.detail_matches_active() && screen.conn_state.is_ready();
            if ready && screen.has_available_routes {
                &[
                    ("↵", "进入工作区"),
                    ("←→", "动作"),
                    ("↓", "扩展包"),
                    ("Esc", "返回"),
                    ("?", ""),
                ]
            } else if ready {
                &[
                    ("↵", "进入工作区（无可用路由）"),
                    ("←→", "动作"),
                    ("↓", "扩展包"),
                    ("Esc", "返回"),
                    ("?", ""),
                ]
            } else {
                &[
                    ("↵", "连接节点"),
                    ("←→", "动作"),
                    ("↓", "扩展包"),
                    ("Esc", "返回"),
                    ("?", ""),
                ]
            }
        }
        DetailZone::Bundles => {
            let no_routes = screen.detail_matches_active()
                && screen.conn_state.is_ready()
                && !screen.has_available_routes;
            let has_pending = screen
                .filtered_bundles()
                .get(screen.bundle_cursor)
                .is_some_and(|(_, b)| {
                    !b.pending_permissions.is_empty() || !b.pending_channel_approvals.is_empty()
                });
            match (has_pending, no_routes) {
                (true, true) => &[
                    ("↑↓", "选择"),
                    ("p", "审批"),
                    ("x", "卸载"),
                    ("i", "安装"),
                    ("/", "过滤"),
                    ("w", "进入工作区（无可用路由）"),
                    ("?", ""),
                ],
                (true, false) => &[
                    ("↑↓", "选择"),
                    ("p", "审批"),
                    ("x", "卸载"),
                    ("i", "安装"),
                    ("/", "过滤"),
                    ("w", "工作区"),
                    ("?", ""),
                ],
                (false, true) => &[
                    ("↑↓", "选择"),
                    ("Space", "启停"),
                    ("i", "安装"),
                    ("x", "卸载"),
                    ("/", "过滤"),
                    ("w", "进入工作区（无可用路由）"),
                    ("?", ""),
                ],
                (false, false) => &[
                    ("↑↓", "选择"),
                    ("Space", "启停"),
                    ("i", "安装"),
                    ("x", "卸载"),
                    ("/", "过滤"),
                    ("w", "工作区"),
                    ("?", ""),
                ],
            }
        }
    }
}
