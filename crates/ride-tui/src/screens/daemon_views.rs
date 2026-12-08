//! Centered, sparse rendering for Layer 1 [`super::DaemonScreen`]
//! (Page 1: Daemon Manager List, Page 2: Daemon Detail + Bundles).

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ride_client::{BundleSyncState, ConnectionState};
use ride_tui_widgets::text::truncate_to_display_width;
use ride_tui_widgets::theme::{
    BG, BORDER_FG, CODE_FG, ERROR_FG, MUTED_FG, RIDE_ORANGE, TOOL_WARN_FG,
};
use unicode_width::UnicodeWidthStr;

use super::daemon::{DaemonScreen, DaemonSubView};
use super::daemon_form_render::render_panel;

const LIST_MAX_WIDTH: u16 = 76;
const DETAIL_MAX_WIDTH: u16 = 82;
/// Layer 1 draws on the terminal's native background (`Color::Reset`), so primary
/// text must also use `Color::Reset` rather than hardcoded light RGB (`TEXT_FG`)
/// that washes out on light terminals or looks like a harsh highlight.
const PRIMARY_FG: Color = Color::Reset;

pub(super) fn render_daemon_screen(screen: &DaemonScreen, frame: &mut Frame, area: Rect) {
    frame.render_widget(Clear, area);
    frame.render_widget(Block::default().style(Style::new().bg(BG)), area);

    let footer_h = u16::from(area.height > 1);
    let [body_area, foot_area] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(footer_h)]).areas(area);

    match screen.sub_view {
        DaemonSubView::List => render_list_page(screen, frame, body_area),
        DaemonSubView::Detail => render_detail_page(screen, frame, body_area),
    }

    render_footer(screen, frame, foot_area);
}

fn centered_column(area: Rect, max_w: u16) -> Rect {
    let w = area.width.saturating_sub(4).clamp(1, max_w).min(area.width);
    let x = area.x + area.width.saturating_sub(w) / 2;
    Rect::new(x, area.y, w, area.height)
}

fn render_centered_card(
    frame: &mut Frame,
    area: Rect,
    max_w: u16,
    title: &str,
    lines: Vec<Line<'static>>,
) {
    if area.height < 3 || area.width < 10 {
        return;
    }
    let col = centered_column(area, max_w);
    let desired_h = (lines.len() as u16).saturating_add(2).min(col.height);
    let [_, card_rect, _] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(desired_h),
        Constraint::Fill(2),
    ])
    .areas(col);

    let block = Block::default()
        .title(format!(" {title} "))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(BORDER_FG).bg(BG))
        .style(Style::new().bg(BG).fg(PRIMARY_FG));
    frame.render_widget(Paragraph::new(lines).block(block), card_rect);
}

fn render_list_page(screen: &DaemonScreen, frame: &mut Frame, area: Rect) {
    let inner_w = area
        .width
        .saturating_sub(6)
        .clamp(1, LIST_MAX_WIDTH.saturating_sub(2)) as usize;
    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        truncate_to_display_width(
            " Choose a daemon to inspect bundles and enter your workspace",
            inner_w,
        ),
        Style::new().fg(MUTED_FG).bg(BG),
    )));
    lines.push(Line::from(""));

    let local_selected = screen.list_cursor == 0;
    let (local_badge, local_color) = if screen.active_is_local {
        short_conn_badge(&screen.conn_state)
    } else {
        ("○ Local".to_string(), MUTED_FG)
    };
    lines.push(daemon_row_line(
        local_selected,
        "Local Daemon",
        &screen.local_url,
        &local_badge,
        local_color,
        inner_w,
    ));

    for (idx, saved) in screen.saved_daemons.iter().enumerate() {
        let selected = screen.list_cursor == idx + 1;
        let active_here = !screen.active_is_local && screen.active_url == saved.url;
        let (badge, color) = if active_here {
            short_conn_badge(&screen.conn_state)
        } else if saved.has_token {
            ("○ Saved [token]".to_string(), MUTED_FG)
        } else {
            ("○ Saved".to_string(), MUTED_FG)
        };
        let label = format_endpoint_label(&saved.url);
        lines.push(daemon_row_line(
            selected, &label, &saved.url, &badge, color, inner_w,
        ));
    }

    let add_selected = screen.list_cursor == screen.saved_daemons.len() + 1;
    lines.push(Line::from(""));
    lines.push(action_row(add_selected, "+ Add remote daemon…", inner_w));

    append_feedback_and_panel(screen, &mut lines, inner_w);
    render_centered_card(frame, area, LIST_MAX_WIDTH, "Ride · Daemon Manager", lines);
}

