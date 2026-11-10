use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_daemon::view::SenderView;

use crate::text::{body_width, lead_span, with_lead, wrapped};
use crate::theme::{BG, RIDE_ORANGE};

/// A user's message, drawn like a reply's prose: its sender named above,
/// then what they said, opening on a filled diamond where a reply
/// opens on its circle.
pub fn lines(body: &str, info_label: Option<String>, width: usize) -> Vec<Line<'static>> {
    styled(body, info_label, Style::new().fg(RIDE_ORANGE), width)
}

/// The same message in any colour: the chat reads it in the user's own,
/// the inbox reads it dimmed while it waits to be taken in.
pub fn styled(
    body: &str,
    info_label: Option<String>,
    accent: Style,
    width: usize,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    if let Some(label) = info_label {
        // Chrome carries no background: the lead's blank, then the label,
        // no trailing fill.
        out.push(Line::from(vec![
            lead_span(None, BG),
            Span::styled(label, accent),
        ]));
    }
    // The whole message reads in the mark's colour — the user's side of
    // the talk — set against the white a reply answers in.
    let side = accent.bg(BG);
    out.extend(with_lead(
        wrapped(body, body_width(width), side, 0),
        Some(("◆", side)),
        BG,
    ));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(lines: &[Line<'_>]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_message_opens_on_a_diamond() {
        let out = lines("hello", None, 40);
        assert_eq!(out.len(), 1, "no bubble chrome: {out:?}");
        assert!(text_of(&out).starts_with(" ◆ hello"), "{out:?}");
    }

    #[test]
    fn info_label_adds_chrome_row() {
        let out = lines("hi", Some("client:abc · 12:00".into()), 40);
        assert_eq!(out.len(), 2, "chrome row plus the message");
        assert!(text_of(&out).contains("client:abc · 12:00"));
        assert!(
            text_of(&out).contains("◆ hi"),
            "the message still opens on its diamond"
        );
    }
}
