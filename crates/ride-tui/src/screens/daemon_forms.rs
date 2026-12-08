//! Inline sub-panels for Layer 1 [`super::DaemonScreen`] (URL connect,
//! token/`RIDE_SECRET` auth, bundle install, permission approval, disable/remove).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ride_kernel::DangerousPermission;
use ride_kernel::bundle::{BundleView, describe_permission, permission_name};
use ride_tui_widgets::editor::Editor;
use ride_tui_widgets::text::truncate_to_display_width;
use ride_tui_widgets::theme::{
    BG, CODE_FG, ERROR_FG, MUTED_FG, RIDE_ORANGE, TEXT_FG, TOOL_WARN_FG,
};
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone)]
pub enum Panel {
    ConnectUrl {
        editor: Editor,
        error: Option<String>,
    },
    AuthSecret {
        url: String,
        secret: String,
        error: Option<String>,
    },
    Install {
        editor: Editor,
        error: Option<String>,
    },
    Approve {
        bundle: String,
        version: String,
        pending: Vec<DangerousPermission>,
        checked: Vec<bool>,
        cursor: usize,
        error: Option<String>,
    },
    ConfirmDisable {
        bundle: String,
        confirm: bool,
    },
    ConfirmRemove {
        bundle: String,
        essential: bool,
        choice: usize, // 0=cancel, 1=keep data, 2=purge data
    },
}

pub enum PanelOutcome {
    Stay,
    Close,
    Connect { url: String, secret: Option<String> },
    Install(String),
    Approve { bundle: String, perms: Vec<String> },
    Disable(String),
    Remove { bundle: String, purge: bool },
}

pub fn handle_panel_key(panel: &mut Panel, key: KeyEvent) -> PanelOutcome {
    match panel {
        Panel::ConnectUrl { editor, error } => {
            *error = None;
            if key.code == KeyCode::Esc {
                return PanelOutcome::Close;
            }
            if key.code == KeyCode::Enter {
                return match ride_kernel::daemon_url(&editor.input) {
                    Ok(url) => PanelOutcome::Connect { url, secret: None },
                    Err(msg) => {
                        *error = Some(msg);
                        PanelOutcome::Stay
                    }
                };
            }
            edit_line(editor, key);
            PanelOutcome::Stay
        }
        Panel::AuthSecret { url, secret, error } => {
            *error = None;
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            match key.code {
                KeyCode::Esc => PanelOutcome::Close,
                KeyCode::Enter if !secret.is_empty() => PanelOutcome::Connect {
                    url: url.clone(),
                    secret: Some(secret.clone()),
                },
                KeyCode::Enter => {
                    *error = Some("enter a token or RIDE_SECRET".to_string());
                    PanelOutcome::Stay
                }
                KeyCode::Backspace => {
                    secret.pop();
                    PanelOutcome::Stay
                }
                KeyCode::Char('u' | 'w') if ctrl => {
                    secret.clear();
                    PanelOutcome::Stay
                }
                KeyCode::Char(c) if !ctrl => {
                    secret.push(c);
                    PanelOutcome::Stay
                }
                _ => PanelOutcome::Stay,
            }
        }
        Panel::Install { editor, error } => {
            *error = None;
            if key.code == KeyCode::Esc {
                return PanelOutcome::Close;
            }
            if key.code == KeyCode::Enter {
                let spec = editor.input.trim().to_string();
                if spec.is_empty() {
                    *error = Some("enter a .zip path, owner/repo, or https:// URL".to_string());
                    return PanelOutcome::Stay;
                }
                return PanelOutcome::Install(spec);
            }
            edit_line(editor, key);
            PanelOutcome::Stay
        }
        Panel::Approve {
            bundle,
            pending,
            checked,
            cursor,
            error,
            ..
        } => handle_approve_key(bundle, pending, checked, cursor, error, key),
        Panel::ConfirmDisable { bundle, confirm } => match key.code {
            KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right => {
                *confirm = !*confirm;
                PanelOutcome::Stay
            }
            KeyCode::Enter if *confirm => PanelOutcome::Disable(bundle.clone()),
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char('n' | 'N') => PanelOutcome::Close,
            KeyCode::Char('y' | 'Y') => PanelOutcome::Disable(bundle.clone()),
            _ => PanelOutcome::Stay,
        },
        Panel::ConfirmRemove { bundle, choice, .. } => match key.code {
            KeyCode::Up => {
                *choice = choice.saturating_sub(1);
                PanelOutcome::Stay
            }
            KeyCode::Down => {
                *choice = (*choice + 1).min(2);
                PanelOutcome::Stay
            }
            KeyCode::Enter => match *choice {
                1 => PanelOutcome::Remove {
                    bundle: bundle.clone(),
                    purge: false,
                },
                2 => PanelOutcome::Remove {
                    bundle: bundle.clone(),
                    purge: true,
                },
                _ => PanelOutcome::Close,
            },
            KeyCode::Esc | KeyCode::Char('n' | 'N') => PanelOutcome::Close,
            _ => PanelOutcome::Stay,
        },
    }
}

