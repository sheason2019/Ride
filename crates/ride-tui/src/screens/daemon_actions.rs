//! Key handling & action dispatch for Layer 1 [`super::DaemonScreen`].

use std::collections::BTreeMap;

use crate::engine::widgets::editor::Editor;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ride_kernel::bundle::{BundleSource, BundleView};

use super::daemon::{DaemonAction, DaemonScreen, DaemonSubView, DetailZone};
use super::daemon_forms::{Panel, PanelOutcome, edit_line, flatten_pending};

impl DaemonScreen {
    pub(super) fn handle_panel_outcome(&mut self, outcome: PanelOutcome) -> DaemonAction {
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
                self.detail_zone = DetailZone::Node;
                self.zone_action_idx = 0;
                self.bundle_cursor = 0;
                self.begin_busy(format!("正在连接 {url}…"));
                DaemonAction::AddDaemon { url, secret }
            }
            PanelOutcome::Connect { url, secret } => {
                self.panel = None;
                self.detail_is_local = url == self.local_url;
                self.detail_url = url.clone();
                self.begin_busy(format!("正在连接 {url}…"));
                DaemonAction::Connect { url, secret }
            }
            PanelOutcome::Install(spec) => {
                self.panel = None;
                self.begin_busy(format!("正在安装 {spec}…"));
                DaemonAction::Install(spec)
            }
            PanelOutcome::Approve {
                bundle,
                mut approve,
                remote_spec,
                single_module,
            } => {
                self.panel = None;
                if let Some(module) = single_module {
                    let perms = approve.remove(&module).unwrap_or_default();
                    self.begin_busy(format!("正在审批并启用 {bundle}/{module}…"));
                    DaemonAction::SetModuleEnabled {
                        bundle,
                        module,
                        enabled: true,
                        approve: perms,
                    }
                } else if let Some(spec) = remote_spec {
                    self.begin_busy(format!("正在下载并安装 {bundle}…"));
                    DaemonAction::InstallApproved { spec, approve }
                } else {
                    self.begin_busy(format!("正在审批 {bundle}…"));
                    DaemonAction::Enable { bundle, approve }
                }
            }
            PanelOutcome::ToggleModule {
                bundle,
                module,
                enabled,
            } => {
                self.panel = None;
                let verb = if enabled { "启用" } else { "停用" };
                self.begin_busy(format!("正在{verb} {bundle}/{module}…"));
                DaemonAction::SetModuleEnabled {
                    bundle,
                    module,
                    enabled,
                    approve: Vec::new(),
                }
            }
            PanelOutcome::OpenModuleApprove {
                bundle,
                version,
                module,
                pending,
            } => {
                let items: Vec<(String, ride_kernel::DangerousPermission)> =
                    pending.into_iter().map(|p| (module.clone(), p)).collect();
                let count = items.len();
                self.panel = Some(Panel::Approve {
                    bundle,
                    version,
                    checked: vec![true; count],
                    pending: items,
                    cursor: 0,
                    remote_spec: None,
                    download_info: None,
                    single_module: Some(module),
                    error: None,
                });
                DaemonAction::None
            }
            PanelOutcome::Disable(bundle) => {
                self.panel = None;
                self.begin_busy(format!("正在停用 {bundle}…"));
                DaemonAction::Disable(bundle)
            }
            PanelOutcome::Remove { bundle, purge } => {
                self.panel = None;
                self.begin_busy(format!("正在卸载 {bundle}…"));
                DaemonAction::Remove { bundle, purge }
            }
        }
    }

    pub(super) fn handle_list_key(&mut self, key: KeyEvent) -> DaemonAction {
        let total = self.saved_daemons.len() + 1;
        match key.code {
            KeyCode::Char('q' | 'Q') => DaemonAction::Quit,
            KeyCode::Char('?') => {
                self.open_help_panel();
                DaemonAction::None
            }
            KeyCode::Tab | KeyCode::BackTab => {
                self.list_add_focused = !self.list_add_focused;
                DaemonAction::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.list_add_focused = false;
                self.list_cursor = if self.list_cursor == 0 {
                    total - 1
                } else {
                    self.list_cursor - 1
                };
                DaemonAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.list_add_focused = false;
                self.list_cursor = (self.list_cursor + 1) % total;
                DaemonAction::None
            }
            KeyCode::Char('a' | 'A' | 'n' | 'N') => {
                self.open_add_daemon_panel();
                DaemonAction::None
            }
            KeyCode::Char('s' | 'S') => {
                self.open_settings_panel();
                DaemonAction::None
            }
            KeyCode::Char('r' | 'R') => {
                let targets = self.probe_targets();
                if targets.is_empty() {
                    self.notice = Some((false, "已探测全部节点".to_string()));
                    DaemonAction::None
                } else {
                    self.notice = Some((false, "正在探测节点状态…".to_string()));
                    DaemonAction::ProbeDaemons(targets)
                }
            }
            KeyCode::Char('d' | 'D' | 'x' | 'X') => self.forget_selected_list_daemon(),
            KeyCode::Enter => {
                if self.list_add_focused {
                    self.open_add_daemon_panel();
                    return DaemonAction::None;
                }
                self.enter_selected_list_daemon()
            }
            _ => DaemonAction::None,
        }
    }

    fn forget_selected_list_daemon(&mut self) -> DaemonAction {
        if self.list_add_focused || self.list_cursor == 0 {
            self.notice = Some((false, "本机节点不可移除".to_string()));
            return DaemonAction::None;
        }
        if let Some(saved) = self.saved_daemons.get(self.list_cursor - 1) {
            let url = saved.url.clone();
            self.notice = Some((false, format!("已遗忘 {url}")));
            return DaemonAction::ForgetDaemon(url);
        }
        DaemonAction::None
    }

    fn enter_selected_list_daemon(&mut self) -> DaemonAction {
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
        self.detail_zone = DetailZone::Node;
        self.zone_action_idx = 0;
        self.bundle_cursor = 0;
        self.bundle_scroll.set(0);
        self.filter_active = false;
        self.filter_query.clear();
        self.notice = None;
        DaemonAction::SelectDaemon { url, is_local }
    }

    pub(super) fn handle_detail_key(
        &mut self,
        key: KeyEvent,
        connection_ready: bool,
    ) -> DaemonAction {
        if self.filter_active {
            return self.handle_filter_key(key);
        }

        let ready = connection_ready && self.detail_matches_active();
        match key.code {
            KeyCode::Esc | KeyCode::Backspace => {
                if !self.filter_query.input.is_empty() {
                    self.filter_query.clear();
                    self.bundle_cursor = 0;
                    self.bundle_scroll.set(0);
                    return DaemonAction::None;
                }
                self.sub_view = DaemonSubView::List;
                self.notice = None;
                DaemonAction::None
            }
            KeyCode::Char('q' | 'Q') => DaemonAction::Quit,
            KeyCode::Char('?') => {
                self.open_help_panel();
                DaemonAction::None
            }
            KeyCode::Char('s' | 'S') => {
                self.open_settings_panel();
                DaemonAction::None
            }
            KeyCode::Char('w' | 'W') if ready && self.has_available_routes => {
                DaemonAction::EnterWorkspace
            }
            KeyCode::Char('/') if self.detail_matches_active() => {
                self.detail_zone = DetailZone::Bundles;
                self.filter_active = true;
                DaemonAction::None
            }
            KeyCode::Char('e' | 'E') => self.open_connect_url_panel(),
            KeyCode::Char('t' | 'T') => self.open_auth_secret_panel(),
            KeyCode::Char('r' | 'R') => self.trigger_refresh_or_reconnect(ready),
            KeyCode::Char('i' | 'I') => self.open_install_panel(),
            KeyCode::Char('c' | 'C') => self.trigger_enter_or_reconnect(ready),
            _ => match self.detail_zone {
                DetailZone::Node => self.handle_node_zone_key(key, ready),
                DetailZone::Bundles => self.handle_bundles_zone_key(key, ready),
            },
        }
    }

    fn handle_filter_key(&mut self, key: KeyEvent) -> DaemonAction {
        match key.code {
            KeyCode::Esc => {
                self.filter_active = false;
                self.filter_query.clear();
                self.bundle_cursor = 0;
                self.bundle_scroll.set(0);
                self.clamp_bundle_cursor();
                DaemonAction::None
            }
            KeyCode::Enter => {
                self.filter_active = false;
                self.clamp_bundle_cursor();
                DaemonAction::None
            }
            _ => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('u') {
                    self.filter_query.clear();
                } else {
                    edit_line(&mut self.filter_query, key);
                }
                self.bundle_cursor = 0;
                self.bundle_scroll.set(0);
                DaemonAction::None
            }
        }
    }

    fn handle_node_zone_key(&mut self, key: KeyEvent, ready: bool) -> DaemonAction {
        let action_count = if self.detail_is_local { 4 } else { 5 };
        match key.code {
            KeyCode::Left | KeyCode::Char('h') => {
                self.zone_action_idx = if self.zone_action_idx == 0 {
                    action_count - 1
                } else {
                    self.zone_action_idx - 1
                };
                DaemonAction::None
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.zone_action_idx = (self.zone_action_idx + 1) % action_count;
                DaemonAction::None
            }
            KeyCode::Down | KeyCode::Tab => {
                if self.detail_matches_active() && !self.filtered_bundles().is_empty() {
                    self.detail_zone = DetailZone::Bundles;
                }
                DaemonAction::None
            }
            KeyCode::Enter => match self.zone_action_idx {
                0 => self.trigger_enter_or_reconnect(ready),
                1 => self.trigger_refresh_or_reconnect(ready),
                2 => self.open_auth_secret_panel(),
                3 => self.open_connect_url_panel(),
                4 if !self.detail_is_local => self.forget_detail_daemon(),
                _ => DaemonAction::None,
            },
            KeyCode::Char('x' | 'X') if !self.detail_is_local => self.forget_detail_daemon(),
            _ => DaemonAction::None,
        }
    }

    fn handle_bundles_zone_key(&mut self, key: KeyEvent, _ready: bool) -> DaemonAction {
        let count = self.filtered_bundles().len();
        if count == 0 {
            if matches!(key.code, KeyCode::Up | KeyCode::Tab | KeyCode::BackTab) {
                self.detail_zone = DetailZone::Node;
            }
            return DaemonAction::None;
        }
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => {
                self.detail_zone = DetailZone::Node;
                DaemonAction::None
            }
            KeyCode::Up => {
                if self.bundle_cursor == 0 {
                    self.detail_zone = DetailZone::Node;
                } else {
                    self.bundle_cursor -= 1;
                }
                DaemonAction::None
            }
            KeyCode::Char('k') => {
                if self.bundle_cursor > 0 {
                    self.bundle_cursor -= 1;
                }
                DaemonAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.bundle_cursor + 1 < count {
                    self.bundle_cursor += 1;
                }
                DaemonAction::None
            }
            KeyCode::Enter => self.inspect_or_approve_selected(),
            KeyCode::Char('v' | 'V') => self.open_inspect_panel(),
            KeyCode::Char(' ') => self.toggle_selected_bundle(),
            KeyCode::Char('p' | 'P' | 'a' | 'A') => self.open_approve(),
            KeyCode::Char('u' | 'U') => self.start_upgrade(),
            KeyCode::Char('b' | 'B') => self.start_rollback(),
            KeyCode::Char('d' | 'D' | 'x' | 'X') => self.open_remove(),
            _ => DaemonAction::None,
        }
    }

    fn selected_bundle(&self) -> Option<&BundleView> {
        self.filtered_bundles()
            .get(self.bundle_cursor)
            .map(|(_, view)| *view)
    }

    fn inspect_or_approve_selected(&mut self) -> DaemonAction {
        let Some(view) = self.selected_bundle().cloned() else {
            return DaemonAction::None;
        };
        if !view.pending_modules.is_empty() && !view.enabled {
            return self.open_approve();
        }
        self.open_inspect_panel()
    }

    fn open_inspect_panel(&mut self) -> DaemonAction {
        let Some(view) = self.selected_bundle().cloned() else {
            return DaemonAction::None;
        };
        let tui_count = self
            .tui_counts_by_bundle
            .get(&view.name)
            .copied()
            .unwrap_or(0);
        self.panel = Some(Panel::BundleInspect {
            view,
            tui_count,
            cursor: 0,
        });
        DaemonAction::None
    }

    fn toggle_selected_bundle(&mut self) -> DaemonAction {
        let Some(view) = self.selected_bundle().cloned() else {
            return DaemonAction::None;
        };
        if !view.pending_modules.is_empty() && !view.enabled {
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
                self.begin_busy(format!("正在停用 {}…", view.name));
                DaemonAction::Disable(view.name)
            }
        } else {
            self.begin_busy(format!("正在启用 {}…", view.name));
            DaemonAction::Enable {
                bundle: view.name,
                approve: BTreeMap::new(),
            }
        }
    }

    fn open_approve(&mut self) -> DaemonAction {
        let Some(view) = self.selected_bundle().cloned() else {
            return DaemonAction::None;
        };
        if view.pending_modules.is_empty() {
            self.notice = Some((false, format!("{} 无待审批权限", view.name)));
            return DaemonAction::None;
        }
        let items = flatten_pending(&view.pending_modules);
        let count = items.len();
        self.panel = Some(Panel::Approve {
            bundle: view.name,
            version: view.version,
            checked: vec![true; count],
            pending: items,
            cursor: 0,
            remote_spec: None,
            download_info: None,
            single_module: None,
            error: None,
        });
        DaemonAction::None
    }

    fn start_upgrade(&mut self) -> DaemonAction {
        let Some(view) = self.selected_bundle() else {
            return DaemonAction::None;
        };
        if matches!(view.source, BundleSource::Oci { .. }) {
            let name = view.name.clone();
            self.begin_busy(format!("正在升级 {name}…"));
            DaemonAction::Upgrade(name)
        } else {
            self.notice = Some((false, format!("{} 无远程升级源", view.name)));
            DaemonAction::None
        }
    }

    fn start_rollback(&mut self) -> DaemonAction {
        let Some(view) = self.selected_bundle() else {
            return DaemonAction::None;
        };
        if matches!(
            view.source,
            BundleSource::Oci {
                last_good_digest: Some(_),
                ..
            }
        ) {
            let name = view.name.clone();
            self.begin_busy(format!("正在回滚 {name}…"));
            DaemonAction::Rollback(name)
        } else {
            self.notice = Some((false, format!("{} 无可回滚版本", view.name)));
            DaemonAction::None
        }
    }

    fn open_remove(&mut self) -> DaemonAction {
        let Some(view) = self.selected_bundle() else {
            return DaemonAction::None;
        };
        self.panel = Some(Panel::ConfirmRemove {
            bundle: view.name.clone(),
            essential: view.essential,
            choice: 0,
        });
        DaemonAction::None
    }

    fn forget_detail_daemon(&mut self) -> DaemonAction {
        let url = self.detail_url.clone();
        self.sub_view = DaemonSubView::List;
        self.notice = Some((false, format!("已遗忘 {url}")));
        DaemonAction::ForgetDaemon(url)
    }

    fn open_connect_url_panel(&mut self) -> DaemonAction {
        let mut editor = Editor::new();
        editor.set_text(self.detail_url.clone());
        self.panel = Some(Panel::ConnectUrl {
            editor,
            error: None,
        });
        DaemonAction::None
    }

    fn open_auth_secret_panel(&mut self) -> DaemonAction {
        self.panel = Some(Panel::AuthSecret {
            url: self.detail_url.clone(),
            secret: String::new(),
            error: None,
        });
        DaemonAction::None
    }

    fn open_install_panel(&mut self) -> DaemonAction {
        self.panel = Some(Panel::Install {
            editor: Editor::new(),
            error: None,
        });
        DaemonAction::None
    }

    fn trigger_refresh_or_reconnect(&mut self, ready: bool) -> DaemonAction {
        if ready {
            self.begin_busy("正在刷新扩展包…");
            DaemonAction::RefreshBundles
        } else {
            self.begin_busy(format!("正在重连 {}…", self.detail_url));
            DaemonAction::Connect {
                url: self.detail_url.clone(),
                secret: None,
            }
        }
    }

    fn trigger_enter_or_reconnect(&mut self, ready: bool) -> DaemonAction {
        if ready && self.has_available_routes {
            DaemonAction::EnterWorkspace
        } else if ready {
            DaemonAction::None
        } else {
            self.begin_busy(format!("正在连接 {}…", self.detail_url));
            DaemonAction::Connect {
                url: self.detail_url.clone(),
                secret: None,
            }
        }
    }
}
