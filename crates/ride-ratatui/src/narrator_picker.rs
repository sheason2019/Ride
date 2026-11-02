use std::cell::Cell;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Span;
use ratatui::widgets::Paragraph;
use ride_daemon::narrators::NarratorInfo;

use crate::focus::{AppMode, Outcome};
use crate::framed_list::{FramedList, Item, Row};
use crate::theme::{BG, MUTED_FG, TEXT_FG};

/// Existing narrators and the selection over their live listing.
#[derive(Default)]
pub struct NarratorPicker {
    narrators: Vec<NarratorInfo>,
    selected_id: Option<String>,
    top: Cell<usize>,
}

impl NarratorPicker {
    pub fn narrator(&self, id: &str) -> Option<&NarratorInfo> {
        self.narrators.iter().find(|c| c.record.id == id)
    }

    pub fn selected_narrator(&self) -> Option<&NarratorInfo> {
        self.narrator(self.selected_id.as_deref()?)
    }

    pub fn sync(&mut self, narrators: &[NarratorInfo]) {
        if self.narrators == narrators {
            return;
        }
        let index = self.selected_index();
        self.narrators = narrators.to_vec();
        if self.selected_narrator().is_none() {
            self.selected_id = self
                .narrators
                .get(index.min(self.narrators.len().saturating_sub(1)))
                .map(|c| c.record.id.clone());
        }
    }

    pub fn open(&mut self, current: Option<&str>) {
        self.selected_id = current
            .and_then(|id| self.narrator(id))
            .or_else(|| self.narrators.first())
            .map(|c| c.record.id.clone());
        self.top.set(0);
    }

    fn selected_index(&self) -> usize {
        self.narrators
            .iter()
            .position(|c| Some(c.record.id.as_str()) == self.selected_id.as_deref())
            .unwrap_or(0)
    }

    fn step(&mut self, direction: isize) {
        let n = self.narrators.len();
        if n == 0 {
            return;
        }
        let index = self.selected_index();
        let next = if direction < 0 {
            (index + n - 1) % n
        } else {
            (index + 1) % n
        };
        self.selected_id = Some(self.narrators[next].record.id.clone());
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Outcome {
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => Outcome::ToggleSessionPicker,
            KeyCode::Esc | KeyCode::Right => Outcome::LeavePicker(AppMode::Chat),
            KeyCode::Up => {
                self.step(-1);
                Outcome::Continue
            }
            KeyCode::Down => {
                self.step(1);
                Outcome::Continue
            }
            KeyCode::Enter => Outcome::NarratorSelect,
            _ => Outcome::Continue,
        }
    }

    pub fn render(&self, frame: &mut Frame, area: Rect) {
        let items: Vec<Item> = self
            .narrators
            .iter()
            .map(|narrator| {
                let text = Style::new().fg(TEXT_FG).bg(BG);
                let muted = Style::new().fg(MUTED_FG).bg(BG);
                let note = format!(
                    "{} · {}",
                    narrator.record.model.as_deref().unwrap_or("(not set)"),
                    narrator.state_label(),
                );
                let mut rows = vec![
                    Row::new(vec![Span::styled(narrator.record.name.clone(), text)])
                        .right(vec![Span::styled(note, muted)]),
                ];
                if let Some(description) = narrator.description() {
                    rows.push(Row::new(vec![Span::styled(
                        description.lines().next().unwrap_or_default().to_string(),
                        muted,
                    )]));
                }
                rows
            })
            .collect();
        let count = if items.is_empty() {
            0
        } else {
            self.selected_index() + 1
        };
        let hint = format!(
            "{count}/{}  Tab Agents  ↑↓ select  Enter open  Esc/→ back",
            items.len(),
        );
        let list = FramedList {
            title: "Narrator Selector",
            items: &items,
            selected: self.selected_index(),
            top: &self.top,
            empty: "No narrators yet — create one in the GUI",
            hint: &hint,
        };
        frame.render_widget(
            Paragraph::new(list.lines(area.width.max(1) as usize, area.height.max(1) as usize)),
            area,
        );
    }
}

#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;

    pub fn narrator(id: &str) -> NarratorInfo {
        let created_at = chrono::DateTime::from_timestamp_millis(0).unwrap();
        NarratorInfo {
            record: ride_runtime::store::model::agents::Model {
                id: id.into(),
                name: id.into(),
                model: Some("test-model".into()),
                effort: None,
                created_at: created_at.into(),
                parent_id: None,
                description: None,
                avatar: None,
                role: ride_runtime::store::model::agents::NARRATOR_ROLE.into(),
                story_id: Some(id.into()),
                archived: false,
            },
            story: ride_runtime::store::model::stories::Model {
                id: id.into(),
                name: id.into(),
                description: Some("A curious traveller".into()),
                attachments: Default::default(),
                created_by: None,
                created_at: created_at.into(),
                published_at: Some(created_at.into()),
            },
            characters: vec![],
            status: ride_runtime::Status::Idle,
            busy: false,
            failed: None,
            interrupted: false,
            usage_parts: Vec::new(),
            context_label: None,
            seen_at: Default::default(),
            status_label: String::new(),
            question: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::narrator;
    use super::*;
    use crossterm::event::KeyModifiers;

    #[test]
    fn selection_follows_ids_across_updates_and_removal() {
        let mut picker = NarratorPicker::default();
        picker.sync(&[narrator("a"), narrator("b")]);
        picker.open(Some("b"));
        picker.sync(&[narrator("0"), narrator("a"), narrator("b")]);
        assert_eq!(picker.selected_narrator().unwrap().record.id, "b");
        picker.sync(&[narrator("0"), narrator("a")]);
        assert_eq!(picker.selected_narrator().unwrap().record.id, "a");
        picker.sync(&[]);
        assert!(picker.selected_narrator().is_none());
    }

    #[test]
    fn keys_switch_open_and_wrap_without_creating_narrators() {
        let mut picker = NarratorPicker::default();
        picker.sync(&[narrator("a"), narrator("b")]);
        picker.open(None);
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        picker.handle_key(key(KeyCode::Up));
        assert_eq!(picker.selected_narrator().unwrap().record.id, "b");
        picker.handle_key(key(KeyCode::Down));
        assert_eq!(picker.selected_narrator().unwrap().record.id, "a");
        assert_eq!(
            picker.handle_key(key(KeyCode::Enter)),
            Outcome::NarratorSelect
        );
        assert_eq!(
            picker.handle_key(key(KeyCode::Tab)),
            Outcome::ToggleSessionPicker
        );
        assert_eq!(
            picker.handle_key(key(KeyCode::Char('n'))),
            Outcome::Continue
        );
        picker.sync(&[]);
        picker.handle_key(key(KeyCode::Down));
        assert!(picker.selected_narrator().is_none());
    }
}
