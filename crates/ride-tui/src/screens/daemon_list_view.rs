//! Page 1: Centered borderless floating Daemon Selector card.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_kernel::ConnectionState;
use ride_tui_widgets::text::scroll_top;

use super::daemon::{DaemonProbeStatus, DaemonScreen};
use super::daemon_modals::render_modal;
use super::kit::{
    SurfaceTheme, Tone, append_feedback_line, card_layout, card_top_actions, rail_span,
    render_keybar, render_two_tone_card_frame, row_lr_bg, split_page_areas, status_spans,
    styled_line_bg,
};

const LIST_MAX_WIDTH: u16 = 76;

pub(super) fn render_list_page(
    screen: &DaemonScreen,
    frame: &mut Frame,
    area: Rect,
    theme: &SurfaceTheme,
) {
    let (body_area, foot_area) = split_page_areas(frame, area, theme);

    render_list_body(screen, frame, body_area, theme);
    render_keybar(
        frame,
        foot_area,
        &[
            ("↑↓", "选择"),
            ("↵", "详情"),
            ("a", "添加"),
            ("r", "探测"),
            ("x", "遗忘"),
            ("s", "设置"),
            ("?", ""),
        ],
        theme,
    );

    if let Some(panel) = &screen.panel {
        render_modal(panel, frame, area, theme);
    }
}

fn render_list_body(screen: &DaemonScreen, frame: &mut Frame, area: Rect, theme: &SurfaceTheme) {
    if area.height < 6 || area.width < 18 {
        return;
    }
    let total = screen.saved_daemons.len() + 1;
    let layout = card_layout(area, LIST_MAX_WIDTH);
    let w = layout.inner_w;
    let compact = layout.max_content_h < 14;
    let card_h = if compact { 2 } else { 3 };
    let bottom_h = 2 + usize::from(screen.busy.is_some() || screen.notice.is_some());
    let header_reserve = if area.height >= 12 { 3 } else { 2 };
    let list_budget = layout
        .max_content_h
        .saturating_sub(header_reserve + bottom_h);
    let shown = (list_budget / card_h).max(1).min(total);
    let top = scroll_top(
        screen.list_scroll.get(),
        screen.list_cursor,
        total,
        shown,
        1,
    );
    screen.list_scroll.set(top);

    let mut lines = Vec::new();
    let end = (top + shown).min(total);
    for idx in top..end {
        let focused = !screen.list_add_focused && screen.list_cursor == idx;
        render_daemon_row(screen, idx, focused, w, theme, &mut lines);
        if !compact && idx + 1 < end {
            lines.push(styled_line_bg(Vec::new(), w, theme.card_bg));
        }
    }
    if !compact {
        lines.push(styled_line_bg(Vec::new(), w, theme.card_bg));
    }

    let add_bg = if screen.list_add_focused {
        theme.row_focus_bg
    } else {
        theme.card_bg
    };
    let add_style = if screen.list_add_focused {
        Style::new().fg(theme.accent).bg(add_bg).bold()
    } else {
        Style::new().fg(theme.fg_muted).bg(add_bg)
    };
    let pos_label = format!("{}/{}", screen.list_cursor + 1, total);
    lines.push(row_lr_bg(
        vec![
            rail_span(screen.list_add_focused, add_bg, theme),
            Span::styled("+ 添加守护进程", add_style),
        ],
        vec![Span::styled(
            pos_label,
            Style::new().fg(theme.fg_muted).bg(add_bg),
        )],
        w,
        add_bg,
    ));

    append_feedback_line(
        screen.busy.as_deref(),
        screen.notice.as_ref(),
        w,
        theme.card_bg,
        theme,
        &mut lines,
    );

    let header_left = vec![
        Span::styled(
            "Ride",
            Style::new()
                .fg(theme.accent)
                .bg(theme.card_header_bg)
                .bold(),
        ),
        Span::styled(
            " · 守护进程",
            Style::new().fg(theme.fg_muted).bg(theme.card_header_bg),
        ),
    ];
    let header_right = card_top_actions(theme.card_header_bg, theme);
    render_two_tone_card_frame(
        frame,
        area,
        &layout,
        header_left,
        Some(header_right),
        lines,
        theme.card_bg,
        theme,
    );
}

fn render_daemon_row(
    screen: &DaemonScreen,
    idx: usize,
    focused: bool,
    w: usize,
    theme: &SurfaceTheme,
    lines: &mut Vec<Line<'static>>,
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
                screen.bundles.len(),
                screen.tui_module_count
            )
        } else {
            screen.local_url.clone()
        };
        ("本地守护进程".to_string(), meta, tone, badge)
    } else {
        let saved = &screen.saved_daemons[idx - 1];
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
                screen.bundles.len(),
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
        theme.row_focus_bg
    } else {
        theme.card_bg
    };
    let title_style = if focused {
        Style::new().fg(theme.fg_primary).bg(row_bg).bold()
    } else {
        Style::new().fg(theme.fg_primary).bg(row_bg)
    };
    let meta_fg = if focused {
        theme.fg_secondary
    } else {
        theme.fg_muted
    };
    lines.push(row_lr_bg(
        vec![
            rail_span(focused, row_bg, theme),
            Span::styled(title, title_style),
        ],
        status_spans(tone, &badge, row_bg, theme),
        w,
        row_bg,
    ));
    lines.push(styled_line_bg(
        vec![
            rail_span(focused, row_bg, theme),
            Span::styled(meta, Style::new().fg(meta_fg).bg(row_bg)),
        ],
        w,
        row_bg,
    ));
}

pub(super) fn conn_badge(state: &ConnectionState) -> (Tone, String) {
    match state {
        ConnectionState::Connected { .. } => (Tone::Ok, "已连接".to_string()),
        ConnectionState::Syncing => (Tone::Sync, "同步中".to_string()),
        ConnectionState::Connecting => (Tone::Warn, "连接中".to_string()),
        ConnectionState::Disconnected => (Tone::Muted, "未连接".to_string()),
        ConnectionState::Error { message } => {
            if message.to_lowercase().contains("auth") || message.contains("401") {
                (Tone::Err, "需鉴权".to_string())
            } else {
                (Tone::Err, "异常".to_string())
            }
        }
    }
}

fn probe_badge(status: Option<DaemonProbeStatus>, has_token: bool) -> (Tone, String) {
    match status.unwrap_or(DaemonProbeStatus::Unknown) {
        DaemonProbeStatus::Online => (Tone::Ok, "在线".to_string()),
        DaemonProbeStatus::AuthRequired => (Tone::Warn, "需鉴权".to_string()),
        DaemonProbeStatus::Offline => (Tone::Muted, "离线".to_string()),
        DaemonProbeStatus::Unknown => {
            if has_token {
                (Tone::Muted, "已存凭证".to_string())
            } else {
                (Tone::Muted, "未连接".to_string())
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
