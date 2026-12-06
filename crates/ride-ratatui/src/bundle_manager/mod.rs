//! The full-screen code-bundle manager: what is installed, what runs, what one
//! key does about it.
//!
//! It draws from one source — the `BundleView` listing the daemon broadcasts —
//! and it asks for nothing itself: every action is an [`Outcome`], which
//! `bundle_manager::actions` turns into a call on the client. That keeps the
//! component free of the socket, the session, and the app, the same way every
//! other picker here is.

use std::cell::Cell;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use ride_kernel::bundle::{BundleReport, BundleSource, BundleView, permission_name};

use crate::focus::{AppMode, BundleAction, Outcome};
use crate::framed_list::{FramedList, Item};
use crate::text::truncate_to_display_width;
use crate::theme::{BG, CODE_FG, ERROR_FG};

use forms::{
    ApproveForm, ApproveKey, DisableCoreForm, DisableKey, InstallForm, InstallKey, RemoveConfirm,
    RemoveKey,
};

pub mod actions;
mod bundle_row;
mod forms;

/// The engine's bundle name: the one a user is asked twice about, because
/// switching it off leaves the daemon with no engine until it is back on.
/// Which inline panel, if any, holds the keys below the list.
#[derive(Default)]
enum Subview {
    #[default]
    None,
    Install(InstallForm),
    Approve(ApproveForm),
    Remove(RemoveConfirm),
    DisableCore(DisableCoreForm),
}

impl Subview {
    fn lines(&self, width: usize) -> Vec<Line<'static>> {
        match self {
            Self::None => Vec::new(),
            Self::Install(form) => form.lines(width),
            Self::Approve(form) => form.lines(width),
            Self::Remove(form) => form.lines(width),
            Self::DisableCore(form) => form.lines(width),
        }
    }
}

/// The installed bundles as the daemon reports them, and everything one key
/// can do from this screen.
#[derive(Default)]
pub struct BundleManager {
    bundles: Vec<BundleView>,
    /// The row selected: a bundle's index, or `bundles.len()` for the trailing
    /// install row.
    selected: usize,
    /// A bundle the selection waits for: the reply to an install names it
    /// before the daemon's `Changed` broadcast carries it, so the listing that
    /// finally contains it is where the selection lands.
    pending_select: Option<String>,
    busy: Option<String>,
    /// A success or failure banner: `(is_error, text)`.
    notice: Option<(bool, String)>,
    subview: Subview,
    top: Cell<usize>,
    bootstrap: bool,
}

impl BundleManager {
    /// Entering the page: no panel, no stale banner, and the listing kept from
    /// the stream so the screen is never briefly empty.
    pub fn open(&mut self) {
        self.subview = Subview::None;
        self.notice = None;
        self.busy = None;
        self.pending_select = None;
        self.bootstrap = false;
    }

    /// Cold-start onboarding when no client engine bundle is mounted yet.
    pub fn open_bootstrap(&mut self) {
        self.open();
        self.bootstrap = true;
        self.subview = Subview::Install(InstallForm::new());
        self.notice = Some((
            false,
            "no engine bundle installed — enter a GitHub repo (owner/repo), URL, or .zip path"
                .into(),
        ));
    }

    pub fn in_bootstrap(&self) -> bool {
        self.bootstrap
    }

    pub fn leave(&mut self) {
        self.subview = Subview::None;
        self.bootstrap = false;
    }

    /// The daemon's latest listing. The selection stays in range as bundles
    /// come and go, and lands on a bundle an install just named once the
    /// broadcast that carries it arrives.
    pub fn sync(&mut self, bundles: &[BundleView]) {
        self.bundles = bundles.to_vec();
        self.selected = self.selected.min(self.bundles.len());
        let landing = self
            .pending_select
            .as_ref()
            .and_then(|name| self.bundles.iter().position(|view| &view.name == name));
        if let Some(at) = landing {
            self.selected = at;
            self.pending_select = None;
        }
    }