fn render_detail_page(screen: &DaemonScreen, frame: &mut Frame, area: Rect) {
    let inner_w = area
        .width
        .saturating_sub(6)
        .clamp(1, DETAIL_MAX_WIDTH.saturating_sub(2)) as usize;
    let matches_active = screen.detail_matches_active();
    let ready = matches_active && screen.conn_state.is_ready();

    let name = if screen.detail_is_local {
        "Local Daemon".to_string()
    } else {
        format_endpoint_label(&screen.detail_url)
    };

    let mut lines = Vec::new();
    let (badge, badge_color) = if matches_active {
        detailed_conn_badge(
            &screen.conn_state,
            &screen.sync_state,
            screen.tui_module_count,
        )
    } else if screen.busy.is_some() {
        ("◐ CONNECTING…".to_string(), RIDE_ORANGE)
    } else {
        ("○ NOT CONNECTED".to_string(), MUTED_FG)
    };

    lines.push(Line::from(vec![
        Span::styled(
            format!(" {name} "),
            Style::new().fg(RIDE_ORANGE).bg(BG).bold(),
        ),
        Span::styled(
            truncate_to_display_width(
                &format!("│ {}", screen.detail_url),
                inner_w.saturating_sub(name.len() + 4),
            ),
            Style::new().fg(MUTED_FG).bg(BG),
        ),
    ]));
    lines.push(Line::from(Span::styled(
        truncate_to_display_width(&format!(" {badge}"), inner_w),
        Style::new().fg(badge_color).bg(BG),
    )));

    if !ready && screen.busy.is_none() {
        lines.push(Line::from(Span::styled(
            truncate_to_display_width(
                " Press [t] for token/secret · [e] to edit URL · [r] to reconnect",
                inner_w,
            ),
            Style::new().fg(MUTED_FG).bg(BG),
        )));
    }
    lines.push(Line::from(""));

    let cta_selected = screen.detail_cursor == 0;
    let (cta_cursor, cursor_style) = cursor_part(cta_selected);
    if ready {
        let views_label = if screen.tui_module_count == 1 {
            "1 TUI view".to_string()
        } else {
            format!("{} TUI views", screen.tui_module_count)
        };
        let views_suffix = format!("  ({views_label})");
        lines.push(clipped_line(
            &[
                (cta_cursor, cursor_style),
                (
                    "[ Enter / c ] Enter Workspace",
                    Style::new()
                        .fg(if cta_selected { RIDE_ORANGE } else { CODE_FG })
                        .bg(BG)
                        .bold(),
                ),
                (&views_suffix, Style::new().fg(MUTED_FG).bg(BG)),
            ],
            inner_w,
        ));
    } else {
        lines.push(clipped_line(
            &[
                (cta_cursor, cursor_style),
                (
                    "[ r ] Reconnect Daemon  (Enter Workspace once connected)",
                    if cta_selected {
                        Style::new().fg(PRIMARY_FG).bg(BG).bold()
                    } else {
                        Style::new().fg(MUTED_FG).bg(BG)
                    },
                ),
            ],
            inner_w,
        ));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        truncate_to_display_width(
            &format!(" Installed Bundles ({})", screen.bundles.len()),
            inner_w,
        ),
        Style::new().fg(PRIMARY_FG).bg(BG).bold(),
    )));

    if matches_active {
        append_bundle_rows(screen, &mut lines, inner_w);
    } else {
        lines.push(Line::from(Span::styled(
            "   (connect to inspect installed bundles)",
            Style::new().fg(MUTED_FG).bg(BG),
        )));
    }

    append_feedback_and_panel(screen, &mut lines, inner_w);
    let title = format!("← Daemons (Esc) │ {name}");
    render_centered_card(frame, area, DETAIL_MAX_WIDTH, &title, lines);
}

