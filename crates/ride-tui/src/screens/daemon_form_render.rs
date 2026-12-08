//! Rendering helpers for Layer 1 inline sub-panels ([`super::daemon_forms::Panel`]).

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ride_kernel::DangerousPermission;
use ride_kernel::bundle::{describe_permission, permission_name};
use ride_tui_widgets::editor::Editor;
use ride_tui_widgets::text::truncate_to_display_width;
use ride_tui_widgets::theme::{BG, ERROR_FG, MUTED_FG, RIDE_ORANGE, TOOL_WARN_FG};
use unicode_width::UnicodeWidthStr;

use super::daemon_forms::Panel;

const PRIMARY_FG: Color = Color::Reset;

pub fn render_panel(panel: &Panel, width: usize) -> Vec<Line<'static>> {
    let w = width.max(1);
    let accent = Style::new().fg(RIDE_ORANGE).bg(BG).bold();
    let warn = Style::new().fg(TOOL_WARN_FG).bg(BG);
    let err_style = Style::new().fg(ERROR_FG).bg(BG);
    let text = Style::new().fg(PRIMARY_FG).bg(BG);
    let muted = Style::new().fg(MUTED_FG).bg(BG);

    let rule = |title: &str| {
        let head = format!("─ {title} ");
        let fill = "─".repeat(w.saturating_sub(head.width()));
        Line::from(Span::styled(format!("{head}{fill}"), accent))
    };

    match panel {
        Panel::AddDaemon {
            url_editor,
            secret,
            focus_secret,
            error,
        } => render_add_daemon_panel(
            &rule("Add Remote Daemon"),
            url_editor,
            secret,
            *focus_secret,
            error.as_deref(),
            w,
        ),
        Panel::ConnectUrl { editor, error } => {
            let mut val = editor.input.clone();
            val.insert(editor.cursor_byte(), '▏');
            render_text_panel(
                &rule("Daemon Endpoint URL"),
                error.as_deref(),
                &format!(" URL: {val}"),
                " Enter connect · Ctrl+U clear · Esc cancel",
                w,
            )
        }
        Panel::AuthSecret { url, secret, error } => {
            let masked = "•".repeat(secret.chars().count());
            render_text_panel(
                &rule(&format!("Auth for {url}")),
                error.as_deref(),
                &format!(" Secret/Token: {masked}▏"),
                " Enter authenticate · Ctrl+U clear · Esc cancel",
                w,
            )
        }
        Panel::Settings {
            home,
            log_path,
            default_port,
        } => vec![
            rule("Settings"),
            Line::from(Span::styled(
                truncate_to_display_width(&format!(" Ride Home:   {home}"), w),
                text,
            )),
            Line::from(Span::styled(
                truncate_to_display_width(&format!(" TUI Log:     {log_path}"), w),
                text,
            )),
            Line::from(Span::styled(
                truncate_to_display_width(
                    &format!(" Local Port:  {default_port} (gui-daemons shared with GUI)"),
                    w,
                ),
                muted,
            )),
            Line::from(Span::styled(
                truncate_to_display_width(" Esc / Enter close", w),
                muted,
            )),
        ],
        Panel::Install { editor, error } => {
            let mut val = editor.input.clone();
            val.insert(editor.cursor_byte(), '▏');
            render_text_panel(
                &rule("Install Bundle"),
                error.as_deref(),
                &format!(" Source: {val}"),
                " Enter install (.zip path, owner/repo, or URL) · Esc cancel",
                w,
            )
        }
        Panel::Approve {
            bundle,
            version,
            pending,
            checked,
            cursor,
            error,
        } => render_approve_panel(
            &rule(&format!("Approve {bundle} v{version}")),
            pending,
            checked,
            *cursor,
            error.as_deref(),
            w,
        ),
        Panel::ConfirmDisable { bundle, confirm } => {
            let mut out = vec![rule(&format!("Disable {bundle}?"))];
            out.push(Line::from(Span::styled(
                truncate_to_display_width(
                    " Essential platform bundle; disabling stops its services.",
                    w,
                ),
                warn,
            )));
            let label = if *confirm {
                " [Cancel]  > Disable <"
            } else {
                " > Cancel <  [Disable]"
            };
            out.push(Line::from(Span::styled(label, text)));
            out
        }
        Panel::ConfirmRemove {
            bundle,
            essential,
            choice,
        } => {
            let mut out = vec![rule(&format!("Uninstall {bundle}"))];
            if *essential {
                out.push(Line::from(Span::styled(
                    truncate_to_display_width(
                        " Essential bundle: removing it stops core capabilities.",
                        w,
                    ),
                    err_style,
                )));
            }
            for (idx, label) in ["Cancel", "Uninstall (keep data)", "Uninstall & purge data"]
                .iter()
                .enumerate()
            {
                let prefix = if idx == *choice { "› " } else { "  " };
                let style = if idx == *choice { accent } else { muted };
                out.push(Line::from(Span::styled(format!("{prefix}{label}"), style)));
            }
            out
        }
    }
}

