//! Key handling & action dispatch for Layer 1 [`super::CentralScreen`].

use crate::engine::widgets::editor::Editor;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ride_kernel::module::{ModuleSource, ModuleView};

use super::central::{CentralAction, CentralScreen, CentralSubView, DetailZone};
use super::central_forms::{Panel, PanelOutcome, collect_pending_items, edit_line};

impl CentralScreen {
    pub(super) fn handle_panel_outcome(&mut self, outcome: PanelOutcome) -> CentralAction {
        match outcome {
            PanelOutcome::Stay => CentralAction::None,
            PanelOutcome::Close => {
                self.panel = None;
                CentralAction::None
            }
            PanelOutcome::AddCentral { url, secret } => {
                self.panel = None;
                self.sub_view = CentralSubView::Detail;
                self.detail_is_local = false;
                self.detail_url = url.clone();
                self.detail_zone = DetailZone::Node;
                self.zone_action_idx = 0;
                self.module_cursor = 0;
                self.begin_busy(format!("正在连接 {url}…"));
                CentralAction::AddCentral { url, secret }
            }
            PanelOutcome::Connect { url, secret } => {
                self.panel = None;
                self.detail_is_local = url == self.local_url;
                self.detail_url = url.clone();
                self.begin_busy(format!("正在连接 {url}…"));
                CentralAction::Connect { url, secret }
            }
            PanelOutcome::Install(spec) => {
                self.panel = None;
                self.begin_busy(format!("正在安装 {spec}…"));
                CentralAction::Install(spec)
            }
            PanelOutcome::Approve {
                module,
                approve,
                remote_spec,
            } => {
                self.panel = None;
                if let Some(spec) = remote_spec {
                    self.begin_busy(format!("正在下载并安装 {module}…"));
                    CentralAction::InstallApproved { spec, approve }
                } else {
                    self.begin_busy(format!("正在审批 {module}…"));
                    CentralAction::Enable { module, approve }
                }
            }
            PanelOutcome::ToggleModule(view) => {
                self.panel = None;
                self.toggle_module_view(view)
            }
            PanelOutcome::OpenModuleApprove(view) => self.open_approve_for_view(view),
            PanelOutcome::Disable(module) => {
                self.panel = None;
                self.begin_busy(format!("正在停用 {module}…"));
                CentralAction::Disable(module)
            }
            PanelOutcome::Remove { module, purge } => {
                self.panel = None;
                self.begin_busy(format!("正在卸载 {module}…"));
                CentralAction::Remove { module, purge }
            }
        }
    }

    pub(super) fn handle_list_key(&mut self, key: KeyEvent) -> CentralAction {
        let total = self.saved_centrals.len() + 1;
        match key.code {
            KeyCode::Char('q' | 'Q') => CentralAction::Quit,
            KeyCode::Char('?') => {
                self.open_help_panel();
                CentralAction::None
            }
            KeyCode::Tab | KeyCode::BackTab => {
                self.list_add_focused = !self.list_add_focused;
                CentralAction::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.list_add_focused = false;
                self.list_cursor = if self.list_cursor == 0 {
                    total - 1
                } else {
                    self.list_cursor - 1
                };
                CentralAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.list_add_focused = false;
                self.list_cursor = (self.list_cursor + 1) % total;
                CentralAction::None
            }
            KeyCode::Char('a' | 'A' | 'n' | 'N') => {
                self.open_add_central_panel();
                CentralAction::None
            }
            KeyCode::Char('s' | 'S') => {
                self.open_settings_panel();
                CentralAction::None
            }
            KeyCode::Char('r' | 'R') => {
                let targets = self.probe_targets();
                if targets.is_empty() {
                    self.notice = Some((false, "已探测全部节点".to_string()));
                    CentralAction::None
                } else {
                    self.notice = Some((false, "正在探测节点状态…".to_string()));
                    CentralAction::ProbeCentrals(targets)
                }
            }
            KeyCode::Char('d' | 'D' | 'x' | 'X') => self.forget_selected_list_central(),
            KeyCode::Enter => {
                if self.list_add_focused {
                    self.open_add_central_panel();
                    return CentralAction::None;
                }
                self.enter_selected_list_central()
            }
            _ => CentralAction::None,
        }
    }

