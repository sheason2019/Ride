use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_daemon::view::SenderView;

use crate::text::{CONTENT_PAD, wrapped};
use crate::theme::{RIDE_ORANGE, USER_BG, USER_FG};
use unicode_width::UnicodeWidthStr;

pub fn lines(body: &str, info_label: Option<String>, width: usize) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    if let Some(label) = info_label {
        let accent = Style::new().fg(RIDE_ORANGE);
        // Chrome carries no background: the label alone, no trailing fill.
        out.push(Line::from(Span::styled(label, accent)));
    }
    out.extend(bubble_lines(body, width));
    out
}

/// Who sent a prompt and when, in the sender's local time.
pub fn info_chrome_label(sender: &SenderView) -> String {
    let at = sender
        .sent_at
        .as_deref()
        .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
        .map(|at| {
            at.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        });
    match at {
        Some(at) => format!("{} · {at}", sender.label),
        None => sender.label.clone(),
    }
}

fn bubble_lines(text: &str, width: usize) -> Vec<Line<'static>> {
    let ts = Style::new().fg(USER_FG).bg(USER_BG);
    let blank = || Line::from(Span::styled(" ".repeat(width.max(1)), ts));
    let body = wrapped(text, width.saturating_sub(CONTENT_PAD).max(1), ts, 0)
        .into_iter()
        .map(|l| {
            let mut spans = vec![Span::styled(" ".repeat(CONTENT_PAD), ts)];
            spans.extend(l.spans);
            let line = Line::from(spans);
            let content: String = line.spans.iter().map(|s| s.content.clone()).collect();
            let used = content.as_str().width();
            if used < width {
                let mut spans = line.spans;
                spans.push(Span::styled(" ".repeat(width - used), ts));
                return Line::from(spans);
            }
            line
        });
    std::iter::once(blank())
        .chain(body)
        .chain(std::iter::once(blank()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(lines: &[Line<'_>]) -> String {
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
    fn plain_bubble_without_info() {
        let out = lines("hello", None, 40);
        assert_eq!(out.len(), 3, "blank, body, blank");
    }

    #[test]
    fn info_label_adds_chrome_row() {
        let out = lines("hi", Some("client:abc · 12:00".into()), 40);
        assert_eq!(out.len(), 4, "chrome row plus the bubble");
        assert!(text_of(&out).contains("client:abc · 12:00"));
    }
}
