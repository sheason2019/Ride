//! Page 2 (Daemon Detail + Bundle actions) key handling for [`super::DaemonScreen`].

use crossterm::event::{KeyCode, KeyEvent};
use ride_kernel::bundle::{BundleSource, BundleView};
use ride_tui_widgets::editor::Editor;

use super::daemon::{DaemonAction, DaemonScreen, DaemonSubView};
use super::daemon_forms::Panel;

impl DaemonScreen {
    pub(super) fn handle_detail_key(
        &mut self,
        key: KeyEvent,
        connection_ready: bool,
    ) -> DaemonAction {
        let ready = connection_ready && self.detail_matches_active();
        let total = self.bundles.len() + 2; // CTA + bundles + "+ Install new bundle…"
        match key.code {
            KeyCode::Esc | KeyCode::Backspace => {
                self.sub_view = DaemonSubView::List;
                self.notice = None;
                DaemonAction::None
            }
            KeyCode::Char('q' | 'Q') => DaemonAction::Quit,
            KeyCode::Up | KeyCode::Char('k') => {
                self.detail_cursor = if self.detail_cursor == 0 {
                    total - 1
                } else {
                    self.detail_cursor - 1
                };
                DaemonAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.detail_cursor = (self.detail_cursor + 1) % total;
                DaemonAction::None
            }
            KeyCode::Char('c' | 'C') => {
                if ready {
                    DaemonAction::EnterWorkspace
                } else {
                    self.begin_busy(format!("reconnecting to {}…", self.detail_url));
                    DaemonAction::Connect {
                        url: self.detail_url.clone(),
                        secret: None,
                    }
                }
            }
            KeyCode::Char('e' | 'E') => {
                let mut editor = Editor::new();
                editor.set_text(self.detail_url.clone());
                self.panel = Some(Panel::ConnectUrl {
                    editor,
                    error: None,
                });
                DaemonAction::None
            }
            KeyCode::Char('t' | 'T') => {
                self.panel = Some(Panel::AuthSecret {
                    url: self.detail_url.clone(),
                    secret: String::new(),
                    error: None,
                });
                DaemonAction::None
            }
            KeyCode::Char('r' | 'R') => {
                if ready {
                    self.begin_busy("refreshing bundles…");
                    DaemonAction::RefreshBundles
                } else {
                    self.begin_busy(format!("reconnecting to {}…", self.detail_url));
                    DaemonAction::Connect {
                        url: self.detail_url.clone(),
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
            KeyCode::Enter => {
                if self.detail_cursor == 0 {
                    if ready {
                        DaemonAction::EnterWorkspace
                    } else {
                        self.begin_busy(format!("reconnecting to {}…", self.detail_url));
                        DaemonAction::Connect {
                            url: self.detail_url.clone(),
                            secret: None,
                        }
                    }
                } else {
                    self.activate_bundle_item()
                }
            }
            KeyCode::Char(' ') => self.activate_bundle_item(),
            KeyCode::Char('a' | 'A') => self.open_approve(),
            KeyCode::Char('u' | 'U') => self.start_upgrade(),
            KeyCode::Char('d' | 'D' | 'x' | 'X') => self.open_remove(),
            _ => DaemonAction::None,
        }
    }

    fn selected_bundle(&self) -> Option<&BundleView> {
        self.detail_cursor
            .checked_sub(1)
            .and_then(|idx| self.bundles.get(idx))
    }

    fn activate_bundle_item(&mut self) -> DaemonAction {
        if self.detail_cursor == self.bundles.len() + 1 {
            self.panel = Some(Panel::Install {
                editor: Editor::new(),
                error: None,
            });
            return DaemonAction::None;
        }
        let Some(view) = self.selected_bundle().cloned() else {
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
        let Some(view) = self.selected_bundle().cloned() else {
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
        let Some(view) = self.selected_bundle() else {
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
}