    fn forget_selected_list_central(&mut self) -> CentralAction {
        if self.list_add_focused || self.list_cursor == 0 {
            self.notice = Some((false, "本机节点不可移除".to_string()));
            return CentralAction::None;
        }
        if let Some(saved) = self.saved_centrals.get(self.list_cursor - 1) {
            let url = saved.url.clone();
            self.notice = Some((false, format!("已遗忘 {url}")));
            return CentralAction::ForgetCentral(url);
        }
        CentralAction::None
    }

    fn enter_selected_list_central(&mut self) -> CentralAction {
        let is_local = self.list_cursor == 0;
        let url = if is_local {
            self.local_url.clone()
        } else if let Some(saved) = self.saved_centrals.get(self.list_cursor - 1) {
            saved.url.clone()
        } else {
            return CentralAction::None;
        };
        self.sub_view = CentralSubView::Detail;
        self.detail_is_local = is_local;
        self.detail_url = url.clone();
        self.detail_zone = DetailZone::Node;
        self.zone_action_idx = 0;
        self.module_cursor = 0;
        self.module_scroll.set(0);
        self.filter_active = false;
        self.filter_query.clear();
        self.notice = None;
        CentralAction::SelectCentral { url, is_local }
    }

    pub(super) fn handle_detail_key(
        &mut self,
        key: KeyEvent,
        connection_ready: bool,
    ) -> CentralAction {
        if self.filter_active {
            return self.handle_filter_key(key);
        }

        let ready = connection_ready && self.detail_matches_active();
        match key.code {
            KeyCode::Esc | KeyCode::Backspace => {
                if !self.filter_query.input.is_empty() {
                    self.filter_query.clear();
                    self.module_cursor = 0;
                    self.module_scroll.set(0);
                    return CentralAction::None;
                }
                self.sub_view = CentralSubView::List;
                self.notice = None;
                CentralAction::None
            }
            KeyCode::Char('q' | 'Q') => CentralAction::Quit,
            KeyCode::Char('?') => {
                self.open_help_panel();
                CentralAction::None
            }
            KeyCode::Char('s' | 'S') => {
                self.open_settings_panel();
                CentralAction::None
            }
            KeyCode::Char('w' | 'W') if ready && self.has_available_routes => {
                CentralAction::EnterWorkspace
            }
            KeyCode::Char('/') if self.detail_matches_active() => {
                self.detail_zone = DetailZone::Modules;
                self.filter_active = true;
                CentralAction::None
            }
            KeyCode::Char('e' | 'E') => self.open_connect_url_panel(),
            KeyCode::Char('t' | 'T') => self.open_auth_secret_panel(),
            KeyCode::Char('r' | 'R') => self.trigger_reconnect_if_needed(ready),
            KeyCode::Char('i' | 'I') => self.open_install_panel(),
            KeyCode::Char('c' | 'C') => self.trigger_enter_or_reconnect(ready),
            _ => match self.detail_zone {
                DetailZone::Node => self.handle_node_zone_key(key, ready),
                DetailZone::Modules => self.handle_modules_zone_key(key),
            },
        }
    }