    /// A listing came back from a `List` request, not from a broadcast: it is
    /// also what ends the "loading" label.
    pub fn apply_listed(&mut self, bundles: &[BundleView]) {
        self.sync(bundles);
        if self
            .busy
            .as_deref()
            .is_some_and(|label| label.starts_with("loading"))
        {
            self.busy = None;
        }
    }

    pub fn paste(&mut self, text: &str) {
        if let Subview::Install(form) = &mut self.subview {
            form.paste(text);
        }
    }

    pub fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    /// An install, enable, or disable came back. What is still pending opens
    /// the approval panel: the bundle is on disk and off, and one Enter after
    /// reading is the whole of what a person has to do about it.
    pub fn apply_report(&mut self, report: BundleReport) {
        self.busy = None;
        self.select_name(&report.name);
        self.pending_select = Some(report.name.clone());
        if let Some(form) = ApproveForm::for_report(&report) {
            self.notice = Some((
                true,
                format!(
                    "{} installed; {} must be approved before it can run",
                    report.name,
                    names(&report.pending)
                ),
            ));
            self.subview = Subview::Approve(form);
        } else {
            let status_text = if report.warnings.iter().any(|w| w == "already up to date") {
                "is already up to date"
            } else if report.enabled {
                "is running"
            } else {
                "is installed and off"
            };
            self.notice = Some((
                false,
                format!("{} {} {}", report.name, report.version, status_text),
            ));
            self.subview = Subview::None;
        }
    }

    pub fn apply_removed(&mut self, name: &str) {
        self.busy = None;
        self.subview = Subview::None;
        self.notice = Some((false, format!("{name} was removed")));
        self.selected = self.selected.min(self.bundles.len());
        self.pending_select = None;
    }

    pub fn apply_error(&mut self, err: impl std::fmt::Display) {
        self.busy = None;
        self.notice = Some((true, err.to_string()));
    }

    /// A request has left for the daemon; the screen shows what it is.
    pub fn begin(&mut self, label: impl Into<String>) {
        self.busy = Some(label.into());
        self.notice = None;
    }

    fn select_name(&mut self, name: &str) {
        self.selected = self
            .bundles
            .iter()
            .position(|view| view.name == name)
            .unwrap_or(self.selected.min(self.bundles.len()));
    }

