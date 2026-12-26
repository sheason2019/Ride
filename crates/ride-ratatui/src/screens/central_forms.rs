//! Modal dialog states & key handling for Layer 1 [`super::CentralScreen`].

use crate::engine::widgets::editor::Editor;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ride_kernel::foundation::KERNEL_CONFIG_RELOAD_CHANNEL;
use ride_kernel::module::ModuleView;
use ride_kernel::permissions::{
    VIRTUAL_CLIPBOARD_READ, VIRTUAL_CLIPBOARD_WRITE, VIRTUAL_HOST_ENV, VIRTUAL_HOST_EXEC,
    VIRTUAL_HOST_FS, builtin_kernel_definitions, resolve_channel_definition,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApprovalItem {
    pub token: String,
    pub label: String,
    pub hint: String,
}

pub(super) fn describe_permission_zh(perm_id: &str) -> String {
    match perm_id {
        VIRTUAL_HOST_FS => "读写宿主机 (/host)".to_string(),
        VIRTUAL_HOST_EXEC => "执行宿主机命令".to_string(),
        VIRTUAL_HOST_ENV => "读取宿主机环境变量".to_string(),
        VIRTUAL_CLIPBOARD_READ => "读取系统剪贴板".to_string(),
        VIRTUAL_CLIPBOARD_WRITE => "写入系统剪贴板".to_string(),
        KERNEL_CONFIG_RELOAD_CHANNEL => "重载共享配置".to_string(),
        other => match resolve_channel_definition(other, &builtin_kernel_definitions()) {
            Some(def) if !def.description.is_empty() => def.description,
            Some(def) if !def.provider.is_empty() => format!("由 {} 定义", def.provider),
            _ => "访问外部消息通道".to_string(),
        },
    }
}

pub(super) fn collect_pending_items(perms: &[String]) -> Vec<PendingApprovalItem> {
    let mut items = Vec::with_capacity(perms.len());
    for perm in perms {
        items.push(PendingApprovalItem {
            label: perm.clone(),
            token: perm.clone(),
            hint: describe_permission_zh(perm),
        });
    }
    items
}

#[derive(Debug, Clone)]
pub enum Panel {
    AddCentral {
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
        module: String,
        version: String,
        pending: Vec<PendingApprovalItem>,
        checked: Vec<bool>,
        cursor: usize,
        remote_spec: Option<String>,
        download_info: Option<(u64, u64)>,
        error: Option<String>,
    },
    ConfirmDisable {
        module: String,
        confirm: bool,
    },
    ConfirmRemove {
        module: String,
        essential: bool,
        choice: usize,
    },
    ModuleInspect {
        view: Box<ModuleView>,
        tui_count: usize,
    },
    Help,
}

pub enum PanelOutcome {
    Stay,
    Close,
    AddCentral {
        url: String,
        secret: Option<String>,
    },
    Connect {
        url: String,
        secret: Option<String>,
    },
    Install(String),
    Approve {
        module: String,
        approve: Vec<String>,
        remote_spec: Option<String>,
    },
    ToggleModule(ModuleView),
    OpenModuleApprove(ModuleView),
    Disable(String),
    Remove {
        module: String,
        purge: bool,
    },
}

pub fn handle_panel_key(panel: &mut Panel, key: KeyEvent) -> PanelOutcome {
    match panel {
        Panel::AddCentral {
            url_editor,
            secret,
            focus_secret,
            error,
        } => handle_add_central_key(url_editor, secret, focus_secret, error, key),
        Panel::ConnectUrl { editor, error } => {
            *error = None;
            if key.code == KeyCode::Esc {
                return PanelOutcome::Close;
            }
            if key.code == KeyCode::Enter {
                return match ride_kernel::normalize_locator(&editor.input) {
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
        Panel::ModuleInspect { view, .. } => handle_inspect_key(view, key),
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
        Panel::ConfirmDisable { module, confirm } => match key.code {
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
            KeyCode::Enter if *confirm => PanelOutcome::Disable(module.clone()),
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char('n' | 'N') => PanelOutcome::Close,
            KeyCode::Char('y' | 'Y') => PanelOutcome::Disable(module.clone()),
            _ => PanelOutcome::Stay,
        },
        Panel::ConfirmRemove { module, choice, .. } => match key.code {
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
                    module: module.clone(),
                    purge: false,
                },
                2 => PanelOutcome::Remove {
                    module: module.clone(),
                    purge: true,
                },
                _ => PanelOutcome::Close,
            },
            KeyCode::Esc | KeyCode::Char('n' | 'N') => PanelOutcome::Close,
            _ => PanelOutcome::Stay,
        },
    }
}

fn handle_add_central_key(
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
        KeyCode::Enter => match ride_kernel::normalize_locator(&url_editor.input) {
            Ok(url) => {
                let tok = secret.trim().to_string();
                PanelOutcome::AddCentral {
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

fn handle_inspect_key(view: &ModuleView, key: KeyEvent) -> PanelOutcome {
    let has_pending = !view.pending_permissions.is_empty();
    match key.code {
        KeyCode::Esc | KeyCode::Char('v' | 'V' | 'q' | 'Q') => PanelOutcome::Close,
        KeyCode::Enter | KeyCode::Char(' ' | 'p' | 'P') if has_pending => {
            PanelOutcome::OpenModuleApprove(view.clone())
        }
        KeyCode::Enter | KeyCode::Char(' ') => PanelOutcome::ToggleModule(view.clone()),
        _ => PanelOutcome::Stay,
    }
}

fn handle_approve_key(panel: &mut Panel, key: KeyEvent) -> PanelOutcome {
    let Panel::Approve {
        module,
        pending,
        checked,
        cursor,
        remote_spec,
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
            let mut approve: Vec<String> = Vec::new();
            for (item, &is_checked) in pending.iter().zip(checked.iter()) {
                if is_checked && !approve.contains(&item.token) {
                    approve.push(item.token.clone());
                }
            }
            if approve.is_empty() {
                *error = Some("请至少勾选一项权限".to_string());
                PanelOutcome::Stay
            } else {
                PanelOutcome::Approve {
                    module: module.clone(),
                    approve,
                    remote_spec: remote_spec.clone(),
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
        Panel::AddCentral {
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
        | Panel::ModuleInspect { .. }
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