    fn handle_filter_key(&mut self, key: KeyEvent) -> CentralAction {
        match key.code {
            KeyCode::Esc => {
                self.filter_active = false;
                self.filter_query.clear();
                self.module_cursor = 0;
                self.module_scroll.set(0);
                self.clamp_module_cursor();
                CentralAction::None
            }
            KeyCode::Enter => {
                self.filter_active = false;
                self.clamp_module_cursor();
                CentralAction::None
            }
            _ => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('u') {
                    self.filter_query.clear();
                } else {
                    edit_line(&mut self.filter_query, key);
                }
                self.module_cursor = 0;
                self.module_scroll.set(0);
                CentralAction::None
            }
        }
    }

    fn handle_node_zone_key(&mut self, key: KeyEvent, ready: bool) -> CentralAction {
        let action_count = match (ready, self.detail_is_local) {
            (true, true) => 3,
            (true, false) | (false, true) => 4,
            (false, false) => 5,
        };
        if self.zone_action_idx >= action_count {
            self.zone_action_idx = action_count - 1;
        }
        match key.code {
            KeyCode::Left | KeyCode::Char('h') => {
                self.zone_action_idx = if self.zone_action_idx == 0 {
                    action_count - 1
                } else {
                    self.zone_action_idx - 1
                };
                CentralAction::None
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.zone_action_idx = (self.zone_action_idx + 1) % action_count;
                CentralAction::None
            }
            KeyCode::Down | KeyCode::Tab => {
                if self.detail_matches_active() && !self.filtered_modules().is_empty() {
                    self.detail_zone = DetailZone::Modules;
                }
                CentralAction::None
            }
            KeyCode::Enter => match (ready, self.zone_action_idx) {
                (_, 0) => self.trigger_enter_or_reconnect(ready),
                (false, 1) => self.trigger_reconnect_if_needed(false),
                (true, 1) | (false, 2) => self.open_auth_secret_panel(),
                (true, 2) | (false, 3) => self.open_connect_url_panel(),
                (true, 3) | (false, 4) if !self.detail_is_local => self.forget_detail_central(),
                _ => CentralAction::None,
            },
            KeyCode::Char('x' | 'X') if !self.detail_is_local => self.forget_detail_central(),
            _ => CentralAction::None,
        }
    }

    fn handle_modules_zone_key(&mut self, key: KeyEvent) -> CentralAction {
        let count = self.filtered_modules().len();
        if count == 0 {
            if matches!(key.code, KeyCode::Up | KeyCode::Tab | KeyCode::BackTab) {
                self.detail_zone = DetailZone::Node;
            }
            return CentralAction::None;
        }
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => {
                self.detail_zone = DetailZone::Node;
                CentralAction::None
            }
            KeyCode::Up => {
                if self.module_cursor == 0 {
                    self.detail_zone = DetailZone::Node;
                } else {
                    self.module_cursor -= 1;
                }
                CentralAction::None
            }
            KeyCode::Char('k') => {
                if self.module_cursor > 0 {
                    self.module_cursor -= 1;
                }
                CentralAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.module_cursor + 1 < count {
                    self.module_cursor += 1;
                }
                CentralAction::None
            }
            KeyCode::Enter => self.inspect_or_approve_selected(),
            KeyCode::Char('v' | 'V') => self.open_inspect_panel(),
            KeyCode::Char(' ') => self.toggle_selected_module(),
            KeyCode::Char('p' | 'P' | 'a' | 'A') => self.open_approve(),
            KeyCode::Char('u' | 'U') => self.start_upgrade(),
            KeyCode::Char('b' | 'B') => self.start_rollback(),
            KeyCode::Char('d' | 'D' | 'x' | 'X') => self.open_remove(),
            _ => CentralAction::None,
        }
    }

    fn selected_module(&self) -> Option<&ModuleView> {
        self.filtered_modules()
            .get(self.module_cursor)
            .map(|(_, view)| *view)
    }

    fn inspect_or_approve_selected(&mut self) -> CentralAction {
        let Some(view) = self.selected_module().cloned() else {
            return CentralAction::None;
        };
        let has_pending = !view.pending_permissions.is_empty();
        if has_pending && !view.enabled {
            return self.open_approve_for_view(view);
        }
        self.open_inspect_panel()
    }

    fn open_inspect_panel(&mut self) -> CentralAction {
        let Some(view) = self.selected_module().cloned() else {
            return CentralAction::None;
        };
        let tui_count = self
            .tui_counts_by_module
            .get(&view.id)
            .copied()
            .unwrap_or(0);
        self.panel = Some(Panel::ModuleInspect {
            view: Box::new(view),
            tui_count,
        });
        CentralAction::None
    }

    fn toggle_selected_module(&mut self) -> CentralAction {
        let Some(view) = self.selected_module().cloned() else {
            return CentralAction::None;
        };
        self.toggle_module_view(view)
    }

    fn toggle_module_view(&mut self, view: ModuleView) -> CentralAction {
        let has_pending = !view.pending_permissions.is_empty();
        if has_pending && !view.enabled {
            return self.open_approve_for_view(view);
        }
        if view.enabled {
            if view.essential {
                self.panel = Some(Panel::ConfirmDisable {
                    module: view.id,
                    confirm: false,
                });
                CentralAction::None
            } else {
                self.begin_busy(format!("正在停用 {}…", view.id));
                CentralAction::Disable(view.id)
            }
        } else {
            self.begin_busy(format!("正在启用 {}…", view.id));
            CentralAction::Enable {
                module: view.id,
                approve: Vec::new(),
            }
        }
    }

    fn open_approve(&mut self) -> CentralAction {
        let Some(view) = self.selected_module().cloned() else {
            return CentralAction::None;
        };
        self.open_approve_for_view(view)
    }

    fn open_approve_for_view(&mut self, view: ModuleView) -> CentralAction {
        let items = collect_pending_items(&view.pending_permissions);
        if items.is_empty() {
            self.notice = Some((false, format!("{} 无待审批权限", view.id)));
            return CentralAction::None;
        }
        let count = items.len();
        self.panel = Some(Panel::Approve {
            module: view.id,
            version: view.version,
            checked: vec![true; count],
            pending: items,
            cursor: 0,
            remote_spec: None,
            download_info: None,
            error: None,
        });
        CentralAction::None
    }

    fn start_upgrade(&mut self) -> CentralAction {
        self.begin_busy("正在从订阅目录检查并升级模块…".to_string());
        CentralAction::UpgradeFromCatalog
    }

    fn start_rollback(&mut self) -> CentralAction {
        let Some(view) = self.selected_module() else {
            return CentralAction::None;
        };
        if matches!(
            view.source,
            ModuleSource::Oci {
                last_good_digest: Some(_),
                ..
            }
        ) {
            let id = view.id.clone();
            self.begin_busy(format!("正在回滚 {id}…"));
            CentralAction::Rollback(id)
        } else {
            self.notice = Some((false, format!("{} 无可回滚版本", view.id)));
            CentralAction::None
        }
    }

    fn open_remove(&mut self) -> CentralAction {
        let Some(view) = self.selected_module() else {
            return CentralAction::None;
        };
        self.panel = Some(Panel::ConfirmRemove {
            module: view.id.clone(),
            essential: view.essential,
            choice: 0,
        });
        CentralAction::None
    }

    fn forget_detail_central(&mut self) -> CentralAction {
        let url = self.detail_url.clone();
        self.sub_view = CentralSubView::List;
        self.notice = Some((false, format!("已遗忘 {url}")));
        CentralAction::ForgetCentral(url)
    }

    fn open_connect_url_panel(&mut self) -> CentralAction {
        let mut editor = Editor::new();
        editor.set_text(self.detail_url.clone());
        self.panel = Some(Panel::ConnectUrl {
            editor,
            error: None,
        });
        CentralAction::None
    }

    fn open_auth_secret_panel(&mut self) -> CentralAction {
        self.panel = Some(Panel::AuthSecret {
            url: self.detail_url.clone(),
            secret: String::new(),
            error: None,
        });
        CentralAction::None
    }

    fn open_install_panel(&mut self) -> CentralAction {
        self.panel = Some(Panel::Install {
            editor: Editor::new(),
            error: None,
        });
        CentralAction::None
    }

    fn trigger_reconnect_if_needed(&mut self, ready: bool) -> CentralAction {
        if ready {
            return CentralAction::None;
        }
        self.begin_busy(format!("正在重连 {}…", self.detail_url));
        CentralAction::Connect {
            url: self.detail_url.clone(),
            secret: None,
        }
    }

    fn trigger_enter_or_reconnect(&mut self, ready: bool) -> CentralAction {
        if ready && self.has_available_routes {
            CentralAction::EnterWorkspace
        } else if ready {
            CentralAction::None
        } else {
            self.begin_busy(format!("正在连接 {}…", self.detail_url));
            CentralAction::Connect {
                url: self.detail_url.clone(),
                secret: None,
            }
        }
    }
}
