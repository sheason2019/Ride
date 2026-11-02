use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::text::truncate_to_display_width;
use crate::theme::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteConfirm {
    pub agent_id: String,
    pub name: String,
    pub delete_selected: bool,
    pub pending: bool,
    pub error: Option<String>,
}

impl DeleteConfirm {
    pub fn new(agent_id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            name: name.into(),
            delete_selected: false,
            pending: false,
            error: None,
        }
    }

    pub fn select_prev(&mut self) {
        self.delete_selected = !self.delete_selected;
    }

    pub fn select_next(&mut self) {
        self.delete_selected = !self.delete_selected;
    }

    pub fn selected_is_delete(&self) -> bool {
        self.delete_selected
    }

    pub fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let w = width.max(1);
        let accent_bold = Style::new().fg(RIDE_ORANGE).bold();
        let warn = Style::new().fg(TOOL_WARN_FG).bold();
        let text = Style::new().fg(TEXT_FG);
        let muted = Style::new().fg(MUTED_FG);

        let mut lines = Vec::new();
        if let Some(err) = &self.error {
            let msg =
                truncate_to_display_width(&format!("delete failed: {err}"), w.saturating_sub(2));
            lines.push(Line::from(vec![
                Span::styled(" ", muted),
                Span::styled(msg, muted),
            ]));
        }
        if self.pending {
            return Vec::new();
        }

        let title = format!(
            "Delete agent {}?",
            truncate_to_display_width(&format!("\"{}\"", self.name), w.saturating_sub(6))
        );
        lines.push(Line::from(Span::styled(
            format!(
                "─ {title} {}",
                "─".repeat(w.saturating_sub(title.width() + 3))
            ),
            accent_bold,
        )));

        for (label, i) in [("Cancel", 0), ("Delete", 1)] {
            let is_selected = self.delete_selected as usize == i;
            let label_style = if is_selected {
                if i == 1 { warn } else { accent_bold }
            } else {
                text
            };
            lines.push(Line::from(vec![
                Span::styled(if is_selected { "→ " } else { "  " }, accent_bold),
                Span::styled(label, label_style),
            ]));
        }
        lines.push(Line::from(Span::styled(
            " ↑↓ select · Enter confirm · y delete · Esc/n cancel",
            muted,
        )));
        lines
    }
}
