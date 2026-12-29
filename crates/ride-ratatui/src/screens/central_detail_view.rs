//! Page 2: Centered borderless two-tone Stained-Glass Central Detail & Modules view.

use ratatui::Frame;
use ratatui::layout::Rect;
use ride_kernel::{ConnectionState, ModuleSyncState};

use crate::engine::{Style, SurfaceTheme, SurfaceTone, TextAlign, TextSpan, Tone, vnode as h};

use super::central::{CentralScreen, DetailZone, SettingsAction};
use super::central_detail_modules::append_zone2_modules;
use super::central_list_view::{conn_badge, format_endpoint_label, probe_badge};
use super::central_modals::build_modal_vnode;
use super::central_resources::format_node_resource_line;
use super::meta_ui::{
    BadgeTone, append_feedback_rows, blank_row, card_dims, fit_two_tone_bands, line_row,
    line_row_id, lr_row, status_spans, two_tone_page_vnode,
};

const DETAIL_MAX_WIDTH: u16 = 90;

pub(super) fn render_detail_page(
    screen: &CentralScreen,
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
    let modal = screen
        .panel
        .as_ref()
        .map(|p| build_modal_vnode(p, screen.resource_stats.as_ref(), area));
    let tree = two_tone_page_vnode(area, card_w, h_pad, zone1, zone2, footer, modal);
    h::render_vnode_interactive(
        frame,
        area,
        theme,
        tree,
        &mut screen.hit_map.borrow_mut(),
        screen.hover_pos.get(),
    );
}

fn build_detail_sections(
    screen: &CentralScreen,
    area: Rect,
    body_h: u16,
    w: usize,
) -> (Vec<h::HostVNode>, Vec<h::HostVNode>) {
    let matches_active = screen.detail_matches_active();
    let ready = matches_active && screen.conn_state.is_ready();
    let zone1_focused = screen.detail_zone == DetailZone::Node;

    let mut zone1 = build_zone1_rows(screen, matches_active, ready, zone1_focused, area, w);
    let max_body_rows = fit_two_tone_bands(
        area.height,
        body_h,
        0,
        screen.busy.is_some() || screen.notice.is_some(),
        &mut zone1,
    );

    let full_settings = build_zone3_settings(screen, max_body_rows, w);
    let settings_natural_h = full_settings.len();
    let (modules_budget, has_sep, settings_rows) = if settings_natural_h == 0 {
        (max_body_rows, false, Vec::new())
    } else if max_body_rows >= settings_natural_h + 3 {
        (max_body_rows - settings_natural_h - 1, true, full_settings)
    } else if max_body_rows >= 4 {
        let s_budget = (max_body_rows / 2).max(2);
        let m_budget = max_body_rows - s_budget;
        (m_budget, false, build_zone3_settings(screen, s_budget, w))
    } else {
        (max_body_rows, false, Vec::new())
    };

    let mut zone2 = Vec::new();
    append_zone2_modules(screen, matches_active, modules_budget, w, &mut zone2);
    if !settings_rows.is_empty() {
        if has_sep && zone2.len() < max_body_rows {
            zone2.push(blank_row(w, SurfaceTone::Elevated));
        }
        let rem = max_body_rows.saturating_sub(zone2.len());
        zone2.extend(settings_rows.into_iter().take(rem));
    }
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
    screen: &CentralScreen,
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
        TextSpan::styled("Central", Tone::Secondary).with_bg(hdr_bg),
    ];
    let header_row = if area.width >= 36 {
        h::row(
            Style::row().w(w as u16).h(1).bg(hdr_bg),
            vec![h::rich_text_trunc(
                breadcrumb,
                Style::row()
                    .w(w.min(12) as u16)
                    .h(1)
                    .bg(hdr_bg)
                    .with_id("detail:back"),
            )],
        )
    } else {
        line_row_id(breadcrumb, w, hdr_bg, "detail:back")
    };

    let mut rows = vec![header_row];
    if area.height >= 16 {
        rows.push(blank_row(w, hdr_bg));
    }

    let name = if screen.detail_is_local {
        "本机 Central".to_string()
    } else {
        format_endpoint_label(&screen.detail_url)
    };
    let (tone, badge) = if matches_active {
        conn_badge(&screen.conn_state)
    } else if screen.busy.is_some() {
        (BadgeTone::Sync, "连接中".to_string())
    } else {
        let has_token = screen
            .saved_centrals
            .iter()
            .any(|s| s.url == screen.detail_url && s.has_token);
        probe_badge(
            screen.probe_cache.get(&screen.detail_url).copied(),
            has_token,
        )
    };
    rows.push(lr_row(
        vec![TextSpan::styled(name, Tone::Default).with_bg(hdr_bg).bold()],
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
        vec![TextSpan::styled(sub, sub_tone).with_bg(hdr_bg)],
        w,
        hdr_bg,
    ));

    if matches_active && let Some(snap) = &screen.resource_stats {
        rows.push(line_row_id(
            vec![TextSpan::styled(format_node_resource_line(snap), Tone::Muted).with_bg(hdr_bg)],
            w,
            hdr_bg,
            "detail:resources",
        ));
    }

    if area.height >= 18 {
        rows.push(blank_row(w, hdr_bg));
    }

    let enter_disabled = ready && !screen.has_available_routes;
    let cta_label = if enter_disabled {
        "进入工作区（无可用路由）"
    } else if ready {
        "进入工作区 →"
    } else {
        "连接节点"
    };
    let (cta_fg, cta_bg, cta_bold) = if enter_disabled {
        (Tone::Muted, SurfaceTone::Chip, false)
    } else if focused {
        (Tone::Inverse, SurfaceTone::Cta, true)
    } else {
        (Tone::Accent, SurfaceTone::Chip, true)
    };
    let span = TextSpan::styled(cta_label, cta_fg).with_bg(cta_bg);
    let span = if cta_bold { span.bold() } else { span };
    let mut cta_style = Style::row().w(w as u16).h(1).bg(cta_bg);
    if !enter_disabled {
        cta_style = cta_style.with_id("detail:cta");
    }
    rows.push(h::rich_text_align(vec![span], TextAlign::Center, cta_style));
    rows
}

