use std::cell::Cell;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ride_daemon::prompts::RewindTarget;
use uuid::Uuid;

use crate::focus::Outcome;
use crate::framed_list::{FramedList, Item, Row};
use crate::theme::{BG, MUTED_FG, TEXT_FG};
use ride_daemon::agents::time_label;

pub const PREVIEW_MAX_LINES: usize = 5;

#[derive(Debug, Clone)]
pub struct RewindEntry {
    pub id: Uuid,

    pub preview: String,

    pub body: String,

    pub send_time: String,
}

#[derive(Debug, Clone, Default)]
pub struct RewindPicker {
    entries: Vec<RewindEntry>,
    selected: usize,
    top: Cell<usize>,
}

impl RewindPicker {
    /// Offers the targets the domain shaped, oldest first. The one picked
    /// stays picked; else the newest is.
    pub fn open_targets(&mut self, targets: &[RewindTarget]) {
        let kept = self.selected_id();
        self.entries = targets
            .iter()
            .map(|target| RewindEntry {
                id: target.id,
                preview: format_body_preview(&target.text),
                body: target.text.clone(),
                send_time: time_label(target.at),
            })
            .collect();
        self.selected = kept
            .and_then(|id| self.entries.iter().position(|e| e.id == id))
            .unwrap_or(self.entries.len().saturating_sub(1));
    }

    pub fn selected_id(&self) -> Option<Uuid> {
        self.entries.get(self.selected).map(|e| e.id)
    }

    pub fn selected_body(&self) -> Option<String> {
        self.entries.get(self.selected).map(|e| e.body.clone())
    }

    pub fn select_prev(&mut self) {
        if self.selected > 0 {
            self.selected -= 1;
        }
    }

    pub fn select_next(&mut self) {
        if self.selected + 1 < self.entries.len() {
            self.selected += 1;
        }
    }

    pub fn close(&mut self) {
        *self = Self::default();
    }
}

impl RewindPicker {
    pub fn handle_key(&mut self, key: KeyEvent) -> Outcome {
        match key.code {
            KeyCode::Esc => {
                self.close();
                Outcome::LeavePicker(crate::focus::AppMode::Chat)
            }
            KeyCode::Up => {
                self.select_prev();
                Outcome::Continue
            }
            KeyCode::Down => {
                self.select_next();
                Outcome::Continue
            }
            KeyCode::Enter => Outcome::RewindSelect,
            _ => Outcome::Continue,
        }
    }

    /// The prompts in a frame as tall as they are, up to `area`.
    pub fn render(&self, frame: &mut Frame, area: Rect, fork: bool) {
        let width = area.width.max(1) as usize;
        let hint = if fork {
            "↑↓ select  Enter fork  Esc cancel"
        } else {
            "↑↓ select  Enter rewind  Esc cancel"
        };
        let items: Vec<Item> = self.entries.iter().map(entry_item).collect();
        let list = FramedList {
            title: if fork { "Fork" } else { "Rewind" },
            items: &items,
            selected: self.selected,
            top: &self.top,
            empty: "No prompts yet",
            hint,
        };
        let mut lines = list.lines(width, list.full_height().min(area.height as usize));
        let bg = Style::new().bg(BG);
        while lines.len() < area.height as usize {
            lines.push(Line::from(Span::styled(" ".repeat(width), bg)));
        }
        frame.render_widget(Paragraph::new(lines), area);
    }
}

/// An entry as rows: its preview, the first ending in when it was sent.
fn entry_item(entry: &RewindEntry) -> Item {
    let text = Style::new().fg(TEXT_FG).bg(BG);
    let muted = Style::new().fg(MUTED_FG).bg(BG);
    let mut lines = entry.preview.lines();
    let first = Span::styled(lines.next().unwrap_or_default().to_string(), text);
    let time = Span::styled(entry.send_time.clone(), muted);
    let mut rows = vec![Row::new(vec![first]).right(vec![time])];
    rows.extend(lines.map(|line| Row::new(vec![Span::styled(line.to_string(), text)])));
    rows
}

fn format_body_preview(body: &str) -> String {
    let lines: Vec<&str> = body.lines().take(PREVIEW_MAX_LINES).collect();
    if lines.is_empty() || (lines.len() == 1 && lines[0].is_empty()) {
        "(empty)".into()
    } else {
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(n: u128, text: &str) -> RewindTarget {
        RewindTarget {
            id: Uuid::from_u128(n),
            text: text.into(),
            at: chrono::Utc::now(),
        }
    }

    #[test]
    fn open_targets_selects_the_newest_and_keeps_the_body_whole() {
        let mut p = RewindPicker::default();
        p.open_targets(&[target(1, "oldest"), target(3, "hello\nworld\nextra")]);
        assert_eq!(
            p.entries.iter().map(|e| e.id).collect::<Vec<_>>(),
            vec![Uuid::from_u128(1), Uuid::from_u128(3)]
        );
        assert_eq!(p.selected_id(), Some(Uuid::from_u128(3)));
        assert_eq!(p.selected_body().as_deref(), Some("hello\nworld\nextra"));
        assert_eq!(p.entries[0].preview, "oldest");
        assert!(!p.entries[0].send_time.is_empty());
    }

    #[test]
    fn format_caps_five_lines() {
        let raw = "l1\nl2\nl3\nl4\nl5\nl6";
        assert_eq!(format_body_preview(raw), "l1\nl2\nl3\nl4\nl5");
    }
}
