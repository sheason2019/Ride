//! Page 2: Centered sparse Daemon Detail & Installed Bundles management view.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ride_client::{BundleSyncState, ConnectionState};
use ride_tui_widgets::theme::{BG, BORDER_FG, CODE_FG, ERROR_FG, MUTED_FG, RIDE_ORANGE};
use unicode_width::UnicodeWidthStr;

use super::daemon::{DaemonScreen, DetailZone};
use super::daemon_detail_bundles::append_zone2_bundles;
use super::daemon_list_view::{conn_badge, format_endpoint_label};
use super::daemon_modals::render_modal;
use super::kit::{
    PRIMARY_FG, Tone, append_feedback_line, centered_stage, chip_span, divider_line, rail_span,
    render_keybar, row_lr, split_page_areas, status_spans, styled_line,
};

const DETAIL_MAX_WIDTH: u16 = 90;

pub(super) fn render_detail_page(screen: &DaemonScreen, frame: &mut Frame, area: Rect) {
    let (body_area, foot_area) = split_page_areas(frame, area);

    render_detail_body(screen, frame, body_area);
    render_detail_footer(screen, frame, foot_area);

    if let Some(panel) = &screen.panel {
        render_modal(panel, frame, area);
    }
}

fn render_detail_body(screen: &DaemonScreen, frame: &mut Frame, area: Rect) {
    if area.height < 6 || area.width < 18 {
        return;
    }
    let stage = centered_stage(area, DETAIL_MAX_WIDTH, area.height.min(34));
    let w = stage.width as usize;
    let matches_active = screen.detail_matches_active();
    let ready = matches_active && screen.conn_state.is_ready();
    let zone1_focused = screen.detail_zone == DetailZone::Node;

    let mut lines = Vec::new();
    lines.push(render_breadcrumb(zone1_focused, w));
    if area.height >= 22 {
        lines.push(styled_line(Vec::new(), w));
    }

    append_zone1_node(
        screen,
        matches_active,
        ready,
        zone1_focused,
        area.height,
        w,
        &mut lines,
    );
    lines.push(divider_line(w));
    if area.height >= 24 {
        lines.push(styled_line(Vec::new(), w));
    }

    let reserve_feedback = usize::from(screen.busy.is_some() || screen.notice.is_some());
    let used = lines.len();
    let zone2_budget = (stage.height as usize).saturating_sub(used + reserve_feedback);
    append_zone2_bundles(screen, matches_active, zone2_budget, w, &mut lines);

    append_feedback_line(
        screen.busy.as_deref(),
        screen.notice.as_ref(),
        w,
        &mut lines,
    );
    frame.render_widget(
        Paragraph::new(lines).style(Style::new().bg(BG).fg(PRIMARY_FG)),
        stage,
    );
}

fn render_breadcrumb(zone1_focused: bool, w: usize) -> Line<'static> {
    let arrow_color = if zone1_focused { RIDE_ORANGE } else { MUTED_FG };
    row_lr(
        vec![
            Span::styled("← ", Style::new().fg(arrow_color).bg(BG).bold()),
            Span::styled("守护进程", Style::new().fg(MUTED_FG).bg(BG)),
        ],
        vec![
            Span::styled("[s] ", Style::new().fg(RIDE_ORANGE).bg(BG).bold()),
            Span::styled("设置  ", Style::new().fg(MUTED_FG).bg(BG)),
            Span::styled("[?]", Style::new().fg(RIDE_ORANGE).bg(BG).bold()),
        ],
        w,
    )
}

fn append_zone1_node(
    screen: &DaemonScreen,
    matches_active: bool,
    ready: bool,
    focused: bool,
    total_h: u16,
    w: usize,
    lines: &mut Vec<Line<'static>>,
) {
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
    lines.push(row_lr(
        vec![
            rail_span(focused),
            Span::styled(name, Style::new().fg(PRIMARY_FG).bg(BG).bold()),
        ],
        status_spans(tone, &badge),
        w,
    ));

    let sub = node_summary_line(screen, matches_active);
    let sub_color = if matches!(screen.conn_state, ConnectionState::Error { .. }) && matches_active
    {
        ERROR_FG
    } else {
        MUTED_FG
    };
    lines.push(styled_line(
        vec![
            rail_span(focused),
            Span::styled(sub, Style::new().fg(sub_color).bg(BG)),
        ],
        w,
    ));

    let cta_label = if ready {
        "↵ 进入工作区"
    } else {
        "↵ 连接节点"
    };
    let boxed_cta = focused && total_h >= 20 && w >= 54;
    if boxed_cta {
        lines.push(styled_line(vec![rail_span(true)], w));
        append_boxed_cta_and_chips(screen, cta_label, ready, w, lines);
    } else {
        append_compact_cta_and_chips(screen, cta_label, ready, focused, w, lines);
    }
}

