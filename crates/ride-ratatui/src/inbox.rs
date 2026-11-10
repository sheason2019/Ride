//! The inbox panel: what the agent has been asked and has not yet taken in,
//! a line each, the newest last and the earliest folded away.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ride_daemon::view::InboxLine;

use crate::chat::{control, user_prompt};
use crate::text::{body_width, with_lead, wrapped};
use crate::theme::*;

const MAX_VISIBLE_ITEMS: usize = 3;

/// Shown beside the newest, the one Up takes back.
const HINT: &str = "  ↑ edit";

pub fn height(items: &[InboxLine], width: usize) -> u16 {
    if items.is_empty() {
        return 0;
    }
    let earlier = items.len().saturating_sub(MAX_VISIBLE_ITEMS);
    let shown = items.iter().skip(earlier);
    let rows: usize = shown.map(|item| one(item, width, "", width).len()).sum();
    // The blank line the queue sits on, above the composer.
    (rows + usize::from(earlier > 0) + 1) as u16
}

pub fn render(items: &[InboxLine], frame: &mut Frame, area: Rect) {
    frame.render_widget(Paragraph::new(lines(items, area.width as usize)), area);
}

/// The message exactly as the chat draws it once taken in — the same wrap,
/// the same mark, the same control line — only dimmed while it waits, and
/// the newest told it can be taken back.
fn lines(items: &[InboxLine], width: usize) -> Vec<Line<'static>> {
    let earlier = items.len().saturating_sub(MAX_VISIBLE_ITEMS);
    let mut out = Vec::new();
    if earlier > 0 {
        let muted = Style::new().fg(MUTED_FG).bg(BG);
        out.extend(with_lead(
            wrapped(&format!("… {earlier} earlier"), body_width(width), muted, 0),
            Some(("↳", muted)),
            BG,
        ));
    }
    for (i, item) in items.iter().enumerate().skip(earlier) {
        let hint = if i + 1 == items.len() { HINT } else { "" };
        out.extend(one(item, width, hint, width));
    }
    // One blank line under the queue: once taken in, the message sits at
    // the chat's own edge, and the gap keeps the composer off it.
    out.push(crate::text::blank_line(width));
    out
}

/// One waiting item, in the chat's own shape. The take-back hint, when
/// there is one, stands at the row's far right.
fn one(item: &InboxLine, body: usize, hint: &str, width: usize) -> Vec<Line<'static>> {
    let waiting = Style::new().fg(THINKING_FG);
    let mut drawn = if item.kind == "control" {
        item.action
            .as_deref()
            .map_or_else(|| Vec::new(), |action| control::lines_of(action, body))
    } else {
        user_prompt::styled(&item.text, None, waiting, body)
    };
    if !hint.is_empty() {
        if let Some(last) = drawn.last_mut() {
            let used: usize = last
                .spans
                .iter()
                .map(|s| unicode_width::UnicodeWidthStr::width(s.content.as_ref()))
                .sum();
            let room = width.saturating_sub(used + unicode_width::UnicodeWidthStr::width(hint));
            last.spans.push(Span::raw(" ".repeat(room)));
            last.spans
                .push(Span::styled(hint.to_string(), Style::new().fg(MUTED_FG)));
        }
    }
    drawn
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

    fn control(action: &str) -> InboxLine {
        InboxLine {
            kind: "control".into(),
            action: Some(action.into()),
            text: String::new(),
        }
    }

    fn rendered(items: &[InboxLine], width: usize) -> Vec<String> {
        lines(items, width)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn height_zero_when_empty() {
        assert_eq!(height(&[], 80), 0);
    }

    /// A waiting message reads as the chat will read it once taken in:
    /// the same wrap, the same diamond — dimmed while it waits.
    #[test]
    fn a_waiting_message_reads_as_the_chat_will() {
        let items = [prompt("hello there")];
        let rows = rendered(&items, 40);
        assert_eq!(
            rows,
            [
                format!(" ◆ hello there{}↑ edit", " ".repeat(20)),
                "                                        ".to_string()
            ]
        );
    }

    /// A long message wraps to the width, exactly as the chat wraps it,
    /// and the newest ends with its take-back hint.
    #[test]
    fn a_long_message_wraps_as_the_chat_wraps_it() {
        let items = [prompt(&format!("first line\n{}", "x".repeat(60)))];
        let rows = rendered(&items, 30);
        assert!(rows.len() >= 2, "wrapped, not cut: {rows:?}");
        assert!(rows[0].contains("◆ first line"), "{rows:?}");
        assert!(
            rows.iter()
                .take(rows.len() - 1)
                .last()
                .unwrap()
                .ends_with("↑ edit"),
            "{rows:?}"
        );
        assert!(
            rows.last().unwrap().trim().is_empty(),
            "a blank line closes the queue: {:?}",
            rows.last()
        );
    }

    /// A control reads the line the chat gives it, not a name of its own.
    #[test]
    fn a_control_reads_the_line_the_chat_gives_it() {
        let items = [control("story_start")];
        let rows = rendered(&items, 40);
        assert_eq!(
            rows,
            [
                format!(" story started{}↑ edit", " ".repeat(20)),
                "                                        ".to_string()
            ]
        );
    }

    /// The earliest fold away, and the count says how many.
    #[test]
    fn the_newest_are_shown_and_the_earliest_folded() {
        let items: Vec<_> = (1..=5).map(|n| prompt(&format!("m{n}"))).collect();
        let rows = rendered(&items, 40);
        assert_eq!(
            rows,
            [
                " ↳ … 2 earlier".to_string(),
                " ◆ m3".to_string(),
                " ◆ m4".to_string(),
                format!(" ◆ m5{}↑ edit", " ".repeat(29)),
                "                                        ".to_string(),
            ]
        );
    }
}