fn build_zone3_settings(screen: &CentralScreen, budget: usize, w: usize) -> Vec<h::HostVNode> {
    if budget == 0 || !screen.has_detail_settings() {
        return Vec::new();
    }
    let body_bg = SurfaceTone::Elevated;
    let focused = screen.detail_zone == DetailZone::Settings;
    let title_tone = if focused { Tone::Accent } else { Tone::Default };
    let mut rows = vec![line_row(
        vec![TextSpan::styled("设置", title_tone).with_bg(body_bg).bold()],
        w,
        body_bg,
    )];
    if budget == 1 {
        return rows;
    }

    let actions = screen.detail_settings_actions();
    let active_cursor = screen.settings_cursor.min(actions.len() - 1);
    for (idx, action) in actions
        .into_iter()
        .take(budget.saturating_sub(1))
        .enumerate()
    {
        let is_selected = focused && idx == active_cursor;
        let (id, label, fg, bg, bold) = match action {
            SettingsAction::Auth if is_selected => (
                "detail:settings:auth",
                "t 鉴权",
                Tone::Inverse,
                SurfaceTone::Cta,
                true,
            ),
            SettingsAction::Auth => (
                "detail:settings:auth",
                "t 鉴权",
                Tone::Accent,
                SurfaceTone::Chip,
                true,
            ),
            SettingsAction::Forget if is_selected => (
                "detail:settings:forget",
                "x 移除 Central",
                Tone::Error,
                SurfaceTone::RowFocus,
                true,
            ),
            SettingsAction::Forget => (
                "detail:settings:forget",
                "x 移除 Central",
                Tone::Error,
                SurfaceTone::Chip,
                false,
            ),
        };
        let span = TextSpan::styled(label, fg).with_bg(bg);
        let span = if bold { span.bold() } else { span };
        rows.push(h::rich_text_align(
            vec![span],
            TextAlign::Center,
            Style::row().w(w as u16).h(1).bg(bg).with_id(id),
        ));
    }
    rows
}

