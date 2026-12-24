//! Layer 1: Centered sparse two-page Central & Module management screen.
//!
//! Page 1 (`List`): Central Manager list (Local Central + saved remote nodes).
//! Page 2 (`Detail`): Node overview / Primary CTA (`Zone 1`) + Installed Modules (`Zone 2`).

use std::cell::Cell;
use std::collections::HashMap;

use crate::engine::widgets::editor::Editor;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ride_kernel::module::{ModuleReport, ModuleView};
use ride_kernel::{CentralEntry, ConnectionState, ModuleSyncState};

use super::central_detail_view::render_detail_page;
use super::central_forms::{Panel, collect_pending_items, handle_panel_key, paste_into_panel};
use super::central_list_view::render_list_page;
use crate::engine::SurfaceTheme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CentralSubView {
    List,
    Detail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailZone {
    Node,
    Modules,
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
    RefreshModules,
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
    UpgradeFromCatalog,
    Rollback(String),
    Remove {
        module: String,
        purge: bool,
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
    pub(super) zone_action_idx: usize,
    pub(super) module_cursor: usize,
    pub(super) module_scroll: Cell<usize>,
    pub(super) filter_active: bool,
    pub(super) filter_query: Editor,
    pub(super) conn_state: ConnectionState,
    pub(super) sync_state: ModuleSyncState,
    pub(super) tui_module_count: usize,
    pub(super) has_available_routes: bool,
    pub(super) tui_counts_by_module: HashMap<String, usize>,
    pub(super) modules: Vec<ModuleView>,
    pub(super) panel: Option<Panel>,
    pub(super) busy: Option<String>,
    pub(super) notice: Option<(bool, String)>,
    pub(super) home_path: String,
    pub(super) log_path: String,
}

impl Default for CentralScreen {
    fn default() -> Self {
        let local_url = ride_kernel::local_url(ride_kernel::DEFAULT_PORT);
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
            zone_action_idx: 0,
            module_cursor: 0,
            module_scroll: Cell::new(0),
            filter_active: false,
            filter_query: Editor::new(),
            conn_state: ConnectionState::Disconnected,
            sync_state: ModuleSyncState::Connecting,
            tui_module_count: 0,
            has_available_routes: false,
            tui_counts_by_module: HashMap::new(),
            modules: Vec::new(),
            panel: None,
            busy: None,
            notice: None,
            home_path: String::new(),
            log_path: String::new(),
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
            self.zone_action_idx = 0;
            self.module_cursor = 0;
            self.module_scroll.set(0);
            self.filter_active = false;
            self.filter_query.clear();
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
        tui_counts_by_module: HashMap<String, usize>,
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
        self.tui_counts_by_module = tui_counts_by_module;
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
    }

    pub(super) fn clamp_module_cursor(&mut self) {
        let count = self.filtered_modules().len();
        if count == 0 {
            self.module_cursor = 0;
            self.module_scroll.set(0);
            if self.detail_zone == DetailZone::Modules && !self.filter_active {
                self.detail_zone = DetailZone::Node;
            }
        } else if self.module_cursor >= count {
            self.module_cursor = count - 1;
        }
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
                    || b.provides
                        .iter()
                        .any(|p| p.to_lowercase().contains(&needle))
            })
            .collect()
    }

    pub fn detail_matches_active(&self) -> bool {
        (self.detail_is_local && self.active_is_local)
            || (!self.detail_is_local && self.detail_url == self.active_url)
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
        self.detail_is_local = false;
        self.detail_url = url.clone();
        self.panel = Some(Panel::AuthSecret {
            url,
            secret: String::new(),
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
        if let Some(pos) = self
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
        if self.filter_active {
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
            return self.handle_panel_outcome(outcome);
        }

        if self.busy.is_some() {
            if matches!(key.code, KeyCode::Esc | KeyCode::Backspace) {
                if self.sub_view == CentralSubView::Detail {
                    self.sub_view = CentralSubView::List;
                }
                self.busy = None;
                self.notice = None;
            }
            return CentralAction::None;
        }

        match self.sub_view {
            CentralSubView::List => self.handle_list_key(key),
            CentralSubView::Detail => self.handle_detail_key(key, connection_ready),
        }
    }

    pub(super) fn open_add_central_panel(&mut self) {
        self.panel = Some(Panel::AddCentral {
            url_editor: Editor::new(),
            secret: String::new(),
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

    pub(super) fn open_help_panel(&mut self) {
        self.panel = Some(Panel::Help);
    }

    pub fn render(&self, frame: &mut Frame, area: Rect, theme: &SurfaceTheme) {
        match self.sub_view {
            CentralSubView::List => render_list_page(self, frame, area, theme),
            CentralSubView::Detail => render_detail_page(self, frame, area, theme),
        }
    }
}
