use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_std_types::view::SenderView;

use crate::text::{body_width, lead_span, with_lead, wrapped};
use crate::theme::{BG, MUTED_FG, RIDE_ORANGE};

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

/// The pictures a message carried: one `[image]` stand-in a line, each in
/// the column the words stand in. The lead is blank instead of the diamond
/// the message's first line opens on, the same width, so a picture never
/// falls back to the block's edge.
pub fn image_lines(count: usize) -> Vec<Line<'static>> {
    let muted = Style::new().fg(MUTED_FG).bg(BG);
    (0..count)
        .map(|_| Line::from(vec![lead_span(None, BG), Span::styled("[image]", muted)]))
        .collect()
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

    /// A picture's stand-in takes the message's own lead, blank, so it lines
    /// up under the words instead of the block's edge.
    #[test]
    fn pictures_take_the_messages_lead() {
        let out = image_lines(2);
        assert_eq!(out.len(), 2, "one line a picture: {out:?}");
        assert_eq!(
            text_of(&out),
            format!("{0}[image]\n{0}[image]", " ".repeat(3)),
            "each picture starts where the words do"
        );
        let words = lines("hi", None, 40);
        let front = |line: &Line<'_>| {
            line.spans
                .iter()
                .take(1)
                .map(|span| span.content.to_string())
                .collect::<String>()
        };
        assert_eq!(
            front(&out[0]).chars().count(),
            front(&words[0]).chars().count(),
            "the lead is as wide as the diamond's"
        );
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
