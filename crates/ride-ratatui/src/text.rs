use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

pub const CONTENT_PAD: usize = 1;

pub fn tildify_with(path: &str, home: &str) -> String {
    if !home.is_empty() {
        if let Some(rest) = path.strip_prefix(home) {
            if rest.is_empty() || rest.starts_with('/') {
                return format!("~{rest}");
            }
        }
    }
    path.to_string()
}

pub fn tildify(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) => tildify_with(path, &home),
        Err(_) => path.to_string(),
    }
}

pub fn wrap_chunks(text: &str, max_cols: usize) -> Vec<String> {
    let text = text.replace('\t', "    ");
    if max_cols == 0 {
        return vec![text];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    for ch in text.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if cw == 0 {
            cur.push(ch);
            continue;
        }
        if cur_w + cw > max_cols && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        if cw > max_cols && cur.is_empty() {
            out.push(ch.to_string());
            continue;
        }
        cur.push(ch);
        cur_w += cw;
    }
    if !cur.is_empty() || out.is_empty() {
        out.push(cur);
    }
    out
}

pub fn visual_row_count(input: &str, width: usize) -> usize {
    input
        .split('\n')
        .map(|hard| wrap_chunks(hard, width).len())
        .sum::<usize>()
        .max(1)
}

pub fn truncate_to_display_width(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw > width {
            break;
        }
        out.push(ch);
        used += cw;
    }
    if used < width {
        out.push_str(&" ".repeat(width - used));
    }
    out
}

/// `text` cut by `wrap_chunks` at `width`, hard newlines kept; rows after the
/// first are indented by `hanging`.
pub fn wrapped(text: &str, width: usize, style: Style, hanging: usize) -> Vec<Line<'static>> {
    let body_width = width.saturating_sub(hanging).max(1);
    let indent = " ".repeat(hanging);
    let mut out = Vec::new();
    let mut first_visual_row = true;
    for hard in text.split('\n') {
        let chunks = if hard.is_empty() {
            vec![String::new()]
        } else {
            wrap_chunks(hard, body_width)
        };
        for chunk in chunks {
            let lead = if first_visual_row {
                ""
            } else {
                indent.as_str()
            };
            out.push(Line::from(Span::styled(format!("{lead}{chunk}"), style)));
            first_visual_row = false;
        }
    }
    if out.is_empty() {
        out.push(Line::from(Span::styled(String::new(), style)));
    }
    out
}

/// A tool's time budget as a label: whole seconds below a minute ("10s"),
/// minutes and the remainder above it ("5min", "3min4s").
pub fn format_timeout_ms(ms: u64) -> String {
    let secs = ms / 1000;
    if secs < 60 {
        return format!("{secs}s");
    }
    let (mins, rem) = (secs / 60, secs % 60);
    if rem == 0 {
        format!("{mins}min")
    } else {
        format!("{mins}min{rem}s")
    }
}

/// How long a thought or a call took, in the unit that reads best:
/// milliseconds under a second, then seconds with one decimal, minutes and
/// hours, each with the next unit under it while it has one. The same shape
/// the GUI clock shows.
pub fn format_elapsed(ms: i64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let secs = ms / 1000;
    if secs < 60 {
        let tenths = (ms + 50) / 100;
        return format!("{}.{}s", tenths / 10, tenths % 10);
    }
    let mins = secs / 60;
    if mins < 60 {
        let rest = secs % 60;
        return if rest == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {rest}s")
        };
    }
    let hours = mins / 60;
    let rest = mins % 60;
    if rest == 0 {
        format!("{hours}h")
    } else {
        format!("{hours}h {rest}m")
    }
}

/// A blank line painted in the chat's background.
pub fn blank_line(width: usize) -> Line<'static> {
    Line::from(Span::styled(
        " ".repeat(width.max(1)),
        Style::default().bg(crate::theme::BG),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn budget_uses_whole_seconds_below_a_minute() {
        assert_eq!(format_timeout_ms(10_000), "10s");
        assert_eq!(format_timeout_ms(300_000), "5min");
        assert_eq!(format_timeout_ms(184_000), "3min4s");
    }

    #[test]
    fn elapsed_reads_in_the_unit_that_fits() {
        assert_eq!(format_elapsed(450), "450ms");
        assert_eq!(format_elapsed(500), "500ms");
        assert_eq!(format_elapsed(4_200), "4.2s");
        assert_eq!(format_elapsed(36_360), "36.4s");
        assert_eq!(format_elapsed(10_000), "10.0s");
        assert_eq!(format_elapsed(59_990), "60.0s");
        assert_eq!(format_elapsed(120_000), "2m");
        assert_eq!(format_elapsed(184_000), "3m 4s");
        assert_eq!(format_elapsed(61_000), "1m 1s");
        assert_eq!(format_elapsed(7_200_000), "2h");
        assert_eq!(format_elapsed(9_060_000), "2h 31m");
        assert_eq!(format_elapsed(3_661_000), "1h 1m");
    }

    #[test]
    fn width_delegates_to_the_unicode_tables() {
        assert_eq!(
            UnicodeWidthChar::width('\u{26A0}'),
            Some(1),
            "neutral without a selector"
        );
        assert_eq!(
            UnicodeWidthStr::width("\u{26A0}\u{FE0F}"),
            2,
            "VS16 forces emoji presentation"
        );
        assert_eq!(UnicodeWidthChar::width('\u{2705}'), Some(2), "EAW wide");
        assert_eq!(UnicodeWidthChar::width('\u{4E2D}'), Some(2), "CJK");
        assert_eq!(UnicodeWidthChar::width('a'), Some(1));
        assert_eq!(UnicodeWidthStr::width("71 + 2 \u{2705}"), 9);
    }

    fn wrap_row_total(input: &str, width: usize) -> usize {
        input.split('\n').map(|h| wrap_chunks(h, width).len()).sum()
    }

    #[test]
    fn tildify_strips_home_at_boundary() {
        assert_eq!(
            tildify_with("/Users/bob/workspace", "/Users/bob"),
            "~/workspace"
        );
        assert_eq!(tildify_with("/Users/bob", "/Users/bob"), "~");
        assert_eq!(
            tildify_with("/Users/bobby/x", "/Users/bob"),
            "/Users/bobby/x",
            "must not strip mid-segment"
        );
        assert_eq!(tildify_with("/opt/ws", "/Users/bob"), "/opt/ws");
    }

    #[test]
    fn visual_row_count_matches_wrap_chunks_mixed_width() {
        for width in 1..=6 {
            for input in ["a你b", "你a你", "ab你cd", "a\tb", "", "a\nb", "a\n", "\n"] {
                assert_eq!(
                    visual_row_count(input, width),
                    wrap_row_total(input, width),
                    "mismatch for {input:?} @ width {width}"
                );
            }
        }
    }
}
