use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::framed_list::{Item, Row};
use crate::text::truncate_to_display_width;
use crate::theme::{BG, MUTED_FG, RIDE_ORANGE, TEXT_FG};

/// The picker's "new agent" row: the entry that names an agent before it is
/// created. An empty name is allowed — the daemon then generates one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAgentForm {
    pub name: String,
    pub pending: bool,
    pub error: Option<String>,
}

impl NewAgentForm {
    pub fn new() -> Self {
        Self {
            name: String::new(),
            pending: false,
            error: None,
        }
    }

    pub fn type_char(&mut self, c: char) {
        self.name.push(c);
    }

    pub fn backspace(&mut self) {
        self.name.pop();
    }
}

impl Default for NewAgentForm {
    fn default() -> Self {
        Self::new()
    }
}

/// The trailing row of the agent list, past the last agent.
pub fn new_agent_row() -> Item {
    vec![Row::new(vec![Span::styled(
        "+ new agent".to_string(),
        Style::new().fg(MUTED_FG).bg(BG),
    )])]
}

impl NewAgentForm {
    pub fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let w = width.max(1);
        let accent_bold = Style::new().fg(RIDE_ORANGE).bold();
        let text = Style::new().fg(TEXT_FG);
        let muted = Style::new().fg(MUTED_FG);

        let mut lines = Vec::new();
        if let Some(err) = &self.error {
            let msg =
                truncate_to_display_width(&format!("create failed: {err}"), w.saturating_sub(2));
            lines.push(Line::from(vec![
                Span::styled(" ", muted),
                Span::styled(msg, muted),
            ]));
        }
        if self.pending {
            return Vec::new();
        }

        let title = "New agent";
        lines.push(Line::from(Span::styled(
            format!(
                "─ {title} {}",
                "─".repeat(w.saturating_sub(title.width() + 3))
            ),
            accent_bold,
        )));
        // The picker hides the terminal caret; a bar stands in for it.
        let typed = truncate_to_display_width(&format!("{}▏", self.name), w.saturating_sub(9));
        lines.push(Line::from(vec![
            Span::styled(" name: ", text),
            Span::styled(typed, text),
        ]));
        lines.push(Line::from(Span::styled(
            " Enter create · Esc cancel · an empty name is generated",
            muted,
        )));
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_keeps_its_place_above_the_form() {
        let mut form = NewAgentForm::new();
        form.error = Some("name taken".into());
        let lines = form.lines(40);
        let text: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert!(text[0].contains("create failed: name taken"));
        assert!(text[1].starts_with("─ New agent"));
        assert!(text[2].starts_with(" name: "));
        assert!(text[3].contains("Enter create"));
    }

    #[test]
    fn a_pending_create_says_nothing() {
        let mut form = NewAgentForm::new();
        form.name = "bob".into();
        form.pending = true;
        assert!(form.lines(40).is_empty());
    }
}