fn render_add_daemon_panel(
    header: &Line<'static>,
    url_editor: &Editor,
    secret: &str,
    focus_secret: bool,
    error: Option<&str>,
    w: usize,
) -> Vec<Line<'static>> {
    let mut url_val = url_editor.input.clone();
    if !focus_secret {
        url_val.insert(url_editor.cursor_byte(), '▏');
    }
    let masked = "•".repeat(secret.chars().count());
    let sec_val = if focus_secret {
        format!("{masked}▏")
    } else {
        masked
    };
    let active = Style::new().fg(PRIMARY_FG).bg(BG);
    let muted = Style::new().fg(MUTED_FG).bg(BG);
    let mut out = vec![header.clone()];
    if let Some(msg) = error {
        out.push(Line::from(Span::styled(
            truncate_to_display_width(&format!(" {msg}"), w),
            Style::new().fg(ERROR_FG).bg(BG),
        )));
    }
    out.push(Line::from(Span::styled(
        truncate_to_display_width(
            &format!(
                "{}URL:    {url_val}",
                if !focus_secret { "› " } else { "  " }
            ),
            w,
        ),
        if !focus_secret { active } else { muted },
    )));
    out.push(Line::from(Span::styled(
        truncate_to_display_width(
            &format!(
                "{}Secret: {sec_val} (optional)",
                if focus_secret { "› " } else { "  " }
            ),
            w,
        ),
        if focus_secret { active } else { muted },
    )));
    out.push(Line::from(Span::styled(
        truncate_to_display_width(" Tab switch field · Enter add & inspect · Esc cancel", w),
        muted,
    )));
    out
}

fn render_text_panel(
    header: &Line<'static>,
    error: Option<&str>,
    field: &str,
    hint: &str,
    w: usize,
) -> Vec<Line<'static>> {
    let mut out = vec![header.clone()];
    if let Some(msg) = error {
        out.push(Line::from(Span::styled(
            truncate_to_display_width(&format!(" {msg}"), w),
            Style::new().fg(ERROR_FG).bg(BG),
        )));
    }
    out.push(Line::from(Span::styled(
        truncate_to_display_width(field, w),
        Style::new().fg(PRIMARY_FG).bg(BG),
    )));
    out.push(Line::from(Span::styled(
        truncate_to_display_width(hint, w),
        Style::new().fg(MUTED_FG).bg(BG),
    )));
    out
}

fn render_approve_panel(
    header: &Line<'static>,
    pending: &[DangerousPermission],
    checked: &[bool],
    cursor: usize,
    error: Option<&str>,
    w: usize,
) -> Vec<Line<'static>> {
    let accent = Style::new().fg(RIDE_ORANGE).bg(BG).bold();
    let warn = Style::new().fg(TOOL_WARN_FG).bg(BG);
    let text = Style::new().fg(PRIMARY_FG).bg(BG);
    let muted = Style::new().fg(MUTED_FG).bg(BG);
    let mut out = vec![header.clone()];
    for (i, perm) in pending.iter().enumerate() {
        let mark = if i == cursor { "› " } else { "  " };
        let box_str = if checked[i] { "[x]" } else { "[ ]" };
        out.push(Line::from(vec![
            Span::styled(mark, accent),
            Span::styled(
                format!("{box_str} {} ", permission_name(*perm)),
                if i == cursor { text } else { warn },
            ),
            Span::styled(describe_permission(*perm), muted),
        ]));
    }
    if let Some(msg) = error {
        out.push(Line::from(Span::styled(
            truncate_to_display_width(&format!(" {msg}"), w),
            Style::new().fg(ERROR_FG).bg(BG),
        )));
    }
    out.push(Line::from(Span::styled(
        truncate_to_display_width(" Space toggle · Enter approve & enable · Esc cancel", w),
        muted,
    )));
    out
}
