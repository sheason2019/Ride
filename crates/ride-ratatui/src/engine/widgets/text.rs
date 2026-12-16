//! Unicode-width text measurement, wrapping, clipping, and scroll window helpers.

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub const CONTENT_PAD: usize = 1;
pub const LEAD: usize = 2;

pub fn lead_span(marker: Option<(&str, Style)>, bg: ratatui::style::Color) -> Span<'static> {
    match marker {
        Some((mark, style)) => Span::styled(format!(" {mark} "), style.bg(bg)),
        None => Span::styled(" ".repeat(CONTENT_PAD + LEAD), Style::new().bg(bg)),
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
    let used = out.width();
    if used < width {
        out.push_str(&" ".repeat(width - used));
    }
    out
}

pub fn fit_ellipsis(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if text.width() <= width {
        return text.to_string();
    }
    if width == 1 {
        return "…".to_string();
    }
    let clipped = clip_display_width(text, width - 1);
    format!("{clipped}…")
}

/// Computes the start offset of a scrollable list window of `shown` rows over
/// `total` items so `selected` stays inside `[top, top + shown)` with `margin`.
pub fn scroll_top(top: usize, selected: usize, total: usize, shown: usize, margin: usize) -> usize {
    if shown == 0 {
        return 0;
    }
    let margin = margin.min(shown.saturating_sub(1) / 2);
    let lowest = (selected + margin + 1).saturating_sub(shown);
    let highest = selected.saturating_sub(margin);
    top.clamp(lowest, highest).min(total.saturating_sub(shown))
}

pub fn blank_line_bg(width: usize, bg: ratatui::style::Color) -> Line<'static> {
    Line::from(Span::styled(
        " ".repeat(width.max(1)),
        Style::default().bg(bg),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_and_truncate_preserve_cjk_display_width() {
        assert_eq!(clip_display_width("中文标题", 5), "中文");
        assert_eq!(clip_display_width("中文", 6), "中文");
        assert_eq!(truncate_to_display_width("中文", 6), "中文  ");
        assert_eq!(truncate_to_display_width("中文标题超长", 7), "中文标 ");
        assert_eq!(fit_ellipsis("中文标题超长", 5), "中文…");
    }

    #[test]
    fn window_follows_selection_smoothly() {
        assert_eq!(scroll_top(0, 0, 8, 5, 1), 0);
        assert_eq!(scroll_top(0, 4, 8, 5, 1), 1);
        assert_eq!(scroll_top(3, 0, 8, 5, 1), 0);
    }
}
