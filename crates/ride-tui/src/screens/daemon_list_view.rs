//! Page 1: Centered sparse Daemon Manager list view.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ride_client::ConnectionState;
use ride_tui_widgets::text::scroll_top;
use ride_tui_widgets::theme::{BG, MUTED_FG, RIDE_ORANGE};

use super::daemon::{DaemonProbeStatus, DaemonScreen};
use super::daemon_modals::render_modal;
use super::kit::{
    PRIMARY_FG, Tone, append_feedback_line, centered_stage, divider_line, rail_span, render_keybar,
    row_lr, split_page_areas, status_spans, styled_line,
};

const LIST_MAX_WIDTH: u16 = 84;

pub(super) fn render_list_page(screen: &DaemonScreen, frame: &mut Frame, area: Rect) {
    let (body_area, foot_area) = split_page_areas(frame, area);

    render_list_body(screen, frame, body_area);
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
    );

    if let Some(panel) = &screen.panel {
        render_modal(panel, frame, area);
    }
}

fn render_list_body(screen: &DaemonScreen, frame: &mut Frame, area: Rect) {
    if area.height < 5 || area.width < 16 {
        return;
    }
    let total = screen.saved_daemons.len() + 1;
    let compact = area.height < 16;
    let card_h = if compact { 2 } else { 3 };
    let header_h = 2u16; // title + divider
    let bottom_h = 2u16 + u16::from(screen.busy.is_some() || screen.notice.is_some());
    let desired_h = header_h + (total as u16) * card_h + bottom_h + 1;
    let stage = centered_stage(area, LIST_MAX_WIDTH, desired_h);
    let w = stage.width as usize;

    let mut lines = Vec::new();
    lines.push(row_lr(
        vec![Span::styled(
            "Ride",
            Style::new().fg(RIDE_ORANGE).bg(BG).bold(),
        )],
        vec![
            Span::styled("[s] ", Style::new().fg(RIDE_ORANGE).bg(BG).bold()),
            Span::styled("设置  ", Style::new().fg(MUTED_FG).bg(BG)),
            Span::styled("[?]", Style::new().fg(RIDE_ORANGE).bg(BG).bold()),
        ],
        w,
    ));
    lines.push(divider_line(w));
    if !compact {
        lines.push(styled_line(Vec::new(), w));
    }

    let list_budget = stage.height.saturating_sub(header_h + bottom_h + 1) as usize;
    let shown = (list_budget / (card_h as usize)).max(1).min(total);
    let top = scroll_top(
        screen.list_scroll.get(),
        screen.list_cursor,
        total,
        shown,
        1,
    );
    screen.list_scroll.set(top);

    for idx in top..(top + shown).min(total) {
        let focused = !screen.list_add_focused && screen.list_cursor == idx;
        render_daemon_card(screen, idx, focused, w, &mut lines);
        if !compact {
            lines.push(styled_line(Vec::new(), w));
        }
    }

    lines.push(divider_line(w));
    let pos_label = format!("{}/{}", screen.list_cursor + 1, total);
    let add_style = if screen.list_add_focused {
        Style::new().fg(RIDE_ORANGE).bg(BG).bold()
    } else {
        Style::new().fg(MUTED_FG).bg(BG)
    };
    lines.push(row_lr(
        vec![
            rail_span(screen.list_add_focused),
            Span::styled("+ 添加守护进程", add_style),
        ],
        vec![Span::styled(pos_label, Style::new().fg(MUTED_FG).bg(BG))],
        w,
    ));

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

fn render_daemon_card(
    screen: &DaemonScreen,
    idx: usize,
    focused: bool,
    w: usize,
    lines: &mut Vec<Line<'static>>,
) {
    let (title, url, meta, tone, badge) = if idx == 0 {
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
        (
            "本地守护进程".to_string(),
            screen.local_url.clone(),
            meta,
            tone,
            badge,
        )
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
        (label, saved.url.clone(), meta, tone, badge)
    };
    let _ = url;

    let title_style = if focused {
        Style::new().fg(PRIMARY_FG).bg(BG).bold()
    } else {
        Style::new().fg(PRIMARY_FG).bg(BG)
    };
    lines.push(row_lr(
        vec![rail_span(focused), Span::styled(title, title_style)],
        status_spans(tone, &badge),
        w,
    ));
    lines.push(styled_line(
        vec![
            rail_span(focused),
            Span::styled(meta, Style::new().fg(MUTED_FG).bg(BG)),
        ],
        w,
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
