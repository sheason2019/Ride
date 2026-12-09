use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub const CONTENT_PAD: usize = 1;

pub fn tildify_with(path: &str, home: &str) -> String {
    if !home.is_empty()
        && let Some(rest) = path.strip_prefix(home)
        && (rest.is_empty() || rest.starts_with('/'))
    {
        return format!("~{rest}");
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

/// Truncates `text` so its display width is at most `width`, without padding.
pub fn clip_display_width(text: &str, width: usize) -> String {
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
    out
}

pub fn truncate_to_display_width(text: &str, width: usize) -> String {
    let mut out = clip_display_width(text, width);
    let used = unicode_width::UnicodeWidthStr::width(out.as_str());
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

/// A blank line painted in `bg`.
pub fn blank_line_bg(width: usize, bg: Color) -> Line<'static> {
    Line::from(Span::styled(
        " ".repeat(width.max(1)),
        Style::default().bg(bg),
    ))
}

/// A blank line painted in the chat's default background.
pub fn blank_line(width: usize) -> Line<'static> {
    blank_line_bg(width, crate::theme::BG)
}

/// The width of the lead every body line carries past the block's edge:
/// the column a fold's arrow or a reply's circle opens on, and the space
/// behind it. A body's text starts at `CONTENT_PAD + LEAD`.
pub const LEAD: usize = 2;

/// The width left for a body line's own content.
pub fn body_width(width: usize) -> usize {
    width.saturating_sub(CONTENT_PAD + LEAD).max(1)
}

/// The whole front a body line carries: the block's edge, then the lead —
/// blank, or a one-column marker (a fold's arrow, a reply's circle) with
/// the space behind it.
pub fn lead_span(marker: Option<(&str, Style)>, bg: Color) -> Span<'static> {
    match marker {
        Some((mark, style)) => Span::styled(format!(" {mark} "), style.bg(bg)),
        None => Span::styled(" ".repeat(CONTENT_PAD + LEAD), Style::new().bg(bg)),
    }
}

/// Give lines that carry no edge of their own their whole front: every
/// line takes the blank lead, and the first may open on a marker instead.
pub fn with_lead(
    lines: Vec<Line<'static>>,
    marker: Option<(&str, Style)>,
    bg: Color,
) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .enumerate()
        .map(|(index, mut line)| {
            let span = if index == 0 {
                lead_span(marker, bg)
            } else {
                lead_span(None, bg)
            };
            line.spans.insert(0, span);
            line
        })
        .collect()
}

/// Give lines the block's one-column edge — the front a card's own lines
/// carry, shallower than a body's lead.
pub fn with_edge(lines: Vec<Line<'static>>, style: Style) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .map(|mut line| {
            line.spans
                .insert(0, Span::styled(" ".repeat(CONTENT_PAD), style));
            line
        })
        .collect()
}

