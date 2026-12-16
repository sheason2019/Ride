//! Modal dialog states & key handling for Layer 1 [`super::DaemonScreen`].

use std::collections::BTreeMap;

use crate::engine::widgets::editor::Editor;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ride_kernel::DangerousPermission;
use ride_kernel::bundle::{BundleView, ModuleApprovalMap, permission_name};

#[derive(Debug, Clone)]
pub enum Panel {
    AddDaemon {
        url_editor: Editor,
        secret: String,
        focus_secret: bool,
        error: Option<String>,
    },
    ConnectUrl {
        editor: Editor,
        error: Option<String>,
    },
    AuthSecret {
        url: String,
        secret: String,
        error: Option<String>,
    },
    Settings {
        home: String,
        log_path: String,
        default_port: u16,
    },
    Install {
        editor: Editor,
        error: Option<String>,
    },
    Approve {
        bundle: String,
        version: String,
        pending: Vec<(String, DangerousPermission)>,
        checked: Vec<bool>,
        cursor: usize,
        remote_spec: Option<String>,
        download_info: Option<(u64, u64)>,
        single_module: Option<String>,
        error: Option<String>,
    },
    ConfirmDisable {
        bundle: String,
        confirm: bool,
    },
    ConfirmRemove {
        bundle: String,
        essential: bool,
        choice: usize,
    },
    BundleInspect {
        view: BundleView,
        tui_count: usize,
        cursor: usize,
    },
    Help,
}

pub enum PanelOutcome {
    Stay,
    Close,
    AddDaemon {
        url: String,
        secret: Option<String>,
    },
    Connect {
        url: String,
        secret: Option<String>,
    },
    Install(String),
    Approve {
        bundle: String,
        approve: BTreeMap<String, Vec<String>>,
        remote_spec: Option<String>,
        single_module: Option<String>,
    },
    ToggleModule {
        bundle: String,
        module: String,
        enabled: bool,
    },
    OpenModuleApprove {
        bundle: String,
        version: String,
        module: String,
        pending: Vec<DangerousPermission>,
    },
    Disable(String),
    Remove {
        bundle: String,
        purge: bool,
    },
}

pub(super) fn flatten_pending(map: &ModuleApprovalMap) -> Vec<(String, DangerousPermission)> {
    map.iter()
        .flat_map(|(module, perms)| perms.iter().map(move |perm| (module.clone(), *perm)))
        .collect()
}

pub fn handle_panel_key(panel: &mut Panel, key: KeyEvent) -> PanelOutcome {
    match panel {
        Panel::AddDaemon {
            url_editor,
            secret,
            focus_secret,
            error,
        } => handle_add_daemon_key(url_editor, secret, focus_secret, error, key),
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
            match key.code {
                KeyCode::Esc => PanelOutcome::Close,
                KeyCode::Enter if !secret.is_empty() => PanelOutcome::Connect {
                    url: url.clone(),
                    secret: Some(secret.clone()),
                },
                KeyCode::Enter => {
                    *error = Some("请输入密钥或 Token".to_string());
                    PanelOutcome::Stay
                }
                _ => {
                    edit_secret(secret, key);
                    PanelOutcome::Stay
                }
            }
        }
        Panel::Settings { .. } => match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('s' | 'S' | 'q' | 'Q') => {
                PanelOutcome::Close
            }
            _ => PanelOutcome::Stay,
        },
        Panel::Help => match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('?' | 'q' | 'Q') => PanelOutcome::Close,
            _ => PanelOutcome::Stay,
        },
        Panel::BundleInspect { view, cursor, .. } => handle_inspect_key(view, cursor, key),
        Panel::Install { editor, error } => {
            *error = None;
            if key.code == KeyCode::Esc {
                return PanelOutcome::Close;
            }
            if key.code == KeyCode::Enter {
                let spec = editor.input.trim().to_string();
                if spec.is_empty() {
                    *error = Some(
                        "请输入 OCI 引用、OCI layout 目录或 .oci.tar/.oci.tar.gz 路径".to_string(),
                    );
                    return PanelOutcome::Stay;
                }
                return PanelOutcome::Install(spec);
            }
            edit_line(editor, key);
            PanelOutcome::Stay
        }
        Panel::Approve { .. } => handle_approve_key(panel, key),
        Panel::ConfirmDisable { bundle, confirm } => match key.code {
            KeyCode::Up
            | KeyCode::Down
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Tab
            | KeyCode::BackTab
            | KeyCode::Char('h' | 'j' | 'k' | 'l') => {
                *confirm = !*confirm;
                PanelOutcome::Stay
            }
            KeyCode::Enter if *confirm => PanelOutcome::Disable(bundle.clone()),
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char('n' | 'N') => PanelOutcome::Close,
            KeyCode::Char('y' | 'Y') => PanelOutcome::Disable(bundle.clone()),
            _ => PanelOutcome::Stay,
        },
        Panel::ConfirmRemove { bundle, choice, .. } => match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                *choice = choice.saturating_sub(1);
                PanelOutcome::Stay
            }
            KeyCode::Down | KeyCode::Char('j') => {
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

fn handle_add_daemon_key(
    url_editor: &mut Editor,
    secret: &mut String,
    focus_secret: &mut bool,
    error: &mut Option<String>,
    key: KeyEvent,
) -> PanelOutcome {
    *error = None;
    match key.code {
        KeyCode::Esc => PanelOutcome::Close,
        KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
            *focus_secret = !*focus_secret;
            PanelOutcome::Stay
        }
        KeyCode::Enter => match ride_kernel::daemon_url(&url_editor.input) {
            Ok(url) => {
                let tok = secret.trim().to_string();
                PanelOutcome::AddDaemon {
                    url,
                    secret: (!tok.is_empty()).then_some(tok),
                }
            }
            Err(msg) => {
                *error = Some(msg);
                PanelOutcome::Stay
            }
        },
        _ => {
            if *focus_secret {
                edit_secret(secret, key);
            } else {
                edit_line(url_editor, key);
            }
            PanelOutcome::Stay
        }
    }
}

