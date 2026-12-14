//! Page 2: Centered borderless two-tone Stained-Glass Daemon Detail & Installed Bundles view.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_client::{BundleSyncState, ConnectionState};

use super::daemon::{DaemonScreen, DetailZone};
use super::daemon_detail_bundles::append_zone2_bundles;
use super::daemon_list_view::{conn_badge, format_endpoint_label};
use super::daemon_modals::render_modal;
use super::kit::{
    SurfaceTheme, Tone, append_feedback_line, card_layout, card_top_actions, chip_span, rail_span,
    render_keybar, render_two_tone_sections, row_lr_bg, split_page_areas, status_spans,
    styled_line_bg,
};

const DETAIL_MAX_WIDTH: u16 = 90;

pub(super) fn render_detail_page(
    screen: &DaemonScreen,
    frame: &mut Frame,
    area: Rect,
    theme: &SurfaceTheme,
) {
    let (body_area, foot_area) = split_page_areas(frame, area, theme);

    render_detail_body(screen, frame, body_area, theme);
    render_detail_footer(screen, frame, foot_area, theme);

    if let Some(panel) = &screen.panel {
        render_modal(panel, frame, area, theme);
    }
}

fn render_detail_body(screen: &DaemonScreen, frame: &mut Frame, area: Rect, theme: &SurfaceTheme) {
    if area.height < 6 || area.width < 18 {
        return;
    }
    let layout = card_layout(area, DETAIL_MAX_WIDTH);
    let w = layout.inner_w;
    let matches_active = screen.detail_matches_active();
    let ready = matches_active && screen.conn_state.is_ready();
    let zone1_focused = screen.detail_zone == DetailZone::Node;

    let mut zone1_lines =
        build_zone1_lines(screen, matches_active, ready, zone1_focused, area, w, theme);
    let top_pad = u16::from(area.height >= 8);
    let seam_pad = u16::from(area.height >= 14);
    let header_outer_h = (top_pad + zone1_lines.len() as u16 + seam_pad).min(area.height / 2 + 2);
    zone1_lines.truncate(header_outer_h.saturating_sub(top_pad) as usize);

    let body_top_pad = u16::from(area.height >= 14);
    let bot_pad = u16::from(area.height >= 8);
    let shadow_reserve = u16::from(area.height >= 6);
    let avail_h = area.height.saturating_sub(shadow_reserve).max(1);
    let reserve_feedback = usize::from(screen.busy.is_some() || screen.notice.is_some());
    let max_zone2_rows = (avail_h as usize)
        .saturating_sub(header_outer_h as usize + body_top_pad as usize + bot_pad as usize);
    let zone2_budget = max_zone2_rows.saturating_sub(reserve_feedback);

    let mut zone2_lines = Vec::new();
    append_zone2_bundles(
        screen,
        matches_active,
        zone2_budget,
        w,
        theme,
        &mut zone2_lines,
    );
    append_feedback_line(
        screen.busy.as_deref(),
        screen.notice.as_ref(),
        w,
        theme.card_bg,
        theme,
        &mut zone2_lines,
    );

    let zone2_content_h = (zone2_lines.len() as u16).max(1);
    let card_h = (header_outer_h + body_top_pad + zone2_content_h + bot_pad)
        .min(avail_h)
        .max(4);
    let y = area.y + avail_h.saturating_sub(card_h) / 2;
    let rect = Rect::new(layout.outer.x, y, layout.outer.width, card_h);
    render_two_tone_sections(
        frame,
        rect,
        header_outer_h,
        body_top_pad,
        zone1_lines,
        zone2_lines,
        theme.card_bg,
        theme,
    );
}