fn append_bundle_rows(screen: &DaemonScreen, lines: &mut Vec<Line<'static>>, w: usize) {
    if screen.bundles.is_empty() {
        lines.push(Line::from(Span::styled(
            "   No bundles installed yet — press [i] to install",
            Style::new().fg(MUTED_FG).bg(BG),
        )));
    }
    for (idx, b) in screen.bundles.iter().enumerate() {
        let selected = screen.detail_cursor == idx + 1;
        let status = if !b.pending.is_empty() {
            ("[PENDING]", TOOL_WARN_FG)
        } else if b.enabled {
            ("[ON]", CODE_FG)
        } else {
            ("[OFF]", MUTED_FG)
        };
        let tui_n = screen
            .tui_counts_by_bundle
            .get(&b.name)
            .copied()
            .unwrap_or(0);
        let tag = if b.essential { " essential" } else { "" };
        let status_col = format!("{:<9} ", status.0);
        let name_col = format!("{:<18} ", b.name);
        let meta_col = format!(
            "v{:<7} {} mods · {} TUI{tag}",
            b.version,
            b.modules.len(),
            tui_n
        );
        lines.push(clipped_line(
            &[
                cursor_part(selected),
                (&status_col, Style::new().fg(status.1).bg(BG)),
                (
                    &name_col,
                    if selected {
                        Style::new().fg(PRIMARY_FG).bg(BG).bold()
                    } else {
                        Style::new().fg(PRIMARY_FG).bg(BG)
                    },
                ),
                (&meta_col, Style::new().fg(MUTED_FG).bg(BG)),
            ],
            w,
        ));
        if let Some(err) = &b.last_error {
            lines.push(Line::from(Span::styled(
                truncate_to_display_width(&format!("     error: {err}"), w),
                Style::new().fg(ERROR_FG).bg(BG),
            )));
        }
    }
    let install_selected = screen.detail_cursor == screen.bundles.len() + 1;
    lines.push(action_row(install_selected, "+ Install new bundle…", w));
}

fn append_feedback_and_panel(screen: &DaemonScreen, lines: &mut Vec<Line<'static>>, w: usize) {
    if let Some(label) = &screen.busy {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            truncate_to_display_width(&format!(" … {label}"), w),
            Style::new().fg(RIDE_ORANGE).bg(BG),
        )));
    } else if let Some((is_err, text)) = &screen.notice {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            truncate_to_display_width(&format!(" {text}"), w),
            Style::new()
                .fg(if *is_err { ERROR_FG } else { CODE_FG })
                .bg(BG),
        )));
    }
    if let Some(panel) = &screen.panel {
        lines.push(Line::from(""));
        lines.extend(render_panel(panel, w));
    }
}

fn daemon_row_line(
    selected: bool,
    label: &str,
    url: &str,
    badge: &str,
    badge_color: Color,
    w: usize,
) -> Line<'static> {
    let label_style = if selected {
        Style::new().fg(PRIMARY_FG).bg(BG).bold()
    } else {
        Style::new().fg(PRIMARY_FG).bg(BG)
    };
    let label_col = format!("{label:<18} ");
    let url_col = format!("{url:<26} ");
    clipped_line(
        &[
            cursor_part(selected),
            (&label_col, label_style),
            (&url_col, Style::new().fg(MUTED_FG).bg(BG)),
            (badge, Style::new().fg(badge_color).bg(BG)),
        ],
        w,
    )
}

fn cursor_part(selected: bool) -> (&'static str, Style) {
    if selected {
        (" ▸ ", Style::new().fg(RIDE_ORANGE).bg(BG).bold())
    } else {
        ("   ", Style::new().fg(MUTED_FG).bg(BG))
    }
}

