//! Layer 1: Centered two-step Daemon & Bundle management screen.
//!
//! Page 1 (`List`): Daemon Manager list (Local Daemon + saved remote daemons).
//! Page 2 (`Detail`): Selected Daemon status, auth, installed bundles, and Enter Workspace CTA.

use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ride_client::{BundleSyncState, ConnectionState};
use ride_kernel::DaemonEntry;
use ride_kernel::bundle::{BundleReport, BundleView, permission_name};
use ride_tui_widgets::editor::Editor;

use super::daemon_forms::{Panel, PanelOutcome, handle_panel_key, paste_into_panel};
use super::daemon_views::render_daemon_screen;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonSubView {
    List,
    Detail,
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
    RefreshBundles,
    Install(String),
    Enable {
        bundle: String,
        approve: Vec<String>,
    },
    Disable(String),
    Upgrade(String),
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
    pub(super) list_cursor: usize,
    pub(super) detail_is_local: bool,
    pub(super) detail_url: String,
    pub(super) detail_cursor: usize,
    pub(super) conn_state: ConnectionState,
    pub(super) sync_state: BundleSyncState,
    pub(super) tui_module_count: usize,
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
            list_cursor: 0,
            detail_is_local: true,
            detail_url: local_url,
            detail_cursor: 0,
            conn_state: ConnectionState::Disconnected,
            sync_state: BundleSyncState::Connecting,
            tui_module_count: 0,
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

    pub fn open_detail(&mut self) {
        self.sub_view = DaemonSubView::Detail;
        self.detail_is_local = self.active_is_local;
        self.detail_url = self.active_url.clone();
        self.detail_cursor = 0;
        self.panel = None;
        self.busy = None;
        self.notice = None;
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

    pub fn set_saved_daemons(&mut self, entries: Vec<DaemonEntry>) {
        self.saved_daemons = entries
            .into_iter()
            .filter(|e| e.url != self.local_url)
            .map(|e| SavedDaemon {
                has_token: !e.token.trim().is_empty(),
                url: e.url,
            })
            .collect();
        let max_idx = self.saved_daemons.len() + 1;
        if self.list_cursor > max_idx {
            self.list_cursor = max_idx;
        }
    }

    pub fn set_bundles(&mut self, bundles: Vec<BundleView>) {
        self.bundles = bundles;
        let max_idx = self.bundles.len() + 1;
        if self.detail_cursor > max_idx {
            self.detail_cursor = max_idx;
        }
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
        self.sub_view = DaemonSubView::Detail;
        self.detail_is_local = false;
        self.detail_url = url.clone();
        self.panel = Some(Panel::AuthSecret {
            url,
            secret: String::new(),
            error,
        });
    }

    pub fn apply_report(&mut self, report: BundleReport) {
        self.busy = None;
        if let Some(pos) = self.bundles.iter().position(|b| b.name == report.name) {
            self.detail_cursor = pos + 1;
        }
        if !report.pending.is_empty() {
            let names: Vec<&str> = report.pending.iter().map(|p| permission_name(*p)).collect();
            self.notice = Some((
                true,
                format!("{} needs approval: {}", report.name, names.join(", ")),
            ));
            self.panel = Some(Panel::Approve {
                bundle: report.name,
                version: report.version,
                checked: vec![true; report.pending.len()],
                pending: report.pending,
                cursor: 0,
                error: None,
            });
            return;
        }
        self.panel = None;
        let status = if report.warnings.iter().any(|w| w == "already up to date") {
            "already up to date"
        } else if report.enabled {
            "enabled"
        } else {
            "installed (disabled)"
        };
        self.notice = Some((
            false,
            format!("{} v{}: {status}", report.name, report.version),
        ));
    }

    pub fn paste(&mut self, text: &str) {
        if let Some(panel) = &mut self.panel {
            paste_into_panel(panel, text);
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent, connection_ready: bool) -> DaemonAction {
        if let Some(panel) = &mut self.panel {
            let outcome = handle_panel_key(panel, key);
            return self.handle_panel_outcome(outcome);
        }

        if self.busy.is_some() {
            if self.sub_view == DaemonSubView::Detail
                && matches!(key.code, KeyCode::Esc | KeyCode::Backspace)
            {
                self.sub_view = DaemonSubView::List;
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

    fn handle_panel_outcome(&mut self, outcome: PanelOutcome) -> DaemonAction {
        match outcome {
            PanelOutcome::Stay => DaemonAction::None,
            PanelOutcome::Close => {
                self.panel = None;
                DaemonAction::None
            }
            PanelOutcome::AddDaemon { url, secret } => {
                self.panel = None;
                self.sub_view = DaemonSubView::Detail;
                self.detail_is_local = false;
                self.detail_url = url.clone();
                self.detail_cursor = 0;
                self.begin_busy(format!("connecting to {url}…"));
                DaemonAction::AddDaemon { url, secret }
            }
            PanelOutcome::Connect { url, secret } => {
                self.panel = None;
                self.detail_is_local = url == self.local_url;
                self.detail_url = url.clone();
                self.begin_busy(format!("connecting to {url}…"));
                DaemonAction::Connect { url, secret }
            }
            PanelOutcome::Install(spec) => {
                self.panel = None;
                self.begin_busy(format!("installing {spec}…"));
                DaemonAction::Install(spec)
            }
            PanelOutcome::Approve { bundle, perms } => {
                self.panel = None;
                self.begin_busy(format!("approving {bundle}…"));
                DaemonAction::Enable {
                    bundle,
                    approve: perms,
                }
            }
            PanelOutcome::Disable(bundle) => {
                self.panel = None;
                self.begin_busy(format!("disabling {bundle}…"));
                DaemonAction::Disable(bundle)
            }
            PanelOutcome::Remove { bundle, purge } => {
                self.panel = None;
                self.begin_busy(format!("removing {bundle}…"));
                DaemonAction::Remove { bundle, purge }
            }
        }
    }

    fn handle_list_key(&mut self, key: KeyEvent) -> DaemonAction {
        let total = self.saved_daemons.len() + 2; // Local + saved + "+ Add remote daemon…"
        match key.code {
            KeyCode::Char('q' | 'Q') => DaemonAction::Quit,
            KeyCode::Up | KeyCode::Char('k') => {
                self.list_cursor = if self.list_cursor == 0 {
                    total - 1
                } else {
                    self.list_cursor - 1
                };
                DaemonAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.list_cursor = (self.list_cursor + 1) % total;
                DaemonAction::None
            }
            KeyCode::Char('a' | 'A' | 'n' | 'N') => {
                self.open_add_daemon_panel();
                DaemonAction::None
            }
            KeyCode::Char('s' | 'S') => {
                self.panel = Some(Panel::Settings {
                    home: self.home_path.clone(),
                    log_path: self.log_path.clone(),
                    default_port: ride_kernel::DEFAULT_PORT,
                });
                DaemonAction::None
            }
            KeyCode::Char('d' | 'D' | 'x' | 'X') => {
                if self.list_cursor == 0 {
                    self.notice = Some((false, "local daemon cannot be removed".to_string()));
                    DaemonAction::None
                } else if let Some(saved) = self.saved_daemons.get(self.list_cursor - 1) {
                    let url = saved.url.clone();
                    self.notice = Some((false, format!("removed {url}")));
                    DaemonAction::ForgetDaemon(url)
                } else {
                    DaemonAction::None
                }
            }
            KeyCode::Enter => {
                if self.list_cursor == total - 1 {
                    self.open_add_daemon_panel();
                    return DaemonAction::None;
                }
                let is_local = self.list_cursor == 0;
                let url = if is_local {
                    self.local_url.clone()
                } else if let Some(saved) = self.saved_daemons.get(self.list_cursor - 1) {
                    saved.url.clone()
                } else {
                    return DaemonAction::None;
                };
                self.sub_view = DaemonSubView::Detail;
                self.detail_is_local = is_local;
                self.detail_url = url.clone();
                self.detail_cursor = 0;
                self.notice = None;
                DaemonAction::SelectDaemon { url, is_local }
            }
            _ => DaemonAction::None,
        }
    }

    fn open_add_daemon_panel(&mut self) {
        self.panel = Some(Panel::AddDaemon {
            url_editor: Editor::new(),
            secret: String::new(),
            focus_secret: false,
            error: None,
        });
    }

    pub fn render(&self, frame: &mut Frame, area: Rect) {
        render_daemon_screen(self, frame, area);
    }
}