    fn rows(&self) -> usize {
        self.bundles.len() + 1
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Outcome {
        // A request in flight blocks the screen, but never the door out of it:
        // waiting for a slow install must not turn the page into a trap.
        if self.busy.is_some() {
            if key.code == KeyCode::Esc {
                self.leave();
                return Outcome::LeavePicker(AppMode::Chat);
            }
            return Outcome::Continue;
        }
        let mut subview = std::mem::take(&mut self.subview);
        let (outcome, keep) = match &mut subview {
            Subview::None => (self.handle_list(key), false),
            Subview::Install(form) => match form.key(key) {
                InstallKey::Continue => (Outcome::Continue, true),
                InstallKey::Cancel => (Outcome::Continue, false),
                InstallKey::Submit(path) => {
                    (Outcome::Bundle(BundleAction::InstallPath { path }), false)
                }
            },
            Subview::Approve(form) => match form.key(key) {
                ApproveKey::Continue => (Outcome::Continue, true),
                ApproveKey::Cancel => {
                    self.notice = Some((
                        false,
                        "kept installed and off; approve when you are ready".into(),
                    ));
                    (Outcome::Continue, false)
                }
                ApproveKey::Approve(approve) => {
                    let name = form.name().to_string();
                    (
                        Outcome::Bundle(BundleAction::Enable { name, approve }),
                        false,
                    )
                }
            },
            Subview::Remove(form) => match form.key(key) {
                RemoveKey::Continue => (Outcome::Continue, true),
                RemoveKey::Cancel => (Outcome::Continue, false),
                RemoveKey::Remove(purge) => {
                    let name = form.name().to_string();
                    (Outcome::Bundle(BundleAction::Remove { name, purge }), false)
                }
            },
            Subview::DisableCore(form) => match form.key(key) {
                DisableKey::Continue => (Outcome::Continue, true),
                DisableKey::Cancel => (Outcome::Continue, false),
                DisableKey::Confirm => {
                    let name = form.name().to_string();
                    (Outcome::Bundle(BundleAction::Disable(name)), false)
                }
            },
        };
        if keep {
            self.subview = subview;
        }
        outcome
    }

    fn handle_list(&mut self, key: KeyEvent) -> Outcome {
        match key.code {
            KeyCode::Esc => {
                self.leave();
                Outcome::LeavePicker(AppMode::Chat)
            }
            KeyCode::Up => {
                self.selected = if self.selected == 0 {
                    self.rows() - 1
                } else {
                    self.selected - 1
                };
                Outcome::Continue
            }
            KeyCode::Down => {
                self.selected = (self.selected + 1) % self.rows();
                Outcome::Continue
            }
            KeyCode::Enter | KeyCode::Char(' ') => self.activate(),
            KeyCode::Char('i') | KeyCode::Char('I') => {
                self.subview = Subview::Install(InstallForm::new());
                Outcome::Continue
            }
            KeyCode::Char('u') | KeyCode::Char('U') => self.start_upgrade(),
            KeyCode::Char('a') | KeyCode::Char('A') => self.open_approve(),
            KeyCode::Char('d') | KeyCode::Char('D') => self.open_remove(),
            KeyCode::Char('r') | KeyCode::Char('R') => Outcome::Bundle(BundleAction::Refresh),
            _ => Outcome::Continue,
        }
    }

    /// Enter on the selected row: install, approve, switch, or confirm.
    fn activate(&mut self) -> Outcome {
        let Some(view) = self.bundles.get(self.selected).cloned() else {
            self.subview = Subview::Install(InstallForm::new());
            return Outcome::Continue;
        };
        if !view.pending.is_empty() {
            if let Some(form) = ApproveForm::for_view(&view) {
                self.subview = Subview::Approve(form);
            }
            return Outcome::Continue;
        }
        if view.enabled {
            if view.essential {
                self.subview = Subview::DisableCore(DisableCoreForm::new(&view.name));
                Outcome::Continue
            } else {
                Outcome::Bundle(BundleAction::Disable(view.name))
            }
        } else {
            Outcome::Bundle(BundleAction::Enable {
                name: view.name,
                approve: Vec::new(),
            })
        }
    }

    fn start_upgrade(&mut self) -> Outcome {
        let Some(view) = self.bundles.get(self.selected) else {
            return Outcome::Continue;
        };
        if matches!(view.source, BundleSource::Remote { .. }) {
            Outcome::Bundle(BundleAction::Upgrade(view.name.clone()))
        } else {
            self.notice = Some((
                false,
                format!(
                    "{} was installed from a local zip; no remote source to upgrade",
                    view.name
                ),
            ));
            Outcome::Continue
        }
    }

    fn open_approve(&mut self) -> Outcome {
        let Some(view) = self.bundles.get(self.selected).cloned() else {
            return Outcome::Continue;
        };
        match ApproveForm::for_view(&view) {
            Some(form) => {
                self.subview = Subview::Approve(form);
            }
            None => {
                self.notice = Some((false, format!("{} has nothing to approve", view.name)));
            }
        }
        Outcome::Continue
    }

    fn open_remove(&mut self) -> Outcome {
        let Some(view) = self.bundles.get(self.selected) else {
            return Outcome::Continue;
        };
        self.subview = Subview::Remove(RemoveConfirm::new(&view.name, view.essential));
        Outcome::Continue
    }

    pub fn render(&self, frame: &mut Frame, area: Rect) {
        let width = area.width.max(1) as usize;
        let mut items: Vec<Item> = self.bundles.iter().map(bundle_row::item).collect();
        items.push(bundle_row::install_row());
        let hint = match &self.busy {
            Some(label) => format!("… {label}"),
            None => {
                let at = self.selected.min(self.rows() - 1);
                format!(
                    "{}/{}  ↑↓ select  Enter switch  i install  u upgrade  a approve  d remove  r refresh  Esc back",
                    at + 1,
                    self.rows()
                )
            }
        };
        let list = FramedList {
            title: "Code Bundles",
            items: &items,
            selected: self.selected.min(items.len() - 1),
            top: &self.top,
            empty: "No code bundles installed yet — i installs one",
            hint: &hint,
        };
        let block = self.subview.lines(width);
        let notice_h = u16::from(self.notice.is_some());
        let block_h = block.len() as u16;
        let list_h = area.height.saturating_sub(notice_h + block_h);
        let chunks = Layout::vertical([
            Constraint::Length(list_h),
            Constraint::Length(notice_h),
            Constraint::Length(block_h),
        ])
        .split(area);
        let list_h = list_h.max(1) as usize;
        frame.render_widget(
            Paragraph::new(list.lines(width, list_h)).style(Style::new().bg(BG)),
            chunks[0],
        );
        if let Some((is_error, text)) = &self.notice {
            let colour = if *is_error { ERROR_FG } else { CODE_FG };
            let text = truncate_to_display_width(&format!(" {text}"), width);
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(text, Style::new().fg(colour)))),
                chunks[1],
            );
        }
        if block_h > 0 {
            frame.render_widget(Paragraph::new(block), chunks[2]);
        }
    }

    #[cfg(test)]
    pub fn set_bundles_for_test(&mut self, bundles: Vec<BundleView>) {
        self.sync(&bundles);
    }

    #[cfg(test)]
    pub fn subview_is_open(&self) -> bool {
        !matches!(self.subview, Subview::None)
    }
}