fn handle_inspect_key(
    view: &ride_kernel::bundle::BundleView,
    cursor: &mut usize,
    key: KeyEvent,
) -> PanelOutcome {
    match key.code {
        KeyCode::Esc | KeyCode::Char('v' | 'V' | 'q' | 'Q') => PanelOutcome::Close,
        KeyCode::Up | KeyCode::Char('k') => {
            *cursor = cursor.saturating_sub(1);
            PanelOutcome::Stay
        }
        KeyCode::Down | KeyCode::Char('j') => {
            *cursor = (*cursor + 1).min(view.module_views.len().saturating_sub(1));
            PanelOutcome::Stay
        }
        KeyCode::Enter | KeyCode::Char(' ' | 'p' | 'P') => {
            let Some(mod_view) = view.module_views.get(*cursor) else {
                return PanelOutcome::Close;
            };
            if !mod_view.pending.is_empty() {
                PanelOutcome::OpenModuleApprove {
                    bundle: view.name.clone(),
                    version: view.version.clone(),
                    module: mod_view.name.clone(),
                    pending: mod_view.pending.clone(),
                }
            } else if !matches!(key.code, KeyCode::Char('p' | 'P')) {
                PanelOutcome::ToggleModule {
                    bundle: view.name.clone(),
                    module: mod_view.name.clone(),
                    enabled: !mod_view.enabled,
                }
            } else {
                PanelOutcome::Stay
            }
        }
        _ => PanelOutcome::Stay,
    }
}

fn handle_approve_key(panel: &mut Panel, key: KeyEvent) -> PanelOutcome {
    let Panel::Approve {
        bundle,
        pending,
        checked,
        cursor,
        remote_spec,
        single_module,
        error,
        ..
    } = panel
    else {
        return PanelOutcome::Stay;
    };
    *error = None;
    match key.code {
        KeyCode::Esc | KeyCode::Char('n' | 'N') => PanelOutcome::Close,
        KeyCode::Up | KeyCode::Char('k') => {
            *cursor = cursor.saturating_sub(1);
            PanelOutcome::Stay
        }
        KeyCode::Down | KeyCode::Char('j') => {
            *cursor = (*cursor + 1).min(pending.len().saturating_sub(1));
            PanelOutcome::Stay
        }
        KeyCode::Char(' ') => {
            if let Some(flag) = checked.get_mut(*cursor) {
                *flag = !*flag;
            }
            PanelOutcome::Stay
        }
        KeyCode::Char('a' | 'A') => {
            let all_checked = checked.iter().all(|v| *v);
            checked.fill(!all_checked);
            PanelOutcome::Stay
        }
        KeyCode::Enter | KeyCode::Char('y' | 'Y') => {
            let mut approve: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for ((module, perm), &is_checked) in pending.iter().zip(checked.iter()) {
                if is_checked {
                    let name = permission_name(*perm).to_string();
                    let list = approve.entry(module.clone()).or_default();
                    if !list.contains(&name) {
                        list.push(name);
                    }
                }
            }
            if approve.is_empty() {
                *error = Some("请至少勾选一项权限".to_string());
                PanelOutcome::Stay
            } else {
                PanelOutcome::Approve {
                    bundle: bundle.clone(),
                    approve,
                    remote_spec: remote_spec.clone(),
                    single_module: single_module.clone(),
                }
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
        Panel::AddDaemon {
            url_editor,
            secret,
            focus_secret,
            error,
        } => {
            if *focus_secret {
                secret.push_str(&single_line);
            } else {
                url_editor.insert(&single_line);
            }
            *error = None;
        }
        Panel::ConnectUrl { editor, error } | Panel::Install { editor, error } => {
            editor.insert(&single_line);
            *error = None;
        }
        Panel::AuthSecret { secret, error, .. } => {
            secret.push_str(&single_line);
            *error = None;
        }
        Panel::Settings { .. }
        | Panel::Approve { .. }
        | Panel::ConfirmDisable { .. }
        | Panel::ConfirmRemove { .. }
        | Panel::BundleInspect { .. }
        | Panel::Help => {}
    }
}

fn edit_secret(secret: &mut String, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Backspace => {
            secret.pop();
        }
        KeyCode::Char('u' | 'w') if ctrl => secret.clear(),
        KeyCode::Char(c) if !ctrl => secret.push(c),
        _ => {}
    }
}

pub(super) fn edit_line(editor: &mut Editor, key: KeyEvent) {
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
