//! Generic bottom panel slot rendered below the status bar via WIT `ride:ratatui@0.1.2`.
//!
//! Displays whatever `PanelSlotRow` entries extensions contribute through
//! `ride-std-client` without knowing anything about sub-agents or other extensions.

use crate::model::{BadgeTone, PanelSlotRow, format_badges, now_utc_ms};
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{Dimension, Justify, KeyEvent, SurfaceTone, Tone};
use crate::ui;

pub const MAX_ROWS: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelAction {
    Ignored,
    Redraw,
    Blur,
    Trigger {
        row_id: String,
        action: String,
        blur: bool,
    },
    ScrollUp,
    ScrollDown,
}

#[derive(Debug, Default)]
pub struct BottomPanelSlot {
    rows: Vec<PanelSlotRow>,
    selected: usize,
    top: usize,
    focused: bool,
}

fn tone_of(tone: BadgeTone) -> Tone {
    match tone {
        BadgeTone::Muted => Tone::Muted,
        BadgeTone::Accent => Tone::Accent,
        BadgeTone::Success => Tone::Success,
        BadgeTone::Warning => Tone::Warning,
        BadgeTone::Error => Tone::Error,
    }
}

impl BottomPanelSlot {
    pub fn sync(&mut self, rows: Vec<PanelSlotRow>) {
        if self.rows == rows {
            return;
        }
        self.rows = rows;
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        self.follow_cursor();
        if self.height() == 0 {
            self.focused = false;
        }
    }

    pub fn height(&self) -> u16 {
        self.rows.len().min(MAX_ROWS) as u16
    }

    pub fn is_focused(&self) -> bool {
        self.focused && self.height() > 0
    }

    pub fn focus(&mut self) {
        self.focused = self.height() > 0;
    }

    pub fn blur(&mut self) {
        self.focused = false;
    }

    fn follow_cursor(&mut self) {
        let h = self.height() as usize;
        if h == 0 {
            self.top = 0;
            return;
        }
        if self.selected < self.top {
            self.top = self.selected;
        } else if self.selected >= self.top + h {
            self.top = self.selected + 1 - h;
        }
    }

    pub fn handle_key(&mut self, key: &KeyEvent) -> PanelAction {
        let last = self.rows.len().saturating_sub(1);
        match key.code.as_str() {
            "Esc" => {
                self.focused = false;
                PanelAction::Blur
            }
            "Up" => {
                if self.selected == 0 {
                    self.focused = false;
                    return PanelAction::Blur;
                }
                self.selected -= 1;
                self.follow_cursor();
                PanelAction::Redraw
            }
            "Down" => {
                self.selected = (self.selected + 1).min(last);
                self.follow_cursor();
                PanelAction::Redraw
            }
            "PageUp" => PanelAction::ScrollUp,
            "PageDown" => PanelAction::ScrollDown,
            code => {
                if let Some(row) = self.rows.get(self.selected)
                    && let Some(binding) = row
                        .bindings
                        .iter()
                        .find(|b| key.modifiers == 0 && b.key.eq_ignore_ascii_case(code))
                {
                    if binding.blur {
                        self.focused = false;
                    }
                    PanelAction::Trigger {
                        row_id: row.id.clone(),
                        action: binding.action.clone(),
                        blur: binding.blur,
                    }
                } else {
                    PanelAction::Ignored
                }
            }
        }
    }

    pub fn sync_slot(&self, surface: &Surface, slot: &Node) {
        slot.clear_children();
        let h = self.height() as usize;
        if h == 0 {
            slot.set_style(&ui::col());
            return;
        }
        let now = now_utc_ms();
        let end = (self.top + h).min(self.rows.len());
        let visible = &self.rows[self.top.min(end)..end];
        let mut slot_s = ui::col();
        slot_s.height = Dimension::Cells(visible.len() as u16);
        slot_s.bg = SurfaceTone::Canvas;
        slot.set_style(&slot_s);

        for (i, item) in visible.iter().enumerate() {
            let row_idx = self.top + i;
            let row_selected = self.focused && row_idx == self.selected;
            let tone = tone_of(item.tone);
            let mark = if item.active { "●" } else { "○" };
            let prefix = if row_selected { "┃ " } else { "  " };
            let badge_extra = format_badges(&item.badges, now)
                .map(|b| format!(" {b}"))
                .unwrap_or_default();
            let status_label = format!("{}{badge_extra}", item.status_text);
            let right_node = if item.spinner {
                surface.create_spinner(Some(&status_label), tone, &ui::col())
            } else {
                ui::text(surface, &status_label, tone)
            };

            let mut row_s = ui::row();
            row_s.justify_content = Justify::SpaceBetween;
            row_s.height = Dimension::Cells(1);
            row_s.padding = ui::pad(1, 0);
            row_s.bg = if row_selected {
                SurfaceTone::RowFocus
            } else {
                SurfaceTone::Canvas
            };
            let row = surface.create_box(&row_s);

            let mut ls = ui::row();
            ls.gap = 1;
            ls.flex_grow = 1.0;
            let left = surface.create_box(&ls);
            left.append_child(&ui::text(
                surface,
                prefix,
                if row_selected {
                    Tone::Accent
                } else {
                    Tone::Muted
                },
            ));
            left.append_child(&ui::text(surface, mark, tone));
            left.append_child(&ui::text_trunc(surface, &item.label, Tone::Default));

            row.append_child(&left);
            row.append_child(&right_node);
            slot.append_child(&row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::model::PanelKeyBinding;

    fn row_item(id: &str, active: bool) -> PanelSlotRow {
        PanelSlotRow {
            id: id.into(),
            label: id.into(),
            active,
            status_text: "active".into(),
            tone: BadgeTone::Accent,
            spinner: true,
            badges: vec![],
            bindings: vec![PanelKeyBinding {
                key: "Enter".into(),
                action: "open".into(),
                label: Some("open".into()),
                blur: true,
            }],
        }
    }

    #[test]
    fn panel_slot_handles_focus_navigation_and_actions_generically() {
        let mut panel = BottomPanelSlot::default();
        assert_eq!(panel.height(), 0);
        panel.sync(vec![row_item("a", true), row_item("b", false)]);
        assert_eq!(panel.height(), 2);
        panel.focus();
        assert_eq!(
            panel.handle_key(&KeyEvent {
                code: "Down".into(),
                modifiers: 0
            }),
            PanelAction::Redraw
        );
        assert_eq!(
            panel.handle_key(&KeyEvent {
                code: "Enter".into(),
                modifiers: 0
            }),
            PanelAction::Trigger {
                row_id: "b".into(),
                action: "open".into(),
                blur: true,
            }
        );
        panel.focus();
        panel.selected = 0;
        assert_eq!(
            panel.handle_key(&KeyEvent {
                code: "Up".into(),
                modifiers: 0
            }),
            PanelAction::Blur
        );
    }
}