fn build_zone1_lines(
    screen: &DaemonScreen,
    matches_active: bool,
    ready: bool,
    focused: bool,
    area: Rect,
    w: usize,
    theme: &SurfaceTheme,
) -> Vec<Line<'static>> {
    let hdr_bg = theme.card_header_bg;
    let arrow_color = if focused {
        theme.accent
    } else {
        theme.fg_muted
    };
    let breadcrumb = vec![
        Span::styled("← ", Style::new().fg(arrow_color).bg(hdr_bg).bold()),
        Span::styled("守护进程", Style::new().fg(theme.fg_secondary).bg(hdr_bg)),
    ];
    let header_row = if area.width >= 36 {
        row_lr_bg(breadcrumb, card_top_actions(hdr_bg, theme), w, hdr_bg)
    } else {
        styled_line_bg(breadcrumb, w, hdr_bg)
    };

    let mut lines = vec![header_row];
    if area.height >= 16 {
        lines.push(styled_line_bg(Vec::new(), w, hdr_bg));
    }

    let name = if screen.detail_is_local {
        "本地守护进程".to_string()
    } else {
        format_endpoint_label(&screen.detail_url)
    };
    let (tone, badge) = if matches_active {
        conn_badge(&screen.conn_state)
    } else if screen.busy.is_some() {
        (Tone::Sync, "连接中".to_string())
    } else {
        (Tone::Muted, "未连接".to_string())
    };
    lines.push(row_lr_bg(
        vec![
            rail_span(focused, hdr_bg, theme),
            Span::styled(name, Style::new().fg(theme.fg_primary).bg(hdr_bg).bold()),
        ],
        status_spans(tone, &badge, hdr_bg, theme),
        w,
        hdr_bg,
    ));

    let sub = node_summary_line(screen, matches_active);
    let sub_color = if matches!(screen.conn_state, ConnectionState::Error { .. }) && matches_active
    {
        theme.status_err
    } else {
        theme.fg_secondary
    };
    lines.push(styled_line_bg(
        vec![
            rail_span(focused, hdr_bg, theme),
            Span::styled(sub, Style::new().fg(sub_color).bg(hdr_bg)),
        ],
        w,
        hdr_bg,
    ));

    if area.height >= 18 {
        lines.push(styled_line_bg(Vec::new(), w, hdr_bg));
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
    let cta_style = if enter_disabled {
        Style::new().fg(theme.fg_muted).bg(theme.chip_bg)
    } else if cta_primary {
        Style::new().fg(theme.cta_fg).bg(theme.cta_bg).bold()
    } else {
        Style::new().fg(theme.accent).bg(theme.chip_bg).bold()
    };
    let mut row = vec![
        rail_span(focused, hdr_bg, theme),
        Span::styled(format!(" {cta_label} "), cta_style),
        Span::styled("  ", Style::new().bg(hdr_bg)),
    ];
    for (idx, chip) in secondary_chips(screen, focused, ready, theme)
        .into_iter()
        .enumerate()
    {
        if idx > 0 {
            row.push(Span::styled(" ", Style::new().bg(hdr_bg)));
        }
        row.push(chip);
    }
    lines.push(styled_line_bg(row, w, hdr_bg));
    lines
}

fn secondary_chips(
    screen: &DaemonScreen,
    zone1_focused: bool,
    ready: bool,
    theme: &SurfaceTheme,
) -> Vec<Span<'static>> {
    let refresh_verb = if ready { "刷新" } else { "重连" };
    let mut out = vec![
        chip_span(
            "r",
            refresh_verb,
            zone1_focused && screen.zone_action_idx == 1,
            theme,
        ),
        chip_span(
            "t",
            "鉴权",
            zone1_focused && screen.zone_action_idx == 2,
            theme,
        ),
        chip_span(
            "e",
            "地址",
            zone1_focused && screen.zone_action_idx == 3,
            theme,
        ),
    ];
    if !screen.detail_is_local {
        out.push(chip_span(
            "x",
            "遗忘",
            zone1_focused && screen.zone_action_idx == 4,
            theme,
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

fn render_detail_footer(
    screen: &DaemonScreen,
    frame: &mut Frame,
    area: Rect,
    theme: &SurfaceTheme,
) {
    if screen.filter_active {
        render_keybar(
            frame,
            area,
            &[
                ("/", "过滤中"),
                ("↵", "锁定"),
                ("Ctrl+U", "清空"),
                ("Esc", "清除"),
            ],
            theme,
        );
        return;
    }
    match screen.detail_zone {
        DetailZone::Node => {
            let ready = screen.detail_matches_active() && screen.conn_state.is_ready();
            let primary_verb = if ready && screen.has_available_routes {
                "进入工作区"
            } else if ready {
                "进入工作区（无可用路由）"
            } else {
                "连接节点"
            };
            render_keybar(
                frame,
                area,
                &[
                    ("↵", primary_verb),
                    ("←→", "动作"),
                    ("↓", "扩展包"),
                    ("Esc", "返回"),
                    ("?", ""),
                ],
                theme,
            );
        }
        DetailZone::Bundles => {
            let workspace_verb = if screen.detail_matches_active()
                && screen.conn_state.is_ready()
                && !screen.has_available_routes
            {
                "进入工作区（无可用路由）"
            } else {
                "工作区"
            };
            let has_pending = screen
                .filtered_bundles()
                .get(screen.bundle_cursor)
                .is_some_and(|(_, b)| !b.pending_modules.is_empty());
            if has_pending {
                render_keybar(
                    frame,
                    area,
                    &[
                        ("↑↓", "选择"),
                        ("p", "审批"),
                        ("x", "卸载"),
                        ("i", "安装"),
                        ("/", "过滤"),
                        ("w", workspace_verb),
                        ("?", ""),
                    ],
                    theme,
                );
            } else {
                render_keybar(
                    frame,
                    area,
                    &[
                        ("↑↓", "选择"),
                        ("Space", "启停"),
                        ("i", "安装"),
                        ("x", "卸载"),
                        ("/", "过滤"),
                        ("w", workspace_verb),
                        ("?", ""),
                    ],
                    theme,
                );
            }
        }
    }
}
