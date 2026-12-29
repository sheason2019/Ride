//! Key handling & action dispatch for Layer 1 [`super::CentralScreen`].

use crate::engine::widgets::editor::Editor;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ride_kernel::module::{ModuleSource, ModuleView};

use super::central::{
    CentralAction, CentralScreen, CentralSubView, DetailZone, ModuleDetailAction,
    ModuleDetailFocus, SettingsAction, choice_to_decision, decision_to_choice,
    effective_grant_decision,
};
use super::central_forms::{Panel, PanelOutcome, collect_pending_items, edit_line};
use super::central_module_view::collect_flat_dependencies;

impl CentralScreen {
    pub(super) fn handle_panel_outcome(&mut self, outcome: PanelOutcome) -> CentralAction {
        match outcome {
            PanelOutcome::Stay => CentralAction::None,
            PanelOutcome::Close => {
                self.panel = None;
                CentralAction::None
            }
            PanelOutcome::RefreshResources => CentralAction::RefreshResourceStats,
            PanelOutcome::AddCentral { url, secret } => {
                self.panel = None;
                self.sub_view = CentralSubView::Detail;
                self.detail_is_local = false;
                self.detail_url = url.clone();
                self.detail_zone = DetailZone::Node;
                self.settings_cursor = 0;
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

    pub(super) fn forget_selected_list_central(&mut self) -> CentralAction {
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

    pub(super) fn enter_selected_list_central(&mut self) -> CentralAction {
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
        self.settings_cursor = 0;
        self.module_cursor = 0;
        self.module_scroll.set(0);
        self.filter_query.clear();
        self.notice = None;
        CentralAction::SelectCentral { url, is_local }
    }

    pub(super) fn handle_detail_key(
        &mut self,
        key: KeyEvent,
        connection_ready: bool,
    ) -> CentralAction {
        if self.detail_zone == DetailZone::Filter {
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
            KeyCode::Char('s' | 'S') if self.has_detail_settings() => {
                self.detail_zone = DetailZone::Settings;
                self.settings_cursor = 0;
                CentralAction::None
            }
            KeyCode::Char('w' | 'W') if ready && self.has_available_routes => {
                CentralAction::EnterWorkspace
            }
            KeyCode::Char('t' | 'T') if !self.detail_is_local && self.detail_auth_failed() => {
                self.open_auth_secret_panel()
            }
            KeyCode::Char('r' | 'R') => self.trigger_reconnect_if_needed(ready),
            KeyCode::Char('i' | 'I') => self.open_install_panel(),
            KeyCode::Char('m' | 'M') if self.detail_matches_active() => {
                self.open_resource_monitor_panel();
                CentralAction::RefreshResourceStats
            }
            KeyCode::Char('c' | 'C') => self.trigger_enter_or_reconnect(ready),
            _ => match self.detail_zone {
                DetailZone::Node => self.handle_node_zone_key(key, ready),
                DetailZone::Install => self.handle_install_zone_key(key),
                DetailZone::Filter => self.handle_filter_key(key),
                DetailZone::Modules => self.handle_modules_zone_key(key),
                DetailZone::Settings => self.handle_settings_zone_key(key),
            },
        }
    }

    fn handle_filter_key(&mut self, key: KeyEvent) -> CentralAction {
        match key.code {
            KeyCode::Esc => {
                if !self.filter_query.input.is_empty() {
                    self.filter_query.clear();
                    self.module_cursor = 0;
                    self.module_scroll.set(0);
                    self.clamp_module_cursor();
                } else {
                    self.sub_view = CentralSubView::List;
                    self.notice = None;
                }
                CentralAction::None
            }
            KeyCode::Enter => {
                if self.has_navigable_modules() {
                    self.detail_zone = DetailZone::Modules;
                    self.module_cursor = 0;
                }
                CentralAction::None
            }
            KeyCode::Down | KeyCode::Tab => {
                if self.has_navigable_modules() {
                    self.detail_zone = DetailZone::Modules;
                    self.module_cursor = 0;
                } else if self.has_detail_settings() {
                    self.detail_zone = DetailZone::Settings;
                    self.settings_cursor = 0;
                } else if key.code == KeyCode::Tab {
                    self.detail_zone = DetailZone::Node;
                }
                CentralAction::None
            }
            KeyCode::Up | KeyCode::BackTab => {
                self.detail_zone = if self.has_install_action() {
                    DetailZone::Install
                } else {
                    DetailZone::Node
                };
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

    fn has_navigable_modules(&self) -> bool {
        self.detail_matches_active() && !self.filtered_modules().is_empty()
    }

    fn step_down_from_node(&mut self) {
        if self.has_install_action() {
            self.detail_zone = DetailZone::Install;
        } else if self.has_filter_bar() {
            self.detail_zone = DetailZone::Filter;
        } else if self.has_navigable_modules() {
            self.detail_zone = DetailZone::Modules;
            self.module_cursor = 0;
        } else if self.has_detail_settings() {
            self.detail_zone = DetailZone::Settings;
            self.settings_cursor = 0;
        }
    }

    fn step_up_above_modules(&mut self) {
        if self.has_filter_bar() {
            self.detail_zone = DetailZone::Filter;
        } else if self.has_install_action() {
            self.detail_zone = DetailZone::Install;
        } else {
            self.detail_zone = DetailZone::Node;
        }
    }

    fn handle_node_zone_key(&mut self, key: KeyEvent, ready: bool) -> CentralAction {
        match key.code {
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                self.step_down_from_node();
                CentralAction::None
            }
            KeyCode::BackTab => {
                if self.has_detail_settings() {
                    self.detail_zone = DetailZone::Settings;
                    self.settings_cursor = 0;
                } else if self.has_navigable_modules() {
                    self.detail_zone = DetailZone::Modules;
                    self.module_cursor = self.filtered_modules().len() - 1;
                } else {
                    self.step_up_above_modules();
                }
                CentralAction::None
            }
            KeyCode::Enter => self.trigger_enter_or_reconnect(ready),
            KeyCode::Char('x' | 'X') if !self.detail_is_local => self.forget_detail_central(),
            _ => CentralAction::None,
        }
    }

    fn handle_install_zone_key(&mut self, key: KeyEvent) -> CentralAction {
        match key.code {
            KeyCode::Enter | KeyCode::Char(' ') => self.open_install_panel(),
            KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                self.detail_zone = DetailZone::Node;
                CentralAction::None
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                if self.has_filter_bar() {
                    self.detail_zone = DetailZone::Filter;
                } else if self.has_navigable_modules() {
                    self.detail_zone = DetailZone::Modules;
                    self.module_cursor = 0;
                } else if self.has_detail_settings() {
                    self.detail_zone = DetailZone::Settings;
                    self.settings_cursor = 0;
                } else if key.code == KeyCode::Tab {
                    self.detail_zone = DetailZone::Node;
                }
                CentralAction::None
            }
            _ => CentralAction::None,
        }
    }

    fn handle_modules_zone_key(&mut self, key: KeyEvent) -> CentralAction {
        let count = self.filtered_modules().len();
        if count == 0 {
            match key.code {
                KeyCode::Up | KeyCode::BackTab => self.step_up_above_modules(),
                KeyCode::Down | KeyCode::Tab if self.has_detail_settings() => {
                    self.detail_zone = DetailZone::Settings;
                    self.settings_cursor = 0;
                }
                _ => {}
            }
            return CentralAction::None;
        }
        match key.code {
            KeyCode::Tab => {
                if self.has_detail_settings() {
                    self.detail_zone = DetailZone::Settings;
                    self.settings_cursor = 0;
                } else {
                    self.detail_zone = DetailZone::Node;
                }
                CentralAction::None
            }
            KeyCode::BackTab => {
                self.step_up_above_modules();
                CentralAction::None
            }
            KeyCode::Up => {
                if self.module_cursor == 0 {
                    self.step_up_above_modules();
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
            KeyCode::Down => {
                if self.module_cursor + 1 < count {
                    self.module_cursor += 1;
                } else if self.has_detail_settings() {
                    self.detail_zone = DetailZone::Settings;
                    self.settings_cursor = 0;
                }
                CentralAction::None
            }
            KeyCode::Char('j') => {
                if self.module_cursor + 1 < count {
                    self.module_cursor += 1;
                }
                CentralAction::None
            }
            KeyCode::Enter => self.open_selected_module_detail(),
            _ => CentralAction::None,
        }
    }

    pub(super) fn handle_module_detail_key(
        &mut self,
        key: KeyEvent,
        connection_ready: bool,
    ) -> CentralAction {
        let ready = connection_ready && self.detail_matches_active();
        let actions = self.module_detail_actions();
        if !actions.is_empty() && self.module_action_idx >= actions.len() {
            self.module_action_idx = actions.len() - 1;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Backspace => {
                self.sub_view = CentralSubView::Detail;
                self.notice = None;
                CentralAction::None
            }
            KeyCode::Char('q' | 'Q') => CentralAction::Quit,
            KeyCode::Char('w' | 'W') if ready && self.has_available_routes => {
                CentralAction::EnterWorkspace
            }
            KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab => {
                self.step_module_horizontal(-1, &actions);
                CentralAction::None
            }
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => {
                self.step_module_horizontal(1, &actions);
                CentralAction::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.step_module_vertical(false);
                CentralAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.step_module_vertical(true);
                CentralAction::None
            }
            KeyCode::PageUp => {
                self.module_follow_focus.set(false);
                let s = self.module_detail_scroll.get();
                self.module_detail_scroll.set(s.saturating_sub(8));
                CentralAction::None
            }
            KeyCode::PageDown => {
                self.module_follow_focus.set(false);
                let s = self.module_detail_scroll.get();
                self.module_detail_scroll.set(s.saturating_add(8));
                CentralAction::None
            }
            KeyCode::Home => {
                self.module_focus = ModuleDetailFocus::Actions;
                self.module_detail_scroll.set(0);
                self.module_follow_focus.set(false);
                CentralAction::None
            }
            KeyCode::End => {
                self.focus_last_module_item();
                CentralAction::None
            }
            KeyCode::Enter => self.activate_focused_module_item(&actions),
            KeyCode::Char(' ') => match self.module_focus {
                ModuleDetailFocus::Permission { .. } | ModuleDetailFocus::Dep(_) => {
                    self.activate_focused_module_item(&actions)
                }
                _ => self.toggle_detail_module(),
            },
            KeyCode::Char('u' | 'U') => self.upgrade_detail_module(),
            KeyCode::Char('p' | 'P') => self.approve_detail_module_or_dep(),
            KeyCode::Char('b' | 'B') => self.rollback_detail_module(),
            KeyCode::Char('x' | 'X' | 'd' | 'D') => self.open_remove_detail_module(),
            _ => CentralAction::None,
        }
    }

    fn module_detail_counts(&self) -> (usize, usize, usize) {
        let Some(view) = self.detail_module() else {
            return (0, 0, 0);
        };
        let deps = collect_flat_dependencies(self, view).len();
        (
            deps,
            view.required_permissions.len(),
            view.defined_permissions.len(),
        )
    }

    fn perm_focus(&self, idx: usize) -> ModuleDetailFocus {
        let choice = self
            .detail_module()
            .and_then(|v| v.required_permissions.get(idx))
            .map(|g| decision_to_choice(effective_grant_decision(g)))
            .unwrap_or(0);
        ModuleDetailFocus::Permission { idx, choice }
    }

    fn step_module_horizontal(&mut self, dir: isize, actions: &[ModuleDetailAction]) {
        match self.module_focus {
            ModuleDetailFocus::Actions if !actions.is_empty() => {
                let len = actions.len() as isize;
                self.module_action_idx =
                    (self.module_action_idx as isize + dir).rem_euclid(len) as usize;
            }
            ModuleDetailFocus::Permission { idx, choice } => {
                let next = (choice as isize + dir).rem_euclid(3) as usize;
                self.module_focus = ModuleDetailFocus::Permission { idx, choice: next };
            }
            _ => {}
        }
    }

    fn step_module_vertical(&mut self, down: bool) {
        let (deps, perms, chans) = self.module_detail_counts();
        self.module_focus = if down {
            match self.module_focus {
                ModuleDetailFocus::Actions if deps > 0 => ModuleDetailFocus::Dep(0),
                ModuleDetailFocus::Dep(i) if i + 1 < deps => ModuleDetailFocus::Dep(i + 1),
                ModuleDetailFocus::Actions | ModuleDetailFocus::Dep(_) if perms > 0 => {
                    self.perm_focus(0)
                }
                ModuleDetailFocus::Permission { idx, .. } if idx + 1 < perms => {
                    self.perm_focus(idx + 1)
                }
                ModuleDetailFocus::Actions
                | ModuleDetailFocus::Dep(_)
                | ModuleDetailFocus::Permission { .. }
                    if chans > 0 =>
                {
                    ModuleDetailFocus::Channel(0)
                }
                ModuleDetailFocus::Channel(i) if i + 1 < chans => ModuleDetailFocus::Channel(i + 1),
                other => other,
            }
        } else {
            match self.module_focus {
                ModuleDetailFocus::Channel(i) if i > 0 => ModuleDetailFocus::Channel(i - 1),
                ModuleDetailFocus::Channel(_) if perms > 0 => self.perm_focus(perms - 1),
                ModuleDetailFocus::Permission { idx, .. } if idx > 0 => self.perm_focus(idx - 1),
                ModuleDetailFocus::Channel(_) | ModuleDetailFocus::Permission { .. }
                    if deps > 0 =>
                {
                    ModuleDetailFocus::Dep(deps - 1)
                }
                ModuleDetailFocus::Dep(i) if i > 0 => ModuleDetailFocus::Dep(i - 1),
                _ => ModuleDetailFocus::Actions,
            }
        };
        self.module_follow_focus.set(true);
    }

    fn focus_last_module_item(&mut self) {
        let (deps, perms, chans) = self.module_detail_counts();
        self.module_focus = if chans > 0 {
            ModuleDetailFocus::Channel(chans - 1)
        } else if perms > 0 {
            self.perm_focus(perms - 1)
        } else if deps > 0 {
            ModuleDetailFocus::Dep(deps - 1)
        } else {
            ModuleDetailFocus::Actions
        };
        self.module_follow_focus.set(true);
    }

    pub(super) fn activate_module_dep(&mut self, idx: usize) -> CentralAction {
        let Some(view) = self.detail_module() else {
            return CentralAction::None;
        };
        let deps = collect_flat_dependencies(self, view);
        let Some((_, _, Some(dep_view))) = deps.get(idx) else {
            return CentralAction::None;
        };
        if !dep_view.pending_permissions.is_empty() {
            let dep_id = dep_view.id.clone();
            return self.open_approve_for_id(&dep_id);
        }
        let next_id = dep_view.id.clone();
        self.detail_module_id = next_id;
        self.module_action_idx = 0;
        self.module_focus = ModuleDetailFocus::Actions;
        self.module_follow_focus.set(false);
        self.module_detail_scroll.set(0);
        self.notice = None;
        CentralAction::None
    }

    fn activate_focused_module_item(&mut self, actions: &[ModuleDetailAction]) -> CentralAction {
        match self.module_focus {
            ModuleDetailFocus::Actions => match actions.get(self.module_action_idx).cloned() {
                Some(act) => self.execute_module_detail_action(act),
                None => CentralAction::None,
            },
            ModuleDetailFocus::Dep(idx) => self.activate_module_dep(idx),
            ModuleDetailFocus::Permission { idx, choice } => {
                let Some(view) = self.detail_module() else {
                    return CentralAction::None;
                };
                let Some(grant) = view.required_permissions.get(idx) else {
                    return CentralAction::None;
                };
                let module = view.id.clone();
                let permission = grant.permission.clone();
                let decision = choice_to_decision(choice);
                self.begin_busy(format!("正在更新权限 {permission}…"));
                CentralAction::SetPermissionGrant {
                    module,
                    permission,
                    decision,
                }
            }
            ModuleDetailFocus::Channel(_) => CentralAction::None,
        }
    }

    pub(super) fn open_selected_module_detail(&mut self) -> CentralAction {
        let Some(view) = self.selected_module().cloned() else {
            return CentralAction::None;
        };
        self.detail_module_id = view.id;
        self.module_action_idx = 0;
        self.module_focus = ModuleDetailFocus::Actions;
        self.module_follow_focus.set(false);
        self.module_detail_scroll.set(0);
        self.sub_view = CentralSubView::Module;
        self.notice = None;
        CentralAction::None
    }

    pub(super) fn execute_module_detail_action(
        &mut self,
        action: ModuleDetailAction,
    ) -> CentralAction {
        match action {
            ModuleDetailAction::Approve(target_id) => self.open_approve_for_id(&target_id),
            ModuleDetailAction::Toggle => self.toggle_detail_module(),
            ModuleDetailAction::Upgrade => self.upgrade_detail_module(),
            ModuleDetailAction::Rollback => self.rollback_detail_module(),
            ModuleDetailAction::Remove => self.open_remove_detail_module(),
        }
    }

    fn handle_settings_zone_key(&mut self, key: KeyEvent) -> CentralAction {
        let actions = self.detail_settings_actions();
        if !actions.is_empty() && self.settings_cursor >= actions.len() {
            self.settings_cursor = actions.len() - 1;
        }
        match key.code {
            KeyCode::Tab => {
                self.detail_zone = DetailZone::Node;
                CentralAction::None
            }
            KeyCode::BackTab => {
                if self.has_navigable_modules() {
                    self.detail_zone = DetailZone::Modules;
                    self.module_cursor = self.filtered_modules().len() - 1;
                } else {
                    self.step_up_above_modules();
                }
                CentralAction::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.settings_cursor > 0 {
                    self.settings_cursor -= 1;
                } else if self.has_navigable_modules() {
                    self.detail_zone = DetailZone::Modules;
                    self.module_cursor = self.filtered_modules().len() - 1;
                } else {
                    self.step_up_above_modules();
                }
                CentralAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.settings_cursor + 1 < actions.len() {
                    self.settings_cursor += 1;
                }
                CentralAction::None
            }
            KeyCode::Enter => match actions.get(self.settings_cursor).copied() {
                Some(SettingsAction::Auth) => self.open_auth_secret_panel(),
                Some(SettingsAction::Forget) => self.forget_detail_central(),
                None => CentralAction::None,
            },
            KeyCode::Char('x' | 'X') if !self.detail_is_local => self.forget_detail_central(),
            _ => CentralAction::None,
        }
    }

    fn selected_module(&self) -> Option<&ModuleView> {
        self.filtered_modules()
            .get(self.module_cursor)
            .map(|(_, view)| *view)
    }

    fn toggle_detail_module(&mut self) -> CentralAction {
        let Some(view) = self.detail_module().cloned() else {
            return CentralAction::None;
        };
        self.toggle_module_view(view)
    }

    pub(super) fn toggle_module_view(&mut self, view: ModuleView) -> CentralAction {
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

    fn approve_detail_module_or_dep(&mut self) -> CentralAction {
        let Some(view) = self.detail_module().cloned() else {
            return CentralAction::None;
        };
        if !view.pending_permissions.is_empty() {
            return self.open_approve_for_view(view);
        }
        if let Some(dep) = self.find_pending_dependencies(&view).first().cloned() {
            let dep_cloned = dep.clone();
            return self.open_approve_for_view(dep_cloned);
        }
        self.notice = Some((false, format!("{} 无待审批权限", view.id)));
        CentralAction::None
    }

    pub(super) fn open_approve_for_id(&mut self, module_id: &str) -> CentralAction {
        let Some(view) = self.modules.iter().find(|m| m.id == module_id).cloned() else {
            return CentralAction::None;
        };
        self.open_approve_for_view(view)
    }

    pub(super) fn open_approve_for_view(&mut self, view: ModuleView) -> CentralAction {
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

    fn upgrade_detail_module(&mut self) -> CentralAction {
        let Some(view) = self.detail_module() else {
            return CentralAction::None;
        };
        let source_ref = match &view.source {
            ModuleSource::Oci { reference, .. } if !reference.trim().is_empty() => {
                Some(reference.trim().to_string())
            }
            _ => None,
        };
        let module = view.id.clone();
        self.begin_busy(format!("正在检查并升级 {module}…"));
        CentralAction::UpgradeModule { module, source_ref }
    }

    fn rollback_detail_module(&mut self) -> CentralAction {
        let Some(view) = self.detail_module() else {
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

    fn open_remove_detail_module(&mut self) -> CentralAction {
        let Some(view) = self.detail_module() else {
            return CentralAction::None;
        };
        self.panel = Some(Panel::ConfirmRemove {
            module: view.id.clone(),
            essential: view.essential,
            choice: 0,
        });
        CentralAction::None
    }

    pub(super) fn forget_detail_central(&mut self) -> CentralAction {
        let url = self.detail_url.clone();
        self.sub_view = CentralSubView::List;
        self.notice = Some((false, format!("已遗忘 {url}")));
        CentralAction::ForgetCentral(url)
    }

    pub(super) fn open_auth_secret_panel(&mut self) -> CentralAction {
        self.panel = Some(Panel::AuthSecret {
            url: self.detail_url.clone(),
            secret_editor: Editor::new(),
            error: None,
        });
        CentralAction::None
    }

    pub(super) fn open_install_panel(&mut self) -> CentralAction {
        self.panel = Some(Panel::Install {
            editor: Editor::new(),
            error: None,
        });
        CentralAction::None
    }

    pub(super) fn trigger_reconnect_if_needed(&mut self, ready: bool) -> CentralAction {
        if ready {
            return CentralAction::None;
        }
        self.begin_busy(format!("正在重连 {}…", self.detail_url));
        CentralAction::Connect {
            url: self.detail_url.clone(),
            secret: None,
        }
    }

    pub(super) fn trigger_enter_or_reconnect(&mut self, ready: bool) -> CentralAction {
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
