//! Queued inbox items rendered above the composer in muted `◆` style.

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_tui_widgets::text::{CONTENT_PAD, LEAD, blank_line_bg, lead_span, with_lead, wrapped};
use ride_tui_widgets::theme::WidgetTheme;
use unicode_width::UnicodeWidthStr;

use crate::model::InboxItem;

const MAX_VISIBLE_ITEMS: usize = 3;
const HINT: &str = "  ↑ 编辑";

pub fn height(items: &[InboxItem], width: usize) -> u16 {
    if items.is_empty() {
        return 0;
    }
    let width = width.max(1);
    lines(items, width, &WidgetTheme::DARK_DEFAULT).len() as u16
}

pub fn lines(items: &[InboxItem], width: usize, theme: &WidgetTheme) -> Vec<Line<'static>> {
    if items.is_empty() {
        return Vec::new();
    }
    let width = width.max(1);
    let body_w = width.saturating_sub(CONTENT_PAD + LEAD).max(1);
    let earlier = items.len().saturating_sub(MAX_VISIBLE_ITEMS);
    let mut out = Vec::new();
    if earlier > 0 {
        let muted = Style::new().fg(theme.muted).bg(theme.bg);
        out.extend(with_lead(
            wrapped(&format!("… 还有 {earlier} 条更早排队"), body_w, muted, 0),
            Some(("↳", muted)),
            theme.bg,
        ));
    }
    for (i, item) in items.iter().enumerate().skip(earlier) {
        let hint = if i + 1 == items.len() { HINT } else { "" };
        out.extend(render_item(item, hint, width, body_w, theme));
    }
    out.push(blank_line_bg(width, theme.bg));
    out
}

fn render_item(
    item: &InboxItem,
    hint: &str,
    width: usize,
    body_w: usize,
    theme: &WidgetTheme,
) -> Vec<Line<'static>> {
    let waiting = Style::new().fg(theme.fg_secondary).bg(theme.bg);
    let muted = Style::new().fg(theme.muted).bg(theme.bg);
    let text = item.text.trim();
    let mut out = if text.is_empty() && !item.media.is_empty() {
        vec![Line::from(vec![
            lead_span(Some(("◆", waiting)), theme.bg),
            Span::styled(format!("[{} 张图片]", item.media.len()), waiting),
        ])]
    } else {
        let mut body = with_lead(
            wrapped(text, body_w, waiting, 0),
            Some(("◆", waiting)),
            theme.bg,
        );
        for _ in 0..item.media.len() {
            body.push(Line::from(vec![
                lead_span(None, theme.bg),
                Span::styled("[图片]", muted),
            ]));
        }
        body
    };

    if !hint.is_empty()
        && let Some(last) = out.last_mut()
    {
        let used: usize = last
            .spans
            .iter()
            .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
            .sum();
        let hint_w = UnicodeWidthStr::width(hint);
        let pad = width.saturating_sub(used + hint_w);
        if pad > 0 {
            last.spans
                .push(Span::styled(" ".repeat(pad), Style::new().bg(theme.bg)));
        }
        last.spans.push(Span::styled(hint.to_string(), muted));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn empty_inbox_has_zero_height() {
        assert_eq!(height(&[], 80), 0);
    }

    #[test]
    fn renders_diamond_hint_and_earlier_summary() {
        let items = vec![
            InboxItem {
                text: "one".into(),
                media: vec![],
            },
            InboxItem {
                text: "two".into(),
                media: vec![],
            },
            InboxItem {
                text: "three".into(),
                media: vec![],
            },
            InboxItem {
                text: "latest".into(),
                media: vec![],
            },
        ];
        let rendered = lines(&items, 48, &WidgetTheme::LIGHT_DEFAULT);
        let joined: Vec<String> = rendered.iter().map(line_text).collect();
        assert!(joined[0].contains("↳") && joined[0].contains("1 条更早"));
        assert!(joined.iter().any(|l| l.contains("◆ latest")));
        assert!(
            joined
                .iter()
                .any(|l| l.contains("◆ latest") && l.ends_with("↑ 编辑"))
        );
        assert!(joined.last().unwrap().trim().is_empty());
    }
}
