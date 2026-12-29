//! Scrollable selectable list data & state.

use crossterm::event::{KeyCode, KeyEvent};

use super::super::style::Tone;
use super::text::scroll_top;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItemData {
    pub id: String,
    pub label: String,
    pub subtitle: Option<String>,
    pub badge: Option<String>,
    pub badge_tone: Tone,
    pub disabled: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ListState {
    pub scroll: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKeyOutcome {
    Passthrough,
    Selected(u32),
    Activated(u32),
}

impl ListState {
    pub fn clamp_scroll(&mut self, selected: usize, total: usize, shown: usize) -> usize {
        self.scroll = scroll_top(self.scroll, selected, total, shown, 1);
        self.scroll
    }

    pub fn step_wheel(
        &mut self,
        delta: isize,
        items: &[ListItemData],
        selected: Option<u32>,
        viewport_rows: usize,
    ) -> Option<u32> {
        if items.is_empty() || delta == 0 {
            return None;
        }
        let cur = selected.unwrap_or(0).min((items.len() - 1) as u32) as usize;
        let next = if delta < 0 {
            (0..cur).rev().find(|&i| !items[i].disabled)
        } else {
            ((cur + 1)..items.len()).find(|&i| !items[i].disabled)
        }?;
        self.clamp_scroll(next, items.len(), viewport_rows.max(1));
        (Some(next as u32) != selected).then_some(next as u32)
    }

    pub fn handle_key(
        &mut self,
        key: &KeyEvent,
        items: &[ListItemData],
        selected: Option<u32>,
        viewport_rows: usize,
    ) -> ListKeyOutcome {
        if items.is_empty() {
            return ListKeyOutcome::Passthrough;
        }
        let cur = selected.unwrap_or(0).min((items.len() - 1) as u32) as usize;
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                let next = next_enabled(items, cur, -1).unwrap_or(cur);
                self.clamp_scroll(next, items.len(), viewport_rows.max(1));
                ListKeyOutcome::Selected(next as u32)
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let next = next_enabled(items, cur, 1).unwrap_or(cur);
                self.clamp_scroll(next, items.len(), viewport_rows.max(1));
                ListKeyOutcome::Selected(next as u32)
            }
            KeyCode::Home | KeyCode::Char('g') => {
                let next = items.iter().position(|i| !i.disabled).unwrap_or(0);
                self.clamp_scroll(next, items.len(), viewport_rows.max(1));
                ListKeyOutcome::Selected(next as u32)
            }
            KeyCode::End | KeyCode::Char('G') => {
                let next = items.iter().rposition(|i| !i.disabled).unwrap_or(cur);
                self.clamp_scroll(next, items.len(), viewport_rows.max(1));
                ListKeyOutcome::Selected(next as u32)
            }
            KeyCode::Enter => {
                if items.get(cur).is_some_and(|i| !i.disabled) {
                    ListKeyOutcome::Activated(cur as u32)
                } else {
                    ListKeyOutcome::Passthrough
                }
            }
            _ => ListKeyOutcome::Passthrough,
        }
    }
}

fn next_enabled(items: &[ListItemData], start: usize, dir: isize) -> Option<usize> {
    let len = items.len();
    for step in 1..=len {
        let idx = if dir < 0 {
            (start + len - (step % len)) % len
        } else {
            (start + step) % len
        };
        if !items[idx].disabled {
            return Some(idx);
        }
    }
    None
}
