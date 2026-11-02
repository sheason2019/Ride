//! The inbox panel: what the agent has been asked and has not yet taken in,
//! a line each, the newest last and the earliest folded away.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ride_daemon::view::InboxLine;
use unicode_width::UnicodeWidthStr;

use crate::text::{CONTENT_PAD, truncate_to_display_width};
use crate::theme::*;

const MAX_VISIBLE_ITEMS: usize = 3;

/// Shown beside the newest, the one Up takes back.
const HINT: &str = "  ↑ edit";

pub fn height(items: &[InboxLine]) -> u16 {
    (items.len().min(MAX_VISIBLE_ITEMS) + usize::from(items.len() > MAX_VISIBLE_ITEMS)) as u16
}

pub fn render(items: &[InboxLine], frame: &mut Frame, area: Rect) {
    frame.render_widget(Paragraph::new(lines(items, area.width as usize)), area);
}

fn lines(items: &[InboxLine], width: usize) -> Vec<Line<'static>> {
    let pad = || Span::raw(" ".repeat(CONTENT_PAD));
    let arrow = || Span::styled("↳ ", Style::new().fg(MUTED_FG));
    let room = width.saturating_sub(2 * CONTENT_PAD + 2);

    let earlier = items.len().saturating_sub(MAX_VISIBLE_ITEMS);
    let mut lines = Vec::new();
    if earlier > 0 {
        let text = fit(&format!("… {earlier} earlier"), room);
        lines.push(Line::from(vec![
            pad(),
            arrow(),
            Span::styled(text, Style::new().fg(MUTED_FG)),
        ]));
    }
    for (i, item) in items.iter().enumerate().skip(earlier) {
        let hint = if i + 1 == items.len() { HINT } else { "" };
        let text = fit(&preview(item), room.saturating_sub(hint.width()));
        lines.push(Line::from(vec![
            pad(),
            arrow(),
            Span::styled(text, Style::new().fg(THINKING_FG)),
            Span::styled(hint, Style::new().fg(MUTED_FG)),
        ]));
    }
    lines
}

/// The item on one line: its words, every break between them a space.
fn preview(item: &InboxLine) -> String {
    if item.kind == "control" {
        if let Some(action) = item.action.as_deref() {
            return crate::chat::control::from_name(action)
                .map(crate::chat::control::label)
                .unwrap_or(action)
                .to_string();
        }
    }
    item.text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` as exactly `width` columns: cut with `…`, or padded.
fn fit(text: &str, width: usize) -> String {
    if text.width() <= width {
        return truncate_to_display_width(text, width);
    }
    truncate_to_display_width(text, width.saturating_sub(1)) + "…"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(text: &str) -> InboxLine {
        InboxLine {
            kind: "prompt".into(),
            action: None,
            text: text.to_string(),
        }
    }

    fn rendered(items: &[InboxLine], width: usize) -> Vec<String> {
        let lines = lines(items, width);
        (lines.iter())
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn height_zero_when_empty() {
        assert_eq!(height(&[]), 0);
    }

    #[test]
    fn a_long_message_takes_one_line_cut_to_the_width() {
        let items = [prompt(&format!("first line\n{}", "x".repeat(400)))];
        let rows = rendered(&items, 30);
        assert_eq!(height(&items), 1);
        assert_eq!(rows, [format!(" ↳ first line {}…  ↑ edit", "x".repeat(6))]);
        assert_eq!(rows[0].width(), 29);
    }

    #[test]
    fn the_newest_are_shown_and_the_earliest_folded() {
        let items: Vec<_> = (1..=5).map(|n| prompt(&format!("m{n}"))).collect();
        let rows = rendered(&items, 20);
        assert_eq!(height(&items), 4);
        assert_eq!(
            rows,
            [
                format!(" ↳ … 2 earlier{}", " ".repeat(5)),
                format!(" ↳ m3{}", " ".repeat(14)),
                format!(" ↳ m4{}", " ".repeat(14)),
                format!(" ↳ m5{}  ↑ edit", " ".repeat(6)),
            ]
        );
    }
}