fn names(permissions: &[ride_kernel::DangerousPermission]) -> String {
    permissions
        .iter()
        .map(|permission| permission_name(*permission))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use ride_kernel::DangerousPermission;

    fn view(name: &str, enabled: bool, pending: Vec<DangerousPermission>) -> BundleView {
        BundleView {
            name: name.into(),
            version: "0.1.0".into(),
            enabled,
            declared: pending.clone(),
            approved: Vec::new(),
            pending,
            modules: vec![name.into()],
            essential: false,
            order: 1,
            source: BundleSource::Binary,
            installed_at: "now".into(),
            last_error: None,
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn esc_leaves_the_page() {
        let mut manager = BundleManager::default();
        manager.set_bundles_for_test(vec![view("hello", true, Vec::new())]);
        assert_eq!(
            manager.handle_key(key(KeyCode::Esc)),
            Outcome::LeavePicker(AppMode::Chat)
        );
    }

    #[test]
    fn down_walks_past_the_last_bundle_onto_install_and_around() {
        let mut manager = BundleManager::default();
        manager.set_bundles_for_test(vec![view("hello", true, Vec::new())]);
        manager.handle_key(key(KeyCode::Down));
        assert_eq!(manager.selected, 1, "the trailing install row");
        manager.handle_key(key(KeyCode::Down));
        assert_eq!(manager.selected, 0, "wraps to the first bundle");
        manager.handle_key(key(KeyCode::Up));
        assert_eq!(manager.selected, 1, "up from the first wraps to install");
    }

    #[test]
    fn enter_on_a_pending_bundle_opens_approval_instead_of_enabling() {
        let mut manager = BundleManager::default();
        manager.set_bundles_for_test(vec![view(
            "hello",
            false,
            vec![DangerousPermission::HostFs],
        )]);
        assert_eq!(manager.handle_key(key(KeyCode::Enter)), Outcome::Continue);
        assert!(manager.subview_is_open(), "the approval panel opened");
    }

    #[test]
    fn enter_on_a_disabled_bundle_asks_to_enable_it() {
        let mut manager = BundleManager::default();
        manager.set_bundles_for_test(vec![view("hello", false, Vec::new())]);
        assert_eq!(
            manager.handle_key(key(KeyCode::Enter)),
            Outcome::Bundle(BundleAction::Enable {
                name: "hello".into(),
                approve: Vec::new()
            })
        );
    }

    #[test]
    fn switching_the_engine_off_asks_first() {
        let mut manager = BundleManager::default();
        manager.set_bundles_for_test(vec![view("ride-std", true, Vec::new())]);
        assert_eq!(manager.handle_key(key(KeyCode::Enter)), Outcome::Continue);
        assert!(manager.subview_is_open(), "the confirmation opened");
        // Down moves to "Disable ride-std", and Enter is the only way on.
        manager.handle_key(key(KeyCode::Down));
        assert_eq!(
            manager.handle_key(key(KeyCode::Enter)),
            Outcome::Bundle(BundleAction::Disable("ride-std".into()))
        );
    }

    #[test]
    fn remove_offers_purging_or_keeping_the_data() {
        let mut manager = BundleManager::default();
        manager.set_bundles_for_test(vec![view("hello", true, Vec::new())]);
        manager.handle_key(key(KeyCode::Char('d')));
        manager.handle_key(key(KeyCode::Down));
        manager.handle_key(key(KeyCode::Down));
        assert_eq!(
            manager.handle_key(key(KeyCode::Enter)),
            Outcome::Bundle(BundleAction::Remove {
                name: "hello".into(),
                purge: true
            })
        );
    }

    #[test]
    fn an_install_report_with_pending_permissions_opens_the_approval_panel() {
        let mut manager = BundleManager::default();
        manager.apply_report(BundleReport {
            name: "hello".into(),
            version: "0.1.0".into(),
            installed: true,
            enabled: false,
            pending: vec![DangerousPermission::HostExec],
            warnings: Vec::new(),
        });
        assert!(manager.subview_is_open());
        assert!(!manager.is_busy());
    }

    #[test]
    fn a_busy_request_keeps_every_key_out_but_escape() {
        let mut manager = BundleManager::default();
        manager.set_bundles_for_test(vec![view("hello", true, Vec::new())]);
        manager.begin("installing…");
        assert_eq!(
            manager.handle_key(key(KeyCode::Down)),
            Outcome::Continue,
            "the listing does not move under a request"
        );
        assert_eq!(
            manager.handle_key(key(KeyCode::Esc)),
            Outcome::LeavePicker(AppMode::Chat),
            "a slow install cannot trap the reader on the page"
        );
        manager.apply_error("boom");
        assert!(!manager.is_busy());
    }

    #[test]
    fn an_install_selects_the_bundle_once_the_broadcast_carries_it() {
        let mut manager = BundleManager::default();
        manager.set_bundles_for_test(vec![view("first", true, Vec::new())]);
        // The reply names a bundle the listing does not have yet: the daemon
        // broadcasts after the reply, so the selection has to wait for it.
        manager.apply_report(BundleReport {
            name: "second".into(),
            version: "0.1.0".into(),
            installed: true,
            enabled: true,
            pending: Vec::new(),
            warnings: Vec::new(),
        });
        assert_eq!(manager.selected, 0, "nothing to select yet");
        manager.sync(&[
            view("first", true, Vec::new()),
            view("second", true, Vec::new()),
        ]);
        assert_eq!(manager.selected, 1, "the listing landed on it");
    }

    #[test]
    fn bootstrap_and_remote_upgrade_actions_work() {
        let mut manager = BundleManager::default();
        manager.open_bootstrap();
        assert!(manager.in_bootstrap());
        assert!(manager.subview_is_open());
        manager.leave();
        assert!(!manager.in_bootstrap());

        let mut remote = view("remote-pkg", true, Vec::new());
        remote.source = BundleSource::Remote {
            spec: "owner/repo".into(),
            url: "https://example.com/remote-pkg.zip".into(),
            tag: Some("v0.1.0".into()),
            sha256: "deadbeef".into(),
        };
        manager.set_bundles_for_test(vec![remote]);
        assert_eq!(
            manager.handle_key(key(KeyCode::Char('u'))),
            Outcome::Bundle(BundleAction::Upgrade("remote-pkg".into()))
        );

        manager.apply_report(BundleReport {
            name: "remote-pkg".into(),
            version: "0.1.0".into(),
            installed: true,
            enabled: true,
            pending: Vec::new(),
            warnings: vec!["already up to date".into()],
        });
        assert_eq!(
            manager.notice,
            Some((false, "remote-pkg 0.1.0 is already up to date".into()))
        );
    }
}