fn node_summary_line(screen: &CentralScreen, matches_active: bool) -> String {
    if !matches_active {
        return screen.detail_url.clone();
    }
    let sync_note = match &screen.sync_state {
        ModuleSyncState::Downloading {
            completed,
            total,
            current,
            ..
        } => format!("下载 {completed}/{total} · {current}"),
        ModuleSyncState::Mounting {
            completed,
            total,
            current,
        } => format!("挂载 {completed}/{total} · {current}"),
        ModuleSyncState::FetchingManifest => "同步清单…".to_string(),
        ModuleSyncState::Error { message } => message.clone(),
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

fn detail_footer_items(screen: &CentralScreen) -> &'static [(&'static str, &'static str)] {
    match screen.detail_zone {
        DetailZone::Node => {
            let ready = screen.detail_matches_active() && screen.conn_state.is_ready();
            let has_settings = screen.has_detail_settings();
            match (ready, screen.has_available_routes, has_settings) {
                (true, true, true) => &[
                    ("↵", "进入工作区"),
                    ("↓", "模块"),
                    ("m", "资源"),
                    ("s", "设置"),
                    ("Esc", "返回"),
                ],
                (true, true, false) => &[
                    ("↵", "进入工作区"),
                    ("↓", "模块"),
                    ("m", "资源"),
                    ("Esc", "返回"),
                ],
                (true, false, true) => &[
                    ("↵", "进入工作区（无可用路由）"),
                    ("↓", "模块"),
                    ("m", "资源"),
                    ("s", "设置"),
                    ("Esc", "返回"),
                ],
                (true, false, false) => &[
                    ("↵", "进入工作区（无可用路由）"),
                    ("↓", "模块"),
                    ("m", "资源"),
                    ("Esc", "返回"),
                ],
                (false, _, true) => &[
                    ("↵", "连接节点"),
                    ("r", "重连"),
                    ("↓", "模块"),
                    ("s", "设置"),
                    ("Esc", "返回"),
                ],
                (false, _, false) => &[
                    ("↵", "连接节点"),
                    ("r", "重连"),
                    ("↓", "模块"),
                    ("Esc", "返回"),
                ],
            }
        }
        DetailZone::Install => &[("↵", "安装模块"), ("↑↓", "选择"), ("Esc", "返回")],
        DetailZone::Filter => {
            if screen.filter_query.input.is_empty() {
                &[
                    ("↑↓", "选择"),
                    ("↵", "模块"),
                    ("Ctrl+U", "清空"),
                    ("Esc", "返回"),
                ]
            } else {
                &[
                    ("↑↓", "选择"),
                    ("↵", "模块"),
                    ("Ctrl+U", "清空"),
                    ("Esc", "清除"),
                ]
            }
        }
        DetailZone::Modules => {
            let no_routes = screen.detail_matches_active()
                && screen.conn_state.is_ready()
                && !screen.has_available_routes;
            if no_routes {
                &[
                    ("↑↓", "选择"),
                    ("↵", "详情"),
                    ("i", "安装"),
                    ("m", "资源"),
                    ("w", "进入工作区（无可用路由）"),
                    ("Esc", "返回"),
                ]
            } else {
                &[
                    ("↑↓", "选择"),
                    ("↵", "详情"),
                    ("i", "安装"),
                    ("m", "资源"),
                    ("w", "工作区"),
                    ("Esc", "返回"),
                ]
            }
        }
        DetailZone::Settings => {
            let actions = screen.detail_settings_actions();
            let active = actions
                .get(screen.settings_cursor.min(actions.len().saturating_sub(1)))
                .copied();
            match active {
                Some(SettingsAction::Auth) => &[
                    ("↵", "鉴权"),
                    ("↑↓", "选择"),
                    ("↑", "模块"),
                    ("Esc", "返回"),
                ],
                Some(SettingsAction::Forget) => &[
                    ("↵", "移除 Central"),
                    ("↑↓", "选择"),
                    ("↑", "模块"),
                    ("Esc", "返回"),
                ],
                None => &[("↑", "模块"), ("Tab", "顶部"), ("Esc", "返回")],
            }
        }
    }
}
