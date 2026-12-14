//! Layer 1: Centered sparse two-page Daemon & Bundle management screen.
//!
//! Page 1 (`List`): Daemon Manager list (Local Daemon + saved remote nodes).
//! Page 2 (`Detail`): Node overview / Primary CTA (`Zone 1`) + Installed Bundles (`Zone 2`).

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ride_client::{BundleSyncState, ConnectionState};
use ride_kernel::DaemonEntry;
use ride_kernel::bundle::{BundleReport, BundleView, permission_name};
use ride_tui_widgets::editor::Editor;

use super::daemon_detail_view::render_detail_page;
use super::daemon_forms::{Panel, flatten_pending, handle_panel_key, paste_into_panel};
use super::daemon_list_view::render_list_page;
use super::kit::SurfaceTheme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonSubView {
    List,
    Detail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailZone {
    Node,
    Bundles,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonProbeStatus {
    Unknown,
    Online,
    AuthRequired,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedDaemon {
    pub url: String,
    pub has_token: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonAction {
    None,
    EnterWorkspace,
    Quit,
    SelectDaemon {
        url: String,
        is_local: bool,
    },
    AddDaemon {
        url: String,
        secret: Option<String>,
    },
    ForgetDaemon(String),
    Connect {
        url: String,
        secret: Option<String>,
    },
    ProbeDaemons(Vec<String>),
    RefreshBundles,
    Install(String),
    InstallApproved {
        spec: String,
        approve: BTreeMap<String, Vec<String>>,
    },
    Enable {
        bundle: String,
        approve: BTreeMap<String, Vec<String>>,
    },
    SetModuleEnabled {
        bundle: String,
        module: String,
        enabled: bool,
        approve: Vec<String>,
    },
    Disable(String),
    Upgrade(String),
    Rollback(String),
    Remove {
        bundle: String,
        purge: bool,
    },
}

#[derive(Debug)]
pub struct DaemonScreen {
    pub(super) sub_view: DaemonSubView,
    pub(super) local_url: String,
    pub(super) active_url: String,
    pub(super) active_is_local: bool,
    pub(super) saved_daemons: Vec<SavedDaemon>,
    pub(super) probe_cache: HashMap<String, DaemonProbeStatus>,
    pub(super) list_cursor: usize,
    pub(super) list_add_focused: bool,
    pub(super) list_scroll: Cell<usize>,
    pub(super) detail_is_local: bool,
    pub(super) detail_url: String,
    pub(super) detail_zone: DetailZone,
    pub(super) zone_action_idx: usize,
    pub(super) bundle_cursor: usize,
    pub(super) bundle_scroll: Cell<usize>,
    pub(super) filter_active: bool,
    pub(super) filter_query: Editor,
    pub(super) conn_state: ConnectionState,
    pub(super) sync_state: BundleSyncState,
    pub(super) tui_module_count: usize,
    pub(super) has_available_routes: bool,
    pub(super) tui_counts_by_bundle: HashMap<String, usize>,
    pub(super) bundles: Vec<BundleView>,
    pub(super) panel: Option<Panel>,
    pub(super) busy: Option<String>,
    pub(super) notice: Option<(bool, String)>,
    pub(super) home_path: String,
    pub(super) log_path: String,
}

impl Default for DaemonScreen {
    fn default() -> Self {
        let local_url = ride_kernel::local_url(ride_kernel::DEFAULT_PORT);
        Self {
            sub_view: DaemonSubView::List,
            local_url: local_url.clone(),
            active_url: local_url.clone(),
            active_is_local: true,
            saved_daemons: Vec::new(),
            probe_cache: HashMap::new(),
            list_cursor: 0,
            list_add_focused: false,
            list_scroll: Cell::new(0),
            detail_is_local: true,
            detail_url: local_url,
            detail_zone: DetailZone::Node,
            zone_action_idx: 0,
            bundle_cursor: 0,
            bundle_scroll: Cell::new(0),
            filter_active: false,
            filter_query: Editor::new(),
            conn_state: ConnectionState::Disconnected,
            sync_state: BundleSyncState::Connecting,
            tui_module_count: 0,
            has_available_routes: false,
            tui_counts_by_bundle: HashMap::new(),
            bundles: Vec::new(),
            panel: None,
            busy: None,
            notice: None,
            home_path: String::new(),
            log_path: String::new(),
        }
    }
}

impl DaemonScreen {
    pub fn sub_view(&self) -> DaemonSubView {
        self.sub_view
    }

    pub fn detail_zone(&self) -> DetailZone {
        self.detail_zone
    }

    pub fn open_detail(&mut self) {
        self.sub_view = DaemonSubView::Detail;
        self.detail_is_local = self.active_is_local;
        self.detail_url = self.active_url.clone();
        self.detail_zone = DetailZone::Node;
        self.zone_action_idx = 0;
        self.bundle_cursor = 0;
        self.bundle_scroll.set(0);
        self.filter_active = false;
        self.filter_query.clear();
        self.panel = None;
        self.busy = None;
        self.notice = None;
    }

    pub fn open_from_workspace(&mut self) {
        let same = self.detail_matches_active();
        self.sub_view = DaemonSubView::Detail;
        self.detail_is_local = self.active_is_local;
        self.detail_url = self.active_url.clone();
        self.panel = None;
        self.busy = None;
        self.notice = None;
        if !same {
            self.detail_zone = DetailZone::Node;
            self.zone_action_idx = 0;
            self.bundle_cursor = 0;
            self.bundle_scroll.set(0);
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
        sync_state: BundleSyncState,
        tui_module_count: usize,
        tui_counts_by_bundle: HashMap<String, usize>,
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
        self.tui_counts_by_bundle = tui_counts_by_bundle;
    }

    pub fn set_has_available_routes(&mut self, has_available_routes: bool) {
        self.has_available_routes = has_available_routes;
    }

    pub fn has_available_routes(&self) -> bool {
        self.has_available_routes
    }

    pub fn set_saved_daemons(&mut self, entries: Vec<DaemonEntry>) {
        self.saved_daemons = entries
            .into_iter()
            .filter(|e| e.url != self.local_url)
            .map(|e| SavedDaemon {
                has_token: !e.token.trim().is_empty(),
                url: e.url,
            })
            .collect();
        self.probe_cache
            .retain(|k, _| k == &self.local_url || self.saved_daemons.iter().any(|s| &s.url == k));
        let max_idx = self.saved_daemons.len();
        if self.list_cursor > max_idx {
            self.list_cursor = max_idx;
        }
    }

    pub fn set_probe_status(&mut self, url: &str, status: DaemonProbeStatus) {
        self.probe_cache.insert(url.to_string(), status);
    }

    pub fn probe_targets(&self) -> Vec<String> {
        let mut urls = Vec::new();
        if !self.active_is_local {
            urls.push(self.local_url.clone());
        }
        for saved in &self.saved_daemons {
            if self.active_is_local || self.active_url != saved.url {
                urls.push(saved.url.clone());
            }
        }
        urls
    }

    pub fn set_bundles(&mut self, bundles: Vec<BundleView>) {
        self.bundles = bundles;
        self.clamp_bundle_cursor();
    }

    pub(super) fn clamp_bundle_cursor(&mut self) {
        let count = self.filtered_bundles().len();
        if count == 0 {
            self.bundle_cursor = 0;
            self.bundle_scroll.set(0);
            if self.detail_zone == DetailZone::Bundles && !self.filter_active {
                self.detail_zone = DetailZone::Node;
            }
        } else if self.bundle_cursor >= count {
            self.bundle_cursor = count - 1;
        }
    }

    pub fn filtered_bundles(&self) -> Vec<(usize, &BundleView)> {
        let needle = self.filter_query.input.trim().to_lowercase();
        self.bundles
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                if needle.is_empty() {
                    return true;
                }
                b.name.to_lowercase().contains(&needle)
                    || b.modules.iter().any(|m| m.to_lowercase().contains(&needle))
            })
            .collect()
    }

    pub fn detail_matches_active(&self) -> bool {
        (self.detail_is_local && self.active_is_local)
            || (!self.detail_is_local && self.detail_url == self.active_url)
    }

    pub fn is_idle_without_panel(&self) -> bool {
        self.panel.is_none() && self.busy.is_none()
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
        self.sub_view = DaemonSubView::Detail;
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
        preview: ride_kernel::bundle::RemoteBundlePreview,
    ) {
        self.busy = None;
        self.notice = Some((
            false,
            format!("{} v{} 需要权限审批", preview.name, preview.version),
        ));
        let items = flatten_pending(&preview.module_permissions);
        let count = items.len();
        self.panel = Some(Panel::Approve {
            bundle: preview.name,
            version: preview.version,
            checked: vec![true; count],
            pending: items,
            cursor: 0,
            remote_spec: Some(spec),
            download_info: Some((preview.missing_layer_bytes, preview.total_layer_bytes)),
            single_module: None,
            error: None,
        });
    }

    pub fn apply_report(&mut self, report: BundleReport) {
        self.busy = None;
        if let Some(pos) = self
            .filtered_bundles()
            .iter()
            .position(|(_, b)| b.name == report.name)
        {
            self.bundle_cursor = pos;
            self.detail_zone = DetailZone::Bundles;
        }
        if !report.pending.is_empty() {
            let items = flatten_pending(&report.pending);
            let names: Vec<String> = items
                .iter()
                .map(|(m, p)| format!("{m}:{}", permission_name(*p)))
                .collect();
            self.notice = Some((
                true,
                format!("{} 待审批：{}", report.name, names.join("、")),
            ));
            self.panel = Some(Panel::Approve {
                bundle: report.name,
                version: report.version,
                checked: vec![true; items.len()],
                pending: items,
                cursor: 0,
                remote_spec: None,
                download_info: None,
                single_module: None,
                error: None,
            });
            return;
        }
        self.panel = None;
        if let Some(err) = report.last_error {
            self.notice = Some((
                true,
                format!("{} v{} 运行异常：{err}", report.name, report.version),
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
            format!("{} v{}：{status}", report.name, report.version),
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
            self.bundle_cursor = 0;
            self.bundle_scroll.set(0);
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent, connection_ready: bool) -> DaemonAction {
        if let Some(panel) = &mut self.panel {
            let outcome = handle_panel_key(panel, key);
            return self.handle_panel_outcome(outcome);
        }

        if self.busy.is_some() {
            if matches!(key.code, KeyCode::Esc | KeyCode::Backspace) {
                if self.sub_view == DaemonSubView::Detail {
                    self.sub_view = DaemonSubView::List;
                }
                self.busy = None;
                self.notice = None;
            }
            return DaemonAction::None;
        }

        match self.sub_view {
            DaemonSubView::List => self.handle_list_key(key),
            DaemonSubView::Detail => self.handle_detail_key(key, connection_ready),
        }
    }

    pub(super) fn open_add_daemon_panel(&mut self) {
        self.panel = Some(Panel::AddDaemon {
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
            DaemonSubView::List => render_list_page(self, frame, area, theme),
            DaemonSubView::Detail => render_detail_page(self, frame, area, theme),
        }
    }
}