fn append_boxed_cta_and_chips(
    screen: &DaemonScreen,
    cta_label: &str,
    ready: bool,
    w: usize,
    lines: &mut Vec<Line<'static>>,
) {
    let cta_active = screen.zone_action_idx == 0;
    let box_color = if cta_active { RIDE_ORANGE } else { BORDER_FG };
    let cta_style = if cta_active {
        Style::new().fg(RIDE_ORANGE).bg(BG).bold()
    } else if ready {
        Style::new().fg(CODE_FG).bg(BG).bold()
    } else {
        Style::new().fg(PRIMARY_FG).bg(BG)
    };

    let inner = format!(" {cta_label}  ");
    let inner_w = inner.width();
    let top_bar = format!("┌{}┐", "─".repeat(inner_w));
    let bot_bar = format!("└{}┘", "─".repeat(inner_w));

    lines.push(styled_line(
        vec![
            rail_span(true),
            Span::styled(top_bar, Style::new().fg(box_color).bg(BG)),
        ],
        w,
    ));

    let mut mid = vec![
        rail_span(true),
        Span::styled("│", Style::new().fg(box_color).bg(BG)),
        Span::styled(inner, cta_style),
        Span::styled("│", Style::new().fg(box_color).bg(BG)),
        Span::styled("   ", Style::new().bg(BG)),
    ];
    mid.extend(secondary_chips(screen, true, ready));
    lines.push(styled_line(mid, w));

    lines.push(styled_line(
        vec![
            rail_span(true),
            Span::styled(bot_bar, Style::new().fg(box_color).bg(BG)),
        ],
        w,
    ));
}

fn append_compact_cta_and_chips(
    screen: &DaemonScreen,
    cta_label: &str,
    ready: bool,
    focused: bool,
    w: usize,
    lines: &mut Vec<Line<'static>>,
) {
    let cta_style = if focused && screen.zone_action_idx == 0 {
        Style::new().fg(RIDE_ORANGE).bg(BG).bold()
    } else if ready {
        Style::new().fg(CODE_FG).bg(BG).bold()
    } else {
        Style::new().fg(MUTED_FG).bg(BG)
    };
    let mut row = vec![
        rail_span(focused),
        Span::styled(format!("[ {cta_label} ]"), cta_style),
        Span::styled("  ", Style::new().bg(BG)),
    ];
    row.extend(secondary_chips(screen, focused, ready));
    lines.push(styled_line(row, w));
}

fn secondary_chips(screen: &DaemonScreen, zone1_focused: bool, ready: bool) -> Vec<Span<'static>> {
    let refresh_verb = if ready { "刷新" } else { "重连" };
    let mut out = vec![
        chip_span(
            "r",
            refresh_verb,
            zone1_focused && screen.zone_action_idx == 1,
        ),
        chip_span("t", "鉴权", zone1_focused && screen.zone_action_idx == 2),
        chip_span("e", "地址", zone1_focused && screen.zone_action_idx == 3),
    ];
    if !screen.detail_is_local {
        out.push(chip_span(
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

fn render_detail_footer(screen: &DaemonScreen, frame: &mut Frame, area: Rect) {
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
        );
        return;
    }
    match screen.detail_zone {
        DetailZone::Node => {
            let ready = screen.detail_matches_active() && screen.conn_state.is_ready();
            let primary_verb = if ready {
                "进入工作区"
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
            );
        }
        DetailZone::Bundles => {
            let has_pending = screen
                .filtered_bundles()
                .get(screen.bundle_cursor)
                .is_some_and(|(_, b)| !b.pending.is_empty());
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
                        ("w", "工作区"),
                        ("?", ""),
                    ],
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
                        ("w", "工作区"),
                        ("?", ""),
                    ],
                );
            }
        }
    }
}
