//! Layer 1: Standalone full-screen Daemon & Bundle management screen.
//!
//! Shown exclusively when `!connection_ready || daemon_page_open`. Completely
//! bundle-agnostic: relies only on `ConnectionState` and `Client::bundles_*`.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ride_client::{BundleSyncState, ConnectionState};
use ride_kernel::bundle::{BundleReport, BundleSource, BundleView, permission_name};
use ride_tui_widgets::editor::Editor;
use ride_tui_widgets::text::truncate_to_display_width;
use ride_tui_widgets::theme::{
    BG, BORDER_FG, CODE_FG, ERROR_FG, MUTED_FG, RIDE_ORANGE, TOOL_WARN_FG,
};

use super::daemon_forms::{
    Panel, PanelOutcome, handle_panel_key, paste_into_panel, render_bundle_list, render_panel,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonAction {
    None,
    LeaveToWorkspace,
    Quit,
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
    url: String,
    conn_state: ConnectionState,
    sync_state: BundleSyncState,
    tui_module_count: usize,
    bundles: Vec<BundleView>,
    selected: usize,
    panel: Option<Panel>,
    busy: Option<String>,
    notice: Option<(bool, String)>,
}

impl Default for DaemonScreen {
    fn default() -> Self {
        Self {
            url: ride_kernel::local_url(ride_kernel::DEFAULT_PORT),
            conn_state: ConnectionState::Disconnected,
            sync_state: BundleSyncState::Connecting,
            tui_module_count: 0,
            bundles: Vec::new(),
            selected: 0,
            panel: None,
            busy: None,
            notice: None,
        }
    }
}

impl DaemonScreen {
    pub fn set_connection(
        &mut self,
        url: impl Into<String>,
        conn_state: ConnectionState,
        sync_state: BundleSyncState,
        tui_module_count: usize,
    ) {
        self.url = url.into();
        self.conn_state = conn_state;
        self.sync_state = sync_state;
        self.tui_module_count = tui_module_count;
    }

    pub fn set_bundles(&mut self, bundles: Vec<BundleView>) {
        self.bundles = bundles;
        let max_idx = self.bundles.len();
        if self.selected > max_idx {
            self.selected = max_idx;
        }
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
        self.panel = Some(Panel::AuthSecret {
            url,
            secret: String::new(),
            error,
        });
    }

    pub fn apply_report(&mut self, report: BundleReport) {
        self.busy = None;
        if let Some(pos) = self.bundles.iter().position(|b| b.name == report.name) {
            self.selected = pos;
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
            match handle_panel_key(panel, key) {
                PanelOutcome::Stay => return DaemonAction::None,
                PanelOutcome::Close => {
                    self.panel = None;
                    return DaemonAction::None;
                }
                PanelOutcome::Connect { url, secret } => {
                    self.panel = None;
                    self.begin_busy(format!("connecting to {url}…"));
                    return DaemonAction::Connect { url, secret };
                }
                PanelOutcome::Install(spec) => {
                    self.panel = None;
                    self.begin_busy(format!("installing {spec}…"));
                    return DaemonAction::Install(spec);
                }
                PanelOutcome::Approve { bundle, perms } => {
                    self.panel = None;
                    self.begin_busy(format!("approving {bundle}…"));
                    return DaemonAction::Enable {
                        bundle,
                        approve: perms,
                    };
                }
                PanelOutcome::Disable(bundle) => {
                    self.panel = None;
                    self.begin_busy(format!("disabling {bundle}…"));
                    return DaemonAction::Disable(bundle);
                }
                PanelOutcome::Remove { bundle, purge } => {
                    self.panel = None;
                    self.begin_busy(format!("removing {bundle}…"));
                    return DaemonAction::Remove { bundle, purge };
                }
            }
        }

        if self.busy.is_some() {
            return if key.code == KeyCode::Esc && connection_ready {
                DaemonAction::LeaveToWorkspace
            } else {
                DaemonAction::None
            };
        }

        self.handle_list_key(key, connection_ready)
    }

    fn handle_list_key(&mut self, key: KeyEvent, connection_ready: bool) -> DaemonAction {
        let total = self.bundles.len() + 1;
        match key.code {
            KeyCode::Esc if connection_ready => DaemonAction::LeaveToWorkspace,
            KeyCode::Char('q' | 'Q') => DaemonAction::Quit,
            KeyCode::Up => {
                self.selected = if self.selected == 0 {
                    total - 1
                } else {
                    self.selected - 1
                };
                DaemonAction::None
            }
            KeyCode::Down => {
                self.selected = (self.selected + 1) % total;
                DaemonAction::None
            }
            KeyCode::Char('c' | 'C') => {
                let mut editor = Editor::new();
                editor.set_text(self.url.clone());
                self.panel = Some(Panel::ConnectUrl {
                    editor,
                    error: None,
                });
                DaemonAction::None
            }
            KeyCode::Char('t' | 'T') => {
                self.panel = Some(Panel::AuthSecret {
                    url: self.url.clone(),
                    secret: String::new(),
                    error: None,
                });
                DaemonAction::None
            }
            KeyCode::Char('r' | 'R') => {
                if connection_ready {
                    self.begin_busy("refreshing bundles…");
                    DaemonAction::RefreshBundles
                } else {
                    self.begin_busy(format!("reconnecting to {}…", self.url));
                    DaemonAction::Connect {
                        url: self.url.clone(),
                        secret: None,
                    }
                }
            }
            KeyCode::Char('i' | 'I') => {
                self.panel = Some(Panel::Install {
                    editor: Editor::new(),
                    error: None,
                });
                DaemonAction::None
            }
            KeyCode::Enter | KeyCode::Char(' ') => self.activate_selected(),
            KeyCode::Char('a' | 'A') => self.open_approve(),
            KeyCode::Char('u' | 'U') => self.start_upgrade(),
            KeyCode::Char('d' | 'D') => self.open_remove(),
            _ => DaemonAction::None,
        }
    }

    fn activate_selected(&mut self) -> DaemonAction {
        let Some(view) = self.bundles.get(self.selected).cloned() else {
            self.panel = Some(Panel::Install {
                editor: Editor::new(),
                error: None,
            });
            return DaemonAction::None;
        };
        if !view.pending.is_empty() {
            return self.open_approve();
        }
        if view.enabled {
            if view.essential {
                self.panel = Some(Panel::ConfirmDisable {
                    bundle: view.name,
                    confirm: false,
                });
                DaemonAction::None
            } else {
                self.begin_busy(format!("disabling {}…", view.name));
                DaemonAction::Disable(view.name)
            }
        } else {
            self.begin_busy(format!("enabling {}…", view.name));
            DaemonAction::Enable {
                bundle: view.name,
                approve: Vec::new(),
            }
        }
    }

    fn open_approve(&mut self) -> DaemonAction {
        let Some(view) = self.bundles.get(self.selected).cloned() else {
            return DaemonAction::None;
        };
        if view.pending.is_empty() {
            self.notice = Some((false, format!("{} has no pending permissions", view.name)));
            return DaemonAction::None;
        }
        self.panel = Some(Panel::Approve {
            bundle: view.name,
            version: view.version,
            checked: vec![true; view.pending.len()],
            pending: view.pending,
            cursor: 0,
            error: None,
        });
        DaemonAction::None
    }

    fn start_upgrade(&mut self) -> DaemonAction {
        let Some(view) = self.bundles.get(self.selected) else {
            return DaemonAction::None;
        };
        if matches!(view.source, BundleSource::Remote { .. }) {
            let name = view.name.clone();
            self.begin_busy(format!("upgrading {name}…"));
            DaemonAction::Upgrade(name)
        } else {
            self.notice = Some((
                false,
                format!(
                    "{} was installed locally; no remote source to upgrade",
                    view.name
                ),
            ));
            DaemonAction::None
        }
    }

    fn open_remove(&mut self) -> DaemonAction {
        let Some(view) = self.bundles.get(self.selected) else {
            return DaemonAction::None;
        };
        self.panel = Some(Panel::ConfirmRemove {
            bundle: view.name.clone(),
            essential: view.essential,
            choice: 0,
        });
        DaemonAction::None
    }

    pub fn render(&self, frame: &mut Frame, area: Rect) {
        let w = area.width.max(1) as usize;
        let panel_lines = self
            .panel
            .as_ref()
            .map(|p| render_panel(p, w))
            .unwrap_or_default();
        let notice_h = u16::from(self.notice.is_some() || self.busy.is_some());
        let panel_h = panel_lines.len() as u16;
        let header_h = 3u16.min(area.height);
        let footer_h = 1u16.min(area.height.saturating_sub(header_h));

        let [head_rect, list_rect, notice_rect, panel_rect, foot_rect] = Layout::vertical([
            Constraint::Length(header_h),
            Constraint::Fill(1),
            Constraint::Length(notice_h),
            Constraint::Length(panel_h),
            Constraint::Length(footer_h),
        ])
        .areas(area);

        self.render_header(frame, head_rect);
        render_bundle_list(&self.bundles, self.selected, frame, list_rect);
        self.render_notice(frame, notice_rect);
        if panel_h > 0 {
            frame.render_widget(
                Paragraph::new(panel_lines).style(Style::new().bg(BG)),
                panel_rect,
            );
        }
        self.render_footer(frame, foot_rect);
    }

    fn render_header(&self, frame: &mut Frame, area: Rect) {
        let w = area.width.max(1) as usize;
        let (badge, color) = match &self.conn_state {
            ConnectionState::Connected { module_count, .. } => (
                format!(
                    "● CONNECTED ({module_count} mods, {} TUI)",
                    self.tui_module_count
                ),
                CODE_FG,
            ),
            ConnectionState::Syncing => ("◐ SYNCING".to_string(), RIDE_ORANGE),
            ConnectionState::Connecting => ("○ CONNECTING".to_string(), TOOL_WARN_FG),
            ConnectionState::Disconnected => ("○ DISCONNECTED".to_string(), MUTED_FG),
            ConnectionState::Error { message } => (format!("! ERROR: {message}"), ERROR_FG),
        };
        let sync_label = match &self.sync_state {
            BundleSyncState::Downloading {
                completed,
                total,
                current,
                ..
            } => {
                format!("downloading {completed}/{total}: {current}")
            }
            BundleSyncState::Mounting {
                completed,
                total,
                current,
            } => {
                format!("mounting {completed}/{total}: {current}")
            }
            BundleSyncState::FetchingManifest => "fetching bundle manifest…".to_string(),
            BundleSyncState::Error { message } => message.clone(),
            _ => String::new(),
        };
        let lines = vec![
            Line::from(vec![
                Span::styled(
                    " Ride Daemon & Bundle Manager ",
                    Style::new().fg(RIDE_ORANGE).bold(),
                ),
                Span::styled(
                    truncate_to_display_width(&format!("│ {}", self.url), w.saturating_sub(30)),
                    Style::new().fg(MUTED_FG),
                ),
            ]),
            Line::from(Span::styled(
                truncate_to_display_width(&format!(" {badge}  {sync_label}"), w),
                Style::new().fg(color),
            )),
            Line::from(Span::styled("─".repeat(w), Style::new().fg(BORDER_FG))),
        ];
        frame.render_widget(Paragraph::new(lines).style(Style::new().bg(BG)), area);
    }

    fn render_notice(&self, frame: &mut Frame, area: Rect) {
        if area.height == 0 {
            return;
        }
        let w = area.width.max(1) as usize;
        let (msg, color) = if let Some(label) = &self.busy {
            (format!(" … {label}"), RIDE_ORANGE)
        } else if let Some((is_err, text)) = &self.notice {
            (format!(" {text}"), if *is_err { ERROR_FG } else { CODE_FG })
        } else {
            return;
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_to_display_width(&msg, w),
                Style::new().fg(color).bg(BG),
            ))),
            area,
        );
    }

    fn render_footer(&self, frame: &mut Frame, area: Rect) {
        if area.height == 0 {
            return;
        }
        let w = area.width.max(1) as usize;
        let back = if self.conn_state.is_ready() {
            "Esc workspace · "
        } else {
            ""
        };
        let hint = format!(
            " {back}c url · t auth · r refresh · i install · Enter toggle · a approve · u upgrade · d remove · q quit"
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_to_display_width(&hint, w),
                Style::new().fg(MUTED_FG).bg(BG),
            )))
            .style(Style::new().bg(BG)),
            area,
        );
    }
}
