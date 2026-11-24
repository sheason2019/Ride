//! The bundle manager's four inline panels: the install path, the permission
//! approval, the removal choice, and the confirmation that switching the
//! engine off is meant.
//!
//! Each owns its small state and answers a key with what the key meant, so the
//! manager only decides what to do — never how a text field edits. The words a
//! permission is described with come from the kernel, so the CLI, the TUI, and
//! the GUI say the same sentence.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use ride_kernel::DangerousPermission;
use ride_kernel::bundle::{BundleReport, BundleView, describe_permission, permission_name};

use crate::editor::Editor;
use crate::text::truncate_to_display_width;
use crate::theme::{BG, ERROR_FG, MUTED_FG, RIDE_ORANGE, TEXT_FG, TOOL_WARN_FG};

const PICKED: &str = "› ";
const UNPICKED: &str = "  ";

/// `title` as a dashed panel header, the way every inline block on this screen
/// opens.
fn header(title: &str, width: usize, color: Color) -> Line<'static> {
    let title = format!("─ {title} ");
    Line::from(Span::styled(
        format!("{title}{}", "─".repeat(width.saturating_sub(title.width()))),
        Style::new().fg(color).bold(),
    ))
}

fn footer(text: &str, width: usize) -> Line<'static> {
    Line::from(Span::styled(
        truncate_to_display_width(text, width),
        Style::new().fg(MUTED_FG).bg(BG),
    ))
}

/// The install form: a path typed, pasted, or edited with the editor keys.
#[derive(Default)]
pub struct InstallForm {
    editor: Editor,
    error: Option<String>,
}

/// What a key in the install form meant.
pub enum InstallKey {
    Continue,
    Cancel,
    Submit(String),
}

impl InstallForm {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn paste(&mut self, text: &str) {
        let cleaned: String = text
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .chars()
            .filter(|c| !matches!(c, '\n' | '\r'))
            .collect();
        self.editor.insert(&cleaned);
    }

    pub fn key(&mut self, key: KeyEvent) -> InstallKey {
        self.error = None;
        match key.code {
            KeyCode::Enter => {
                let path = self.editor.input.trim().to_string();
                if path.is_empty() {
                    self.error = Some("a bundle zip path is required".into());
                    return InstallKey::Continue;
                }
                InstallKey::Submit(path)
            }
            KeyCode::Esc => InstallKey::Cancel,
            KeyCode::Backspace => {
                self.editor.backspace();
                InstallKey::Continue
            }
            KeyCode::Left => {
                self.editor.move_left();
                InstallKey::Continue
            }
            KeyCode::Right => {
                self.editor.move_right();
                InstallKey::Continue
            }
            KeyCode::Home => {
                self.editor.move_line_start();
                InstallKey::Continue
            }
            KeyCode::End => {
                self.editor.move_line_end();
                InstallKey::Continue
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.editor.clear();
                InstallKey::Continue
            }
            KeyCode::Char(c)
                if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
            {
                self.editor.insert(&c.to_string());
                InstallKey::Continue
            }
            _ => InstallKey::Continue,
        }
    }

    pub fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let mut lines = vec![header("Install bundle", width, RIDE_ORANGE)];
        if let Some(error) = &self.error {
            lines.push(Line::from(Span::styled(
                truncate_to_display_width(error, width),
                Style::new().fg(ERROR_FG),
            )));
        }
        // The screen hides the terminal caret; a bar stands in for it, where
        // the editor's cursor is — not always at the end of what was typed.
        let mut typed = self.editor.input.clone();
        typed.insert(self.editor.cursor_byte(), '▏');
        lines.push(Line::from(vec![
            Span::styled(" path: ", Style::new().fg(TEXT_FG)),
            Span::styled(
                truncate_to_display_width(&typed, width.saturating_sub(7)),
                Style::new().fg(TEXT_FG),
            ),
        ]));
        lines.push(footer(
            " Enter install · Esc cancel · a zip of bundle.json plus its wasm",
            width,
        ));
        lines
    }
}

/// The approval panel: every pending permission, checked by default, because
/// enabling needs all of them and a refusal is one Space away.
pub struct ApproveForm {
    name: String,
    version: String,
    pending: Vec<DangerousPermission>,
    checked: Vec<bool>,
    selected: usize,
    error: Option<String>,
}

/// What a key in the approval panel meant.
pub enum ApproveKey {
    Continue,
    Cancel,
    Approve(Vec<String>),
}

impl ApproveForm {
    /// A view that has pending permissions, or `None`: there is nothing to ask
    /// about one that does not.
    pub fn for_view(view: &BundleView) -> Option<Self> {
        Self::build(&view.name, &view.version, &view.pending)
    }

    /// What an install reported: the permissions it landed on disk with and
    /// nobody has approved yet.
    pub fn for_report(report: &BundleReport) -> Option<Self> {
        Self::build(&report.name, &report.version, &report.pending)
    }

