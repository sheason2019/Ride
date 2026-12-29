//! Layer 1: Centered sparse two-page Central & Module management screen.
//!
//! Page 1 (`List`): Central Manager list (Local Central + saved remote nodes).
//! Page 2 (`Detail`): Node overview / block CTA (`Zone 1`), calm Module list (`Zone 2`),
//! and remote-only Settings & destructive removal (`Zone 3`).
//! Page 3 (`Module`): Dedicated Module Detail view with permissions, dependencies, and lifecycle actions.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};

use crate::engine::widgets::editor::Editor;
use crate::engine::{HostHitMap, SurfaceTheme};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ride_kernel::module::{ModuleReport, ModuleSource, ModuleView};
use ride_kernel::{
    CentralEntry, ClusterResourceSnapshot, ConnectionState, DefaultPermission, ModuleSyncState,
    PermissionDecision, PermissionGrantView,
};

use super::central_detail_view::render_detail_page;
use super::central_forms::{Panel, collect_pending_items, handle_panel_key, paste_into_panel};
use super::central_list_view::render_list_page;
use super::central_module_view::render_module_page;
use super::central_resources::{ResourceScopeFilter, monitor_entry_count};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CentralSubView {
    List,
    Detail,
    Module,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailZone {
    Node,
    Install,
    Filter,
    Modules,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsAction {
    Auth,
    Forget,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ModuleDetailAction {
    Approve(String),
    Toggle,
    Upgrade,
    Rollback,
    Remove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ModuleDetailFocus {
    Actions,
    Dep(usize),
    Permission { idx: usize, choice: usize },
    Channel(usize),
}

pub(super) fn effective_grant_decision(grant: &PermissionGrantView) -> PermissionDecision {
    grant.decision.unwrap_or({
        if grant.in_allow_list || grant.default_permission == DefaultPermission::Allow {
            PermissionDecision::Allow
        } else if grant.default_permission == DefaultPermission::Approve {
            PermissionDecision::Ask
        } else {
            PermissionDecision::Deny
        }
    })
}

pub(super) fn decision_to_choice(decision: PermissionDecision) -> usize {
    match decision {
        PermissionDecision::Allow => 0,
        PermissionDecision::Ask => 1,
        PermissionDecision::Deny => 2,
    }
}

pub(super) fn choice_to_decision(choice: usize) -> PermissionDecision {
    match choice {
        0 => PermissionDecision::Allow,
        1 => PermissionDecision::Ask,
        _ => PermissionDecision::Deny,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CentralProbeStatus {
    Unknown,
    Online,
    AuthRequired,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedCentral {
    pub url: String,
    pub has_token: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CentralAction {
    None,
    EnterWorkspace,
    Quit,
    RefreshResourceStats,
    SelectCentral {
        url: String,
        is_local: bool,
    },
    AddCentral {
        url: String,
        secret: Option<String>,
    },
    ForgetCentral(String),
    Connect {
        url: String,
        secret: Option<String>,
    },
    ProbeCentrals(Vec<String>),
    Install(String),
    InstallApproved {
        spec: String,
        approve: Vec<String>,
    },
    Enable {
        module: String,
        approve: Vec<String>,
    },
    Disable(String),
    UpgradeModule {
        module: String,
        source_ref: Option<String>,
    },
    Rollback(String),
    Remove {
        module: String,
        purge: bool,
    },
    SetPermissionGrant {
        module: String,
        permission: String,
        decision: PermissionDecision,
    },
}

#[derive(Debug)]
pub struct CentralScreen {
    pub(super) sub_view: CentralSubView,
    pub(super) local_url: String,
    pub(super) active_url: String,
    pub(super) active_is_local: bool,
    pub(super) saved_centrals: Vec<SavedCentral>,
    pub(super) probe_cache: HashMap<String, CentralProbeStatus>,
    pub(super) list_cursor: usize,
    pub(super) list_add_focused: bool,
    pub(super) list_scroll: Cell<usize>,
    pub(super) detail_is_local: bool,
    pub(super) detail_url: String,
    pub(super) detail_zone: DetailZone,
    pub(super) settings_cursor: usize,
    pub(super) module_cursor: usize,
    pub(super) module_scroll: Cell<usize>,
    pub(super) detail_module_id: String,
    pub(super) module_action_idx: usize,
    pub(super) module_focus: ModuleDetailFocus,
    pub(super) module_follow_focus: Cell<bool>,
    pub(super) module_detail_scroll: Cell<usize>,
    pub(super) filter_query: Editor,
    pub(super) conn_state: ConnectionState,
    pub(super) sync_state: ModuleSyncState,
    pub(super) tui_module_count: usize,
    pub(super) has_available_routes: bool,
    pub(super) modules: Vec<ModuleView>,
    pub(super) resource_stats: Option<ClusterResourceSnapshot>,
    pub(super) panel: Option<Panel>,
    pub(super) busy: Option<String>,
    pub(super) notice: Option<(bool, String)>,
    pub(super) home_path: String,
    pub(super) log_path: String,
    pub(super) hit_map: RefCell<HostHitMap>,
    pub(super) hover_pos: Cell<Option<(u16, u16)>>,
}

impl Default for CentralScreen {
    fn default() -> Self {
        let local_url = ride_kernel::local_locator(ride_kernel::DEFAULT_PORT);
        Self {
            sub_view: CentralSubView::List,
            local_url: local_url.clone(),
            active_url: local_url.clone(),
            active_is_local: true,
            saved_centrals: Vec::new(),
            probe_cache: HashMap::new(),
            list_cursor: 0,
            list_add_focused: false,
            list_scroll: Cell::new(0),
            detail_is_local: true,
            detail_url: local_url,
            detail_zone: DetailZone::Node,
            settings_cursor: 0,
            module_cursor: 0,
            module_scroll: Cell::new(0),
            detail_module_id: String::new(),
            module_action_idx: 0,
            module_focus: ModuleDetailFocus::Actions,
            module_follow_focus: Cell::new(false),
            module_detail_scroll: Cell::new(0),
            filter_query: Editor::new(),
            conn_state: ConnectionState::Disconnected,
            sync_state: ModuleSyncState::Connecting,
            tui_module_count: 0,
            has_available_routes: false,
            modules: Vec::new(),
            resource_stats: None,
            panel: None,
            busy: None,
            notice: None,
            home_path: String::new(),
            log_path: String::new(),
            hit_map: RefCell::new(HostHitMap::default()),
            hover_pos: Cell::new(None),
        }
    }
}

impl CentralScreen {
    pub fn sub_view(&self) -> CentralSubView {
        self.sub_view
    }

    pub fn detail_zone(&self) -> DetailZone {
        self.detail_zone
    }

    pub fn hover_pos(&self) -> Option<(u16, u16)> {
        self.hover_pos.get()
    }

    pub fn set_hover_pos(&self, pos: Option<(u16, u16)>) {
        self.hover_pos.set(pos);
    }

    pub fn open_from_workspace(&mut self) {
        let same = self.detail_matches_active();
        self.sub_view = CentralSubView::Detail;
        self.detail_is_local = self.active_is_local;
        self.detail_url = self.active_url.clone();
        self.panel = None;
        self.busy = None;
        self.notice = None;
        if !same {
            self.detail_zone = DetailZone::Node;
            self.settings_cursor = 0;
            self.module_cursor = 0;
            self.module_scroll.set(0);
            self.filter_query.clear();
        } else if !self.has_detail_settings() && self.detail_zone == DetailZone::Settings {
            self.detail_zone = DetailZone::Node;
            self.settings_cursor = 0;
        }
    }

    pub fn set_paths(&mut self, home_path: impl Into<String>, log_path: impl Into<String>) {
        self.home_path = home_path.into();
        self.log_path = log_path.into();
    }

    pub fn set_connection(
        &mut self,
        url: impl Into<String>,
        is_local: bool,
        conn_state: ConnectionState,
        sync_state: ModuleSyncState,
        tui_module_count: usize,
    ) {
        let url = url.into();
        if is_local {
            self.local_url = url.clone();
        }
        self.active_url = url;
        self.active_is_local = is_local;
        if self.detail_is_local && is_local {
            self.detail_url = self.active_url.clone();
        }
        self.conn_state = conn_state;
        self.sync_state = sync_state;
        self.tui_module_count = tui_module_count;
        if !self.has_detail_settings() && self.detail_zone == DetailZone::Settings {
            self.detail_zone = DetailZone::Node;
            self.settings_cursor = 0;
        }
    }

    pub fn set_has_available_routes(&mut self, has_available_routes: bool) {
        self.has_available_routes = has_available_routes;
    }

    pub fn has_available_routes(&self) -> bool {
        self.has_available_routes
    }

    pub fn set_saved_centrals(&mut self, entries: Vec<CentralEntry>) {
        self.saved_centrals = entries
            .into_iter()
            .filter(|e| e.url != self.local_url)
            .map(|e| SavedCentral {
                has_token: !e.token.trim().is_empty(),
                url: e.url,
            })
            .collect();
        self.probe_cache
            .retain(|k, _| k == &self.local_url || self.saved_centrals.iter().any(|s| &s.url == k));
        let max_idx = self.saved_centrals.len();
        if self.list_cursor > max_idx {
            self.list_cursor = max_idx;
        }
    }

    pub fn set_probe_status(&mut self, url: &str, status: CentralProbeStatus) {
        self.probe_cache.insert(url.to_string(), status);
    }

    pub fn probe_targets(&self) -> Vec<String> {
        let mut urls = Vec::new();
        if !self.active_is_local {
            urls.push(self.local_url.clone());
        }
        for saved in &self.saved_centrals {
            if self.active_is_local || self.active_url != saved.url {
                urls.push(saved.url.clone());
            }
        }
        urls
    }

    pub fn set_modules(&mut self, modules: Vec<ModuleView>) {
        self.modules = modules;
        self.clamp_module_cursor();
        if self.sub_view == CentralSubView::Module {
            if !self.modules.iter().any(|m| m.id == self.detail_module_id) {
                self.sub_view = CentralSubView::Detail;
                self.detail_module_id.clear();
                self.module_focus = ModuleDetailFocus::Actions;
            } else {
                self.clamp_module_detail_focus();
            }
        }
    }

    pub(super) fn clamp_module_detail_focus(&mut self) {
        let Some(view) = self.detail_module() else {
            self.module_focus = ModuleDetailFocus::Actions;
            return;
        };
        let dep_len = super::central_module_view::collect_flat_dependencies(self, view).len();
        let perm_len = view.required_permissions.len();
        let ch_len = view.defined_permissions.len();
        self.module_focus = match self.module_focus {
            ModuleDetailFocus::Dep(idx) if idx < dep_len => ModuleDetailFocus::Dep(idx),
            ModuleDetailFocus::Permission { idx, .. } if idx < perm_len => {
                let choice =
                    decision_to_choice(effective_grant_decision(&view.required_permissions[idx]));
                ModuleDetailFocus::Permission { idx, choice }
            }
            ModuleDetailFocus::Channel(idx) if idx < ch_len => ModuleDetailFocus::Channel(idx),
            _ => ModuleDetailFocus::Actions,
        };
    }

    pub fn detail_module_id(&self) -> &str {
        &self.detail_module_id
    }

    pub(super) fn detail_module(&self) -> Option<&ModuleView> {
        self.modules.iter().find(|m| m.id == self.detail_module_id)
    }

    pub(super) fn find_pending_dependencies<'a>(
        &'a self,
        root: &ModuleView,
    ) -> Vec<&'a ModuleView> {
        let mut queue = VecDeque::new();
        queue.push_back(root);
        let mut visited = HashSet::new();
        visited.insert(root.id.as_str());
        let mut pending = Vec::new();
        while let Some(cur) = queue.pop_front() {
            for dep in &cur.dependencies {
                if let Some(m) = self.modules.iter().find(|m| m.id == dep.package)
                    && visited.insert(m.id.as_str())
                {
                    if !m.pending_permissions.is_empty() {
                        pending.push(m);
                    }
                    queue.push_back(m);
                }
            }
        }
        pending
    }

    pub(super) fn module_detail_actions(&self) -> Vec<ModuleDetailAction> {
        let Some(view) = self.detail_module() else {
            return Vec::new();
        };
        let mut actions = Vec::new();
        if !view.pending_permissions.is_empty() {
            actions.push(ModuleDetailAction::Approve(view.id.clone()));
        } else {
            if let Some(dep) = self.find_pending_dependencies(view).first() {
                actions.push(ModuleDetailAction::Approve(dep.id.clone()));
            }
            actions.push(ModuleDetailAction::Toggle);
        }
        actions.push(ModuleDetailAction::Upgrade);
        if matches!(
            view.source,
            ModuleSource::Oci {
                last_good_digest: Some(_),
                ..
            }
        ) {
            actions.push(ModuleDetailAction::Rollback);
        }
        actions.push(ModuleDetailAction::Remove);
        actions
    }

    pub fn set_resource_stats(&mut self, snapshot: ClusterResourceSnapshot) {
        self.resource_stats = Some(snapshot);
        if let Some(Panel::ResourceMonitor { scope, cursor }) = &mut self.panel {
            let count = monitor_entry_count(self.resource_stats.as_ref(), *scope);
            if count == 0 {
                *cursor = 0;
            } else if *cursor >= count {
                *cursor = count - 1;
            }
        }
    }

    pub fn clear_resource_stats(&mut self) {
        self.resource_stats = None;
    }

    pub(super) fn clamp_module_cursor(&mut self) {
        let count = self.filtered_modules().len();
        if count == 0 {
            self.module_cursor = 0;
            self.module_scroll.set(0);
            if self.detail_zone == DetailZone::Modules {
                self.detail_zone = if self.has_filter_bar() {
                    DetailZone::Filter
                } else if self.has_install_action() {
                    DetailZone::Install
                } else {
                    DetailZone::Node
                };
            }
        } else if self.module_cursor >= count {
            self.module_cursor = count - 1;
        }
    }

    pub(super) fn has_install_action(&self) -> bool {
        self.detail_matches_active()
    }

    pub(super) fn has_filter_bar(&self) -> bool {
        self.detail_matches_active()
            && (!self.modules.is_empty()
                || self.detail_zone == DetailZone::Filter
                || !self.filter_query.input.is_empty())
    }

    pub fn filtered_modules(&self) -> Vec<(usize, &ModuleView)> {
        let needle = self.filter_query.input.trim().to_lowercase();
        self.modules
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                if needle.is_empty() {
                    return true;
                }
                b.id.to_lowercase().contains(&needle)
            })
            .collect()
    }

    pub fn detail_matches_active(&self) -> bool {
        (self.detail_is_local && self.active_is_local)
            || (!self.detail_is_local && self.detail_url == self.active_url)
    }

    pub(super) fn is_auth_error_message(message: &str) -> bool {
        let lower = message.to_ascii_lowercase();
        lower.contains("auth")
            || lower.contains("forbidden")
            || lower.contains("401")
            || lower.contains("403")
    }

    pub fn detail_auth_failed(&self) -> bool {
        if self.detail_matches_active() {
            matches!(
                &self.conn_state,
                ConnectionState::Error { message } if Self::is_auth_error_message(message)
            )
        } else {
            matches!(
                self.probe_cache.get(&self.detail_url),
                Some(CentralProbeStatus::AuthRequired)
            )
        }
    }

    pub(super) fn detail_settings_actions(&self) -> Vec<SettingsAction> {
        if self.detail_is_local {
            return Vec::new();
        }
        let mut actions = Vec::new();
        if self.detail_auth_failed() {
            actions.push(SettingsAction::Auth);
        }
        actions.push(SettingsAction::Forget);
        actions
    }

    pub(super) fn has_detail_settings(&self) -> bool {
        !self.detail_settings_actions().is_empty()
    }

    pub fn begin_busy(&mut self, label: impl Into<String>) {
        self.busy = Some(label.into());
        self.notice = None;
    }

    pub fn finish_ok(&mut self, msg: impl Into<String>) {
        self.busy = None;
        self.panel = None;
        self.notice = Some((false, msg.into()));
    }

    pub fn finish_err(&mut self, msg: impl Into<String>) {
        self.busy = None;
        self.notice = Some((true, msg.into()));
    }

    pub fn prompt_secret(&mut self, url: String, error: Option<String>) {
        self.busy = None;
        self.sub_view = CentralSubView::Detail;
        self.detail_is_local = url == self.local_url;
        self.detail_url = url.clone();
        self.probe_cache
            .insert(url.clone(), CentralProbeStatus::AuthRequired);
        self.panel = Some(Panel::AuthSecret {
            url,
            secret_editor: Editor::new(),
            error,
        });
    }

    pub fn apply_remote_preview(
        &mut self,
        spec: String,
        preview: ride_kernel::module::RemoteModulePreview,
    ) {
        self.busy = None;
        self.notice = Some((
            false,
            format!("{} v{} 需要权限审批", preview.id, preview.version),
        ));
        let items = collect_pending_items(&preview.permissions);
        let count = items.len();
        self.panel = Some(Panel::Approve {
            module: preview.id,
            version: preview.version,
            checked: vec![true; count],
            pending: items,
            cursor: 0,
            remote_spec: Some(spec),
            download_info: Some((preview.missing_layer_bytes, preview.total_layer_bytes)),
            error: None,
        });
    }

    pub fn apply_report(&mut self, report: ModuleReport) {
        self.busy = None;
        if !(self.sub_view == CentralSubView::Module && self.detail_module_id == report.id)
            && let Some(pos) = self
                .filtered_modules()
                .iter()
                .position(|(_, b)| b.id == report.id)
        {
            self.module_cursor = pos;
            self.detail_zone = DetailZone::Modules;
        }
        let items = collect_pending_items(&report.pending);
        if !items.is_empty() {
            let names: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
            self.notice = Some((true, format!("{} 待审批：{}", report.id, names.join("、"))));
            self.panel = Some(Panel::Approve {
                module: report.id,
                version: report.version,
                checked: vec![true; items.len()],
                pending: items,
                cursor: 0,
                remote_spec: None,
                download_info: None,
                error: None,
            });
            return;
        }
        self.panel = None;
        if let Some(err) = report.last_error {
            self.notice = Some((
                true,
                format!("{} v{} 运行异常：{err}", report.id, report.version),
            ));
            return;
        }
        let status = if report.warnings.iter().any(|w| w == "already up to date") {
            "已是最新版本"
        } else if report.enabled {
            "已启用"
        } else {
            "已安装（未启用）"
        };
        self.notice = Some((
            false,
            format!("{} v{}：{status}", report.id, report.version),
        ));
    }

    pub fn paste(&mut self, text: &str) {
        if let Some(panel) = &mut self.panel {
            paste_into_panel(panel, text);
            return;
        }
        if self.detail_zone == DetailZone::Filter {
            let clean: String = text
                .trim()
                .chars()
                .filter(|c| !matches!(c, '\n' | '\r'))
                .collect();
            self.filter_query.insert(&clean);
            self.module_cursor = 0;
            self.module_scroll.set(0);
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent, connection_ready: bool) -> CentralAction {
        if let Some(panel) = &mut self.panel {
            let outcome = handle_panel_key(panel, key);
            if let Panel::ResourceMonitor { scope, cursor } = panel {
                let count = monitor_entry_count(self.resource_stats.as_ref(), *scope);
                if count == 0 {
                    *cursor = 0;
                } else if *cursor >= count {
                    *cursor = count - 1;
                }
            }
            return self.handle_panel_outcome(outcome);
        }

        if self.busy.is_some() {
            if matches!(key.code, KeyCode::Esc | KeyCode::Backspace) {
                match self.sub_view {
                    CentralSubView::Detail => self.sub_view = CentralSubView::List,
                    CentralSubView::Module => self.sub_view = CentralSubView::Detail,
                    CentralSubView::List => {}
                }
                self.busy = None;
                self.notice = None;
            }
            return CentralAction::None;
        }

        match self.sub_view {
            CentralSubView::List => self.handle_list_key(key),
            CentralSubView::Detail => self.handle_detail_key(key, connection_ready),
            CentralSubView::Module => self.handle_module_detail_key(key, connection_ready),
        }
    }

    pub(super) fn open_add_central_panel(&mut self) {
        self.panel = Some(Panel::AddCentral {
            url_editor: Editor::new(),
            secret_editor: Editor::new(),
            focus_secret: false,
            error: None,
        });
    }

    pub(super) fn open_settings_panel(&mut self) {
        self.panel = Some(Panel::Settings {
            home: self.home_path.clone(),
            log_path: self.log_path.clone(),
            default_port: ride_kernel::DEFAULT_PORT,
        });
    }

    pub(super) fn open_resource_monitor_panel(&mut self) {
        self.panel = Some(Panel::ResourceMonitor {
            scope: ResourceScopeFilter::All,
            cursor: 0,
        });
    }
    pub fn render(&self, frame: &mut Frame, area: Rect, theme: &SurfaceTheme) {
        match self.sub_view {
            CentralSubView::List => render_list_page(self, frame, area, theme),
            CentralSubView::Detail => render_detail_page(self, frame, area, theme),
            CentralSubView::Module => render_module_page(self, frame, area, theme),
        }
    }
}
