use chrono::{DateTime, Utc};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_daemon::view::ChatPart;

use crate::text::{CONTENT_PAD, format_elapsed};
use crate::theme::{BG, MD_THINKING, THINKING_FG};

/// The time a thought has taken, worked out from when it began and when it
/// gave way: while its record is still being written, the clock of the
/// moment it is drawn; once that record has ended without the thought's own
/// ending kept — an interrupted run left it open — nothing, rather than a
/// clock that goes on walking with no run behind it.
fn elapsed_label(part: &ChatPart, writing: bool) -> Option<String> {
    let started = part
        .started_at
        .as_deref()
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())?
        .with_timezone(&Utc);
    let ended = match part
        .ended_at
        .as_deref()
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
    {
        Some(at) => at.with_timezone(&Utc),
        None if writing => Utc::now(),
        None => return None,
    };
    let ms = ended.signed_duration_since(started).num_milliseconds();
    (ms > 0).then(|| format_elapsed(ms))
}

pub fn lines(part: &ChatPart, width: usize, open: bool, writing: bool) -> Vec<Line<'static>> {
    let style = Style::new().fg(THINKING_FG).bg(BG);
    let arrow = if open { "▾" } else { "▸" };
    let title = match elapsed_label(part, writing) {
        Some(elapsed) => format!("{}{arrow} THINKING · {elapsed}", " ".repeat(CONTENT_PAD)),
        None => format!("{}{arrow} THINKING", " ".repeat(CONTENT_PAD)),
    };
    let mut out = vec![Line::from(Span::styled(title, style))];
    if open {
        // The body sits under the title's first letter, past the arrow and
        // the space behind it, so it is rendered two columns narrower and
        // each line is given them back as a lead.
        let body = crate::markdown::render_lines_styled(
            part.text.as_deref().unwrap_or_default(),
            width.saturating_sub(2).max(1),
            MD_THINKING,
        );
        out.extend(
            body.into_iter()
                .filter(|line| !line.spans.is_empty())
                .map(|mut line| {
                    line.spans.insert(0, Span::styled("  ", style));
                    line
                }),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(started: Option<&str>, ended: Option<&str>, gave_way: bool) -> ChatPart {
        ChatPart {
            kind: "thinking".into(),
            text: Some("a thought".into()),
            started_at: started.map(str::to_string),
            ended_at: ended.map(str::to_string),
            ended: gave_way,
            ..Default::default()
        }
    }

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
    fn a_ended_thought_carries_its_whole_time() {
        let part = part(
            Some("2026-10-25T02:00:00.000Z"),
            Some("2026-10-25T02:00:04.200Z"),
            true,
        );
        let text = text_of(&lines(&part, 80, false, false));
        assert!(text.contains("THINKING · 4.2s"), "{text}");
    }

    #[test]
    fn a_thought_of_a_written_record_reads_the_moment() {
        let part = part(Some("2026-10-25T02:00:00.000Z"), None, false);
        let text = text_of(&lines(&part, 80, false, true));
        assert!(text.contains("THINKING · "), "{text}");
    }

    #[test]
    fn a_thought_an_interrupt_left_open_stays_still() {
        // The record ended cut with no ending of the thought kept: the
        // header holds still, the same however many frames pass.
        let part = part(Some("2026-10-25T02:00:00.000Z"), None, false);
        let first = text_of(&lines(&part, 80, false, false));
        std::thread::sleep(std::time::Duration::from_millis(10));
        let again = text_of(&lines(&part, 80, false, false));
        assert_eq!(first, " ▸ THINKING", "{first}");
        assert_eq!(first, again);
    }

    #[test]
    fn a_thought_without_moments_stays_plain() {
        let text = text_of(&lines(&part(None, None, false), 80, false, false));
        assert_eq!(text, " ▸ THINKING");
    }

    #[test]
    fn an_open_thought_shows_its_body() {
        let part = part(None, None, false);
        let text = text_of(&lines(&part, 80, true, false));
        assert!(text.contains("a thought"), "{text}");
    }
}
