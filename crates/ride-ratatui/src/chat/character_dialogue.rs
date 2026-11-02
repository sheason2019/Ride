use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::text::{CONTENT_PAD, wrapped};
use crate::theme::{BG, RIDE_ORANGE};

/// One speech: its name, then its body, with the cursor while it is written.
pub fn say_lines(name: &str, body: &str, writing: bool, width: usize) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    if !name.is_empty() {
        let style = Style::new()
            .fg(RIDE_ORANGE)
            .bg(BG)
            .add_modifier(Modifier::BOLD);
        out.extend(
            wrapped(name, width.saturating_sub(CONTENT_PAD).max(1), style, 0)
                .into_iter()
                .map(|line| {
                    let mut spans = vec![Span::styled(" ".repeat(CONTENT_PAD), style)];
                    spans.extend(line.spans);
                    Line::from(spans)
                }),
        );
    }
    let body = if writing {
        format!("{body}▍")
    } else {
        body.to_string()
    };
    out.extend(crate::markdown::render_lines(&body, width));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line]) -> String {
        lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_speech_shows_its_name_and_body() {
        let rendered = say_lines("Alice", "**Hello**", false, 40);
        let content = text(&rendered);
        assert!(content.contains("Alice") && content.contains("Hello"));
        assert!(!content.contains('▍'));
        assert!(rendered.iter().all(|l| l.width() <= 40));
    }

    #[test]
    fn a_speech_still_written_keeps_the_cursor() {
        let rendered = say_lines("Bob", "Hi", true, 40);
        assert!(text(&rendered).contains("Hi▍"));
        assert_eq!(text(&rendered).matches('▍').count(), 1);
    }
}