/// One line given the block's edge and filled out to `width`.
pub fn edge_filled(line: Line<'static>, width: usize, style: Style) -> Line<'static> {
    let mut spans = vec![Span::styled(" ".repeat(CONTENT_PAD), style)];
    spans.extend(line.spans);
    pad_to_width(&mut spans, width, style);
    Line::from(spans)
}

/// Where the window over `total` items starts, so that `selected` stays in it
/// with `margin` items between it and either edge: the scroll every list that
/// is taller than its band moves by.
///
/// `shown` is how many items fit, and `top` is where the window stood before —
/// carried in so the list only moves as far as the selection needs, and never
/// jumps back to the start between two keystrokes.
pub fn scroll_top(top: usize, selected: usize, total: usize, shown: usize, margin: usize) -> usize {
    if shown == 0 {
        return 0;
    }
    // A margin wider than the band it sits in means nothing: keeping `margin`
    // rows on both sides of the selection needs `2 * margin + 1` to fit, and a
    // band of one or two has no room for any. Taking the margin as read would
    // ask the window to start after the very row it must keep visible, and
    // `clamp` panics when its bounds cross. Half the band above and below is
    // as much as there is room for — which is the margin asked for in a band
    // of five, and none at all in a band of one.
    let margin = margin.min(shown.saturating_sub(1) / 2);
    let lowest = (selected + margin + 1).saturating_sub(shown);
    let highest = selected.saturating_sub(margin);
    top.clamp(lowest, highest).min(total.saturating_sub(shown))
}

/// Fill `spans` with spaces until they span `width` columns.
pub fn pad_to_width(spans: &mut Vec<Span<'static>>, width: usize, style: Style) {
    let used: usize = spans.iter().map(Span::width).sum();
    if used < width {
        spans.push(Span::styled(" ".repeat(width - used), style));
    }
}

/// Extract plain wide-glyph-aware text from `area` of `buf`.
pub fn buffer_plain_text(buf: &Buffer, area: Rect) -> String {
    (area.y..area.y + area.height)
        .map(|y| {
            let mut row = String::new();
            let mut x = area.x;
            while x < area.x + area.width {
                let sym = buf[(x, y)].symbol();
                row.push_str(sym);
                x += sym.width().max(1) as u16;
            }
            row
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lead_opens_on_its_marker_and_indents_the_rest() {
        let body = vec![Line::from("first"), Line::from("second")];
        let led = with_lead(body, Some(("○", Style::new())), Color::Reset);
        let text: Vec<String> = led
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert_eq!(text, vec![" ○ first".to_string(), "   second".to_string()]);

        let plain = with_lead(vec![Line::from("x")], None, Color::Reset);
        let text: String = plain[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "   x", "without a marker the lead is blank");
    }

    /// The window over eight items in a band of five, walked from top to
    /// bottom: it starts at the top, follows the selection down one row at a
    /// time, and never leaves the selection outside itself.
    #[test]
    fn a_window_follows_the_selection_down_a_list_longer_than_it() {
        assert_eq!(scroll_top(0, 0, 8, 5, 1), 0, "the top of the list");
        assert_eq!(scroll_top(0, 3, 8, 5, 1), 0, "still inside the band");
        assert_eq!(
            scroll_top(0, 4, 8, 5, 1),
            1,
            "the fifth row: one row of warning is left below it, so the window \
             moves while the row was already on screen"
        );
        assert_eq!(scroll_top(0, 5, 8, 5, 1), 2, "one row past it: follow");
        assert_eq!(
            scroll_top(1, 7, 8, 5, 1),
            3,
            "the last row: the window's end"
        );
        assert_eq!(
            scroll_top(3, 0, 8, 5, 1),
            0,
            "walked back up, the window returns to the top"
        );
    }

    /// A list shorter than the band is not scrolled at all: the window stays
    /// at the top and shows all of it.
    #[test]
    fn a_window_over_a_list_shorter_than_it_stays_at_the_top() {
        for selected in 0..3 {
            assert_eq!(scroll_top(0, selected, 3, 5, 1), 0);
        }
        // And nothing ever asks for a start past the end of the list.
        assert_eq!(scroll_top(9, 2, 3, 5, 1), 0);
    }

    /// A band narrower than the margin's two sides: keeping a margin on both
    /// sides of the selection needs room the band does not have. The margin
    /// gives way rather than the selection — a band of one shows the selected
    /// row, and none of this panics.
    #[test]
    fn a_band_narrower_than_the_margin_still_shows_the_selection() {
        // A band of one: whatever is selected is what it shows.
        for selected in 0..4 {
            assert_eq!(
                scroll_top(0, selected, 4, 1, 1),
                selected,
                "a band of one shows the selected row"
            );
        }
        // A band of two: room for the selection and the row after it, no
        // margin either side.
        assert_eq!(scroll_top(0, 0, 4, 2, 1), 0);
        assert_eq!(scroll_top(0, 1, 4, 2, 1), 0);
        assert_eq!(scroll_top(0, 2, 4, 2, 1), 1);
        assert_eq!(scroll_top(1, 3, 4, 2, 1), 2);
        // A band of three: one row of margin above and below is exactly what
        // fits, so the margin stands.
        assert_eq!(scroll_top(0, 2, 6, 3, 1), 1);
    }

    /// A band with no rows shows no window, and the selection still indexes
    /// nothing rather than panicking.
    #[test]
    fn a_band_of_no_rows_scrolls_nowhere() {
        for selected in [0, 3, 99] {
            assert_eq!(scroll_top(0, selected, 8, 0, 1), 0);
        }
    }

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

    #[test]
    fn clip_and_truncate_preserve_cjk_display_width() {
        assert_eq!(clip_display_width("中文标题", 5), "中文");
        assert_eq!(clip_display_width("中文", 6), "中文");
        assert_eq!(truncate_to_display_width("中文", 6), "中文  ");
        assert_eq!(truncate_to_display_width("中文标题超长", 7), "中文标 ");
        assert_eq!(truncate_to_display_width("中文标题超长", 8), "中文标题");
    }
}
