use std::sync::Arc;

use chrono::{DateTime, Utc};
use ratatui::text::{Line, Span};
use ride_std_types::view::ThinkingPart;

use crate::component::{TuiTone, compile, thinking_node};
use crate::text::{CONTENT_PAD, format_elapsed};

/// The time a thought has taken, worked out from when it began and when it
/// gave way: while its record is still being written, the clock of the
/// moment it is drawn; once that record has ended without the thought's own
/// ending kept — an interrupted run left it open — nothing, rather than a
/// clock that goes on walking with no run behind it.
fn elapsed_label(part: &ThinkingPart, writing: bool) -> Option<String> {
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

pub fn lines(
    part: &ThinkingPart,
    index: usize,
    width: usize,
    open: bool,
    writing: bool,
) -> Vec<Line<'static>> {
    let elapsed = elapsed_label(part, writing);
    let node = thinking_node(part.text.as_str(), elapsed.as_deref(), index, open);
    compile(&node, width).lines
}

/// The block's first line alone — `▸ THINKING · 4.2s`, the arrow and the
/// seconds, none of the body: what a clock tick swaps into a cached block
/// instead of re-wrapping the thought beneath it.
pub fn header_line(part: &ThinkingPart, open: bool, writing: bool) -> Line<'static> {
    let arrow = if open { "▾ " } else { "▸ " };
    let header = match elapsed_label(part, writing) {
        Some(elapsed) => format!("THINKING · {elapsed}"),
        None => "THINKING".to_string(),
    };
    Line::from(vec![
        Span::styled(
            format!("{}{arrow}", " ".repeat(CONTENT_PAD)),
            TuiTone::Thinking.style(false),
        ),
        Span::styled(header, TuiTone::Thinking.style(false)),
    ])
}

/// A clock tick's cheap swap: the cached block's body stands and its header
/// line — the seconds — is made fresh, the whole block back as one slice.
pub fn refreshed_lines(
    prev: &[Line<'static>],
    part: &ThinkingPart,
    open: bool,
    writing: bool,
) -> Arc<[Line<'static>]> {
    let mut lines = Vec::with_capacity(prev.len().max(1));
    lines.push(header_line(part, open, writing));
    if let Some(rest) = prev.get(1..) {
        lines.extend_from_slice(rest);
    }
    lines.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(started: Option<&str>, ended: Option<&str>, gave_way: bool) -> ThinkingPart {
        ThinkingPart {
            text: "a thought".into(),
            started_at: started.map(str::to_string),
            ended_at: ended.map(str::to_string),
            ended: gave_way,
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
        let text = text_of(&lines(&part, 0, 80, false, false));
        assert!(text.contains("THINKING · 4.2s"), "{text}");
    }

    #[test]
    fn a_thought_of_a_written_record_reads_the_moment() {
        let part = part(Some("2026-10-25T02:00:00.000Z"), None, false);
        let text = text_of(&lines(&part, 0, 80, false, true));
        assert!(text.contains("THINKING · "), "{text}");
    }

    #[test]
    fn a_thought_an_interrupt_left_open_stays_still() {
        // The record ended cut with no ending of the thought kept: the
        // header holds still, the same however many frames pass.
        let part = part(Some("2026-10-25T02:00:00.000Z"), None, false);
        let first = text_of(&lines(&part, 0, 80, false, false));
        std::thread::sleep(std::time::Duration::from_millis(10));
        let again = text_of(&lines(&part, 0, 80, false, false));
        assert_eq!(first, " ▸ THINKING", "{first}");
        assert_eq!(first, again);
    }

    #[test]
    fn a_thought_without_moments_stays_plain() {
        let text = text_of(&lines(&part(None, None, false), 0, 80, false, false));
        assert_eq!(text, " ▸ THINKING");
    }

    #[test]
    fn an_open_thought_shows_its_body() {
        let part = part(None, None, false);
        let text = text_of(&lines(&part, 0, 80, true, false));
        assert!(text.contains("a thought"), "{text}");
    }
}
