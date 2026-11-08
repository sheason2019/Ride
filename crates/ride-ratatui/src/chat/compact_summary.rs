use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::markdown;
use crate::text::CONTENT_PAD;
use crate::theme::{BG, RIDE_ORANGE, RIDE_ORANGE_DIM, TEXT_FG};

/// The summary a compaction replaced the history before it with, or is
/// replacing it with: it closes once `done`.
pub fn lines(text: &str, width: usize, done: bool) -> Vec<Line<'static>> {
    let accent = Style::new().fg(RIDE_ORANGE).bg(BG);
    let dim = Style::new().fg(RIDE_ORANGE_DIM).bg(BG);
    let rule = |label: &str| {
        let label_w = unicode_width::UnicodeWidthStr::width(label);
        Line::from(vec![
            Span::styled("─", dim),
            Span::styled(format!(" {label} "), accent),
            Span::styled("─".repeat(width.saturating_sub(label_w + 3)), dim),
        ])
    };

    let mut out = vec![rule("Conversation Compact Start")];
    out.push(Line::from(Span::styled(" ".repeat(width), dim)));
    let mut body = markdown::render_lines_at(text, width, markdown_theme(), CONTENT_PAD);
    body.retain(|l| !l.spans.is_empty());
    if body.is_empty() {
        body.push(Line::from(""));
    }
    out.extend(body);
    if done {
        out.push(Line::from(Span::styled(" ".repeat(width), dim)));
        out.push(rule("Conversation Compact Completed"));
    }
    out
}

fn markdown_theme() -> crate::theme::MarkdownTheme {
    crate::theme::MarkdownTheme {
        text_fg: TEXT_FG,
        heading_fg: RIDE_ORANGE,
        inline_code_fg: RIDE_ORANGE_DIM,
        inline_code_bg: BG,
        code_block_fg: crate::theme::MUTED_FG,
        code_block_bg: BG,
        link_fg: crate::theme::RIDE_ORANGE_DIM,
        quote_fg: crate::theme::THINKING_FG,
        border: RIDE_ORANGE_DIM,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn the_rules_run_the_full_width() {
        let lines = lines("## Goal", 40, true);
        let text =
            |line: &Line<'_>| -> String { line.spans.iter().map(|s| s.content.as_ref()).collect() };
        let (first, last) = (text(&lines[0]), text(lines.last().unwrap()));
        assert_eq!(first.width(), 40, "{first:?}");
        assert_eq!(last.width(), 40, "{last:?}");
    }
}