fn handle_approve_key(
    bundle: &str,
    pending: &[DangerousPermission],
    checked: &mut [bool],
    cursor: &mut usize,
    error: &mut Option<String>,
    key: KeyEvent,
) -> PanelOutcome {
    *error = None;
    match key.code {
        KeyCode::Esc | KeyCode::Char('n' | 'N') => PanelOutcome::Close,
        KeyCode::Up => {
            *cursor = cursor.saturating_sub(1);
            PanelOutcome::Stay
        }
        KeyCode::Down => {
            *cursor = (*cursor + 1).min(pending.len().saturating_sub(1));
            PanelOutcome::Stay
        }
        KeyCode::Char(' ') => {
            if let Some(flag) = checked.get_mut(*cursor) {
                *flag = !*flag;
            }
            PanelOutcome::Stay
        }
        KeyCode::Enter | KeyCode::Char('y' | 'Y') => {
            if checked.iter().all(|v| *v) {
                let perms = pending
                    .iter()
                    .map(|p| permission_name(*p).to_string())
                    .collect();
                PanelOutcome::Approve {
                    bundle: bundle.to_string(),
                    perms,
                }
            } else {
                *error = Some("all declared permissions must be checked to enable".to_string());
                PanelOutcome::Stay
            }
        }
        _ => PanelOutcome::Stay,
    }
}

pub fn paste_into_panel(panel: &mut Panel, text: &str) {
    let single_line: String = text
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .chars()
        .filter(|c| !matches!(c, '\n' | '\r'))
        .collect();
    match panel {
        Panel::ConnectUrl { editor, error } | Panel::Install { editor, error } => {
            editor.insert(&single_line);
            *error = None;
        }
        Panel::AuthSecret { secret, error, .. } => {
            secret.push_str(&single_line);
            *error = None;
        }
        _ => {}
    }
}

fn edit_line(editor: &mut Editor, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Backspace => editor.backspace(),
        KeyCode::Left => editor.move_left(),
        KeyCode::Right => editor.move_right(),
        KeyCode::Home => editor.move_line_start(),
        KeyCode::End => editor.move_line_end(),
        KeyCode::Char('a') if ctrl => editor.move_line_start(),
        KeyCode::Char('e') if ctrl => editor.move_line_end(),
        KeyCode::Char('u') if ctrl => editor.clear(),
        KeyCode::Char('w') if ctrl => editor.delete_word_left(),
        KeyCode::Char(c) if !ctrl => editor.insert(&c.to_string()),
        _ => {}
    }
}

pub fn render_panel(panel: &Panel, width: usize) -> Vec<Line<'static>> {
    let w = width.max(1);
    let accent = Style::new().fg(RIDE_ORANGE).bg(BG).bold();
    let warn = Style::new().fg(TOOL_WARN_FG).bg(BG);
    let err_style = Style::new().fg(ERROR_FG).bg(BG);
    let text = Style::new().fg(TEXT_FG).bg(BG);
    let muted = Style::new().fg(MUTED_FG).bg(BG);

    let rule = |title: &str| {
        let head = format!("─ {title} ");
        let fill = "─".repeat(w.saturating_sub(head.width()));
        Line::from(Span::styled(format!("{head}{fill}"), accent))
    };

    match panel {
        Panel::ConnectUrl { editor, error } => {
            let mut val = editor.input.clone();
            val.insert(editor.cursor_byte(), '▏');
            render_text_panel(
                &rule("Connect Daemon URL"),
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
                    " This is an essential platform bundle; disabling stops its services.",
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
        Style::new().fg(TEXT_FG).bg(BG),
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
    let text = Style::new().fg(TEXT_FG).bg(BG);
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

pub(super) fn render_bundle_list(
    bundles: &[BundleView],
    selected_idx: usize,
    frame: &mut Frame,
    area: Rect,
) {
    let w = area.width.max(1) as usize;
    let mut lines = Vec::new();
    for (idx, b) in bundles.iter().enumerate() {
        let selected = idx == selected_idx;
        let cursor = if selected { "› " } else { "  " };
        let status = if !b.pending.is_empty() {
            ("[PENDING]", TOOL_WARN_FG)
        } else if b.enabled {
            ("[ON]", CODE_FG)
        } else {
            ("[OFF]", MUTED_FG)
        };
        let tag = if b.essential { " essential" } else { "" };
        let row_text = format!(
            "{cursor}{} {:<22} v{:<8}{} ({} mods)",
            status.0,
            b.name,
            b.version,
            tag,
            b.modules.len()
        );
        lines.push(Line::from(Span::styled(
            truncate_to_display_width(&row_text, w),
            Style::new()
                .fg(if selected { TEXT_FG } else { status.1 })
                .bg(BG),
        )));
        if let Some(err) = &b.last_error {
            lines.push(Line::from(Span::styled(
                truncate_to_display_width(&format!("    error: {err}"), w),
                Style::new().fg(ERROR_FG).bg(BG),
            )));
        }
    }
    let install_selected = selected_idx == bundles.len();
    lines.push(Line::from(Span::styled(
        format!(
            "{}+ Install new bundle…",
            if install_selected { "› " } else { "  " }
        ),
        Style::new()
            .fg(if install_selected {
                RIDE_ORANGE
            } else {
                MUTED_FG
            })
            .bg(BG),
    )));
    frame.render_widget(Paragraph::new(lines).style(Style::new().bg(BG)), area);
}