    fn build(name: &str, version: &str, pending: &[DangerousPermission]) -> Option<Self> {
        if pending.is_empty() {
            return None;
        }
        Some(Self {
            name: name.to_string(),
            version: version.to_string(),
            pending: pending.to_vec(),
            checked: vec![true; pending.len()],
            selected: 0,
            error: None,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn key(&mut self, key: KeyEvent) -> ApproveKey {
        self.error = None;
        match key.code {
            KeyCode::Up => {
                self.selected = self.selected.saturating_sub(1);
                ApproveKey::Continue
            }
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(self.pending.len().saturating_sub(1));
                ApproveKey::Continue
            }
            KeyCode::Char(' ') => {
                if let Some(checked) = self.checked.get_mut(self.selected) {
                    *checked = !*checked;
                }
                ApproveKey::Continue
            }
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                if self.checked.iter().all(|checked| *checked) {
                    ApproveKey::Approve(
                        self.pending
                            .iter()
                            .map(|permission| permission_name(*permission).to_string())
                            .collect(),
                    )
                } else {
                    // Every declared permission is the price of running it:
                    // a partial set would be refused by the daemon anyway.
                    self.error = Some(
                        "approve every permission to enable it, or Esc to leave it off".into(),
                    );
                    ApproveKey::Continue
                }
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => ApproveKey::Cancel,
            _ => ApproveKey::Continue,
        }
    }

    pub fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let mut lines = vec![header(
            &format!("Approve {} v{}", self.name, self.version),
            width,
            TOOL_WARN_FG,
        )];
        lines.push(Line::from(Span::styled(
            truncate_to_display_width(
                "These capabilities reach outside the bundle's sandbox:",
                width,
            ),
            Style::new().fg(MUTED_FG),
        )));
        for (at, permission) in self.pending.iter().enumerate() {
            let picked = at == self.selected;
            let check = if self.checked[at] { "[x]" } else { "[ ]" };
            let mark = if picked { PICKED } else { UNPICKED };
            lines.push(Line::from(vec![
                Span::styled(mark.to_string(), Style::new().fg(RIDE_ORANGE)),
                Span::styled(
                    format!("{check} {:<10} ", permission_name(*permission)),
                    Style::new().fg(if picked { TEXT_FG } else { TOOL_WARN_FG }),
                ),
                Span::styled(
                    describe_permission(*permission).to_string(),
                    Style::new().fg(MUTED_FG),
                ),
            ]));
        }
        if let Some(error) = &self.error {
            lines.push(Line::from(Span::styled(
                truncate_to_display_width(error, width),
                Style::new().fg(ERROR_FG),
            )));
        }
        lines.push(footer(
            " ↑↓ move · Space toggle · Enter approve and enable · Esc keep it off",
            width,
        ));
        lines
    }
}

/// What removing a bundle does with its `data/`: keep it, or take it too.
pub struct RemoveConfirm {
    name: String,
    essential: bool,
    selected: usize,
}

pub enum RemoveKey {
    Continue,
    Cancel,
    Remove(bool),
}

const REMOVE_OPTIONS: [&str; 3] = ["Cancel", "Remove (keep data)", "Remove and purge data"];

impl RemoveConfirm {
    pub fn new(name: &str, essential: bool) -> Self {
        Self {
            name: name.to_string(),
            essential,
            selected: 0,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn key(&mut self, key: KeyEvent) -> RemoveKey {
        match key.code {
            KeyCode::Up => {
                self.selected = self.selected.saturating_sub(1);
                RemoveKey::Continue
            }
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(REMOVE_OPTIONS.len() - 1);
                RemoveKey::Continue
            }
            KeyCode::Enter => {
                if self.selected == 0 {
                    RemoveKey::Cancel
                } else {
                    RemoveKey::Remove(self.selected == 2)
                }
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => RemoveKey::Cancel,
            _ => RemoveKey::Continue,
        }
    }

    pub fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let mut lines = vec![header(&format!("Remove {}", self.name), width, ERROR_FG)];
        if self.essential {
            lines.push(Line::from(Span::styled(
                truncate_to_display_width(
                    "ride-std is the engine serving this workspace: removing it leaves nothing to answer.",
                    width,
                ),
                Style::new().fg(ERROR_FG).bold(),
            )));
        }
        lines.push(Line::from(Span::styled(
            truncate_to_display_width(
                "Data kept stays in this bundle's sandbox for a later install.",
                width,
            ),
            Style::new().fg(MUTED_FG),
        )));
        for (at, option) in REMOVE_OPTIONS.iter().enumerate() {
            let picked = at == self.selected;
            lines.push(Line::from(Span::styled(
                format!("{}{option}", if picked { PICKED } else { UNPICKED }),
                Style::new().fg(if picked { RIDE_ORANGE } else { MUTED_FG }),
            )));
        }
        lines.push(footer(" ↑↓ choose · Enter confirm · Esc cancel", width));
        lines
    }
}

/// The confirmation that switching the engine off is meant: a disabled
/// `ride-std` leaves the daemon with no engine until it is switched back on.
pub struct DisableCoreForm {
    name: String,
    essential: bool,
    selected: usize,
}

pub enum DisableKey {
    Continue,
    Cancel,
    Confirm,
}

impl DisableCoreForm {
    pub fn new(name: &str, essential: bool) -> Self {
        Self {
            name: name.to_string(),
            essential,
            selected: 0,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn key(&mut self, key: KeyEvent) -> DisableKey {
        match key.code {
            KeyCode::Up | KeyCode::Down => {
                self.selected = 1 - self.selected;
                DisableKey::Continue
            }
            KeyCode::Enter => {
                if self.selected == 1 {
                    DisableKey::Confirm
                } else {
                    DisableKey::Cancel
                }
            }
            KeyCode::Char('y') | KeyCode::Char('Y') => DisableKey::Confirm,
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => DisableKey::Cancel,
            _ => DisableKey::Continue,
        }
    }

    pub fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let options = ["Cancel", "Disable ride-std"];
        let mut lines = vec![header("Switch the engine off?", width, TOOL_WARN_FG)];
        lines.push(Line::from(Span::styled(
            truncate_to_display_width(
                &format!(
                    "{} is the engine serving this workspace. Without it the daemon answers nothing until you switch it back on.",
                    self.name
                ),
                width,
            ),
            Style::new().fg(ERROR_FG),
        )));
        for (at, option) in options.iter().enumerate() {
            let picked = at == self.selected;
            lines.push(Line::from(Span::styled(
                format!("{}{option}", if picked { PICKED } else { UNPICKED }),
                Style::new().fg(if picked { RIDE_ORANGE } else { MUTED_FG }),
            )));
        }
        lines.push(footer(" ↑↓ choose · Enter confirm · Esc cancel", width));
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn an_install_path_is_cleaned_of_quotes_and_newlines() {
        let mut form = InstallForm::new();
        form.paste("\"/tmp/a\nb.zip\"");
        match form.key(key(KeyCode::Enter)) {
            InstallKey::Submit(path) => assert_eq!(path, "/tmp/ab.zip"),
            _ => panic!("a quoted paste still submits"),
        }
    }

    #[test]
    fn the_install_caret_sits_where_the_cursor_is() {
        let mut form = InstallForm::new();
        form.paste("/tmp/a.zip");
        form.key(key(KeyCode::Home));
        form.key(key(KeyCode::Right));
        let text: String = form
            .lines(60)
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.content.as_ref())
            .collect();
        assert!(text.contains("path: /▏tmp/a.zip"), "{text}");
    }

    #[test]
    fn an_empty_install_path_is_refused_with_a_sentence() {
        let mut form = InstallForm::new();
        assert!(matches!(
            form.key(key(KeyCode::Enter)),
            InstallKey::Continue
        ));
        let text: String = form
            .lines(60)
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect();
        assert!(text.contains("required"), "{text}");
    }

    #[test]
    fn approval_needs_every_permission() {
        let mut form = ApproveForm::build(
            "hello",
            "1.0.0",
            &[DangerousPermission::HostFs, DangerousPermission::HostNet],
        )
        .expect("two pending");
        // Uncheck the first: Enter refuses with the sentence that says why.
        form.key(key(KeyCode::Char(' ')));
        assert!(matches!(
            form.key(key(KeyCode::Enter)),
            ApproveKey::Continue
        ));
        form.key(key(KeyCode::Char(' ')));
        match form.key(key(KeyCode::Enter)) {
            ApproveKey::Approve(names) => assert_eq!(names, vec!["host_fs", "host_net"]),
            _ => panic!("every permission approved enables"),
        }
    }

    #[test]
    fn removing_offers_keeping_the_data_first() {
        let mut form = RemoveConfirm::new("hello", false);
        assert!(matches!(form.key(key(KeyCode::Enter)), RemoveKey::Cancel));
        form.key(key(KeyCode::Down));
        match form.key(key(KeyCode::Enter)) {
            RemoveKey::Remove(purge) => assert!(!purge, "keep data is the safe choice"),
            _ => panic!("remove"),
        }
    }

    #[test]
    fn switching_the_engine_off_asks_twice() {
        let mut form = DisableCoreForm::new("ride-std", true);
        assert!(matches!(form.key(key(KeyCode::Enter)), DisableKey::Cancel));
        form.key(key(KeyCode::Down));
        assert!(matches!(form.key(key(KeyCode::Enter)), DisableKey::Confirm));
    }
}