fn action_row(selected: bool, text: &str, w: usize) -> Line<'static> {
    let label_style = if selected {
        Style::new().fg(PRIMARY_FG).bg(BG).bold()
    } else {
        Style::new().fg(MUTED_FG).bg(BG)
    };
    clipped_line(&[cursor_part(selected), (text, label_style)], w)
}

fn clipped_line(parts: &[(&str, Style)], max_w: usize) -> Line<'static> {
    let mut spans = Vec::with_capacity(parts.len() + 1);
    let mut rem = max_w;
    for &(text, style) in parts {
        if rem == 0 {
            break;
        }
        let w = text.width();
        let piece = if w <= rem {
            text.to_string()
        } else {
            truncate_to_display_width(text, rem)
        };
        if piece.is_empty() {
            continue;
        }
        rem = rem.saturating_sub(piece.width());
        spans.push(Span::styled(piece, style));
    }
    if rem > 0 {
        spans.push(Span::styled(" ".repeat(rem), Style::new().bg(BG)));
    }
    Line::from(spans)
}

fn short_conn_badge(state: &ConnectionState) -> (String, ratatui::style::Color) {
    match state {
        ConnectionState::Connected { .. } => ("● Ready".to_string(), CODE_FG),
        ConnectionState::Syncing => ("◐ Syncing".to_string(), RIDE_ORANGE),
        ConnectionState::Connecting => ("○ Connecting".to_string(), TOOL_WARN_FG),
        ConnectionState::Disconnected => ("○ Disconnected".to_string(), MUTED_FG),
        ConnectionState::Error { message } => {
            if message.to_lowercase().contains("auth") || message.contains("401") {
                ("! Auth required".to_string(), ERROR_FG)
            } else {
                ("! Error".to_string(), ERROR_FG)
            }
        }
    }
}

fn detailed_conn_badge(
    conn: &ConnectionState,
    sync: &BundleSyncState,
    tui_count: usize,
) -> (String, ratatui::style::Color) {
    let (base, color) = match conn {
        ConnectionState::Connected { module_count, .. } => (
            format!("● CONNECTED ({module_count} mods, {tui_count} TUI)"),
            CODE_FG,
        ),
        ConnectionState::Syncing => ("◐ SYNCING".to_string(), RIDE_ORANGE),
        ConnectionState::Connecting => ("○ CONNECTING".to_string(), TOOL_WARN_FG),
        ConnectionState::Disconnected => ("○ DISCONNECTED".to_string(), MUTED_FG),
        ConnectionState::Error { message } => (format!("! ERROR: {message}"), ERROR_FG),
    };
    let sync_note = match sync {
        BundleSyncState::Downloading {
            completed,
            total,
            current,
            ..
        } => format!("downloading {completed}/{total}: {current}"),
        BundleSyncState::Mounting {
            completed,
            total,
            current,
        } => format!("mounting {completed}/{total}: {current}"),
        BundleSyncState::FetchingManifest => "fetching bundle manifest…".to_string(),
        BundleSyncState::Error { message } => message.clone(),
        _ => String::new(),
    };
    if sync_note.is_empty() {
        (base, color)
    } else {
        (format!("{base}  {sync_note}"), color)
    }
}

pub(super) fn format_endpoint_label(url: &str) -> String {
    url.trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string()
}

fn render_footer(screen: &DaemonScreen, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let w = area.width.max(1) as usize;
    let hint = match screen.sub_view {
        DaemonSubView::List => {
            " ↑/↓ select · Enter open detail · a add · d remove · s settings · q quit"
        }
        DaemonSubView::Detail => {
            " Esc list · c/Enter workspace · Space toggle · i/a/u/d bundles · t auth · e url · r refresh · q quit"
        }
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_to_display_width(hint, w),
            Style::new().fg(MUTED_FG).bg(BG),
        )))
        .style(Style::new().bg(BG)),
        area,
    );
}
