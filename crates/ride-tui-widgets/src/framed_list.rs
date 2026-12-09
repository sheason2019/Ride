//! A list in a rounded frame, titled, with a hint under it: the shape every
//! full-screen picker takes. An item is one row or more; a row's left side is
//! cut to fit, and its right side kept whole against the right edge. The
//! selected item is marked and painted, and the list scrolls to keep it in
//! view. Being selected never moves an item's text.

use std::cell::Cell;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::text::{clip_display_width, truncate_to_display_width};
use crate::theme::{BG, BORDER_FG, MUTED_FG, SLASH_HL_BG, SLASH_HL_PRIMARY_FG};

const MARK: &str = "› ";
const NO_MARK: &str = "  ";

/// Items the list keeps between the selected one and its edge while more lie
/// beyond it.
const MARGIN: usize = 1;

/// One row of an item: what it says, and what it notes at the right.
#[derive(Debug, Clone, Default)]
pub struct Row {
    pub left: Vec<Span<'static>>,
    pub right: Vec<Span<'static>>,
}

impl Row {
    pub fn new(left: Vec<Span<'static>>) -> Self {
        Self {
            left,
            right: Vec::new(),
        }
    }

    pub fn right(mut self, right: Vec<Span<'static>>) -> Self {
        self.right = right;
        self
    }
}

/// One entry of the list.
pub type Item = Vec<Row>;

pub struct FramedList<'a> {
    pub title: &'a str,
    pub items: &'a [Item],
    pub selected: usize,
    /// The first item shown, kept from one drawing to the next so the list
    /// scrolls only as far as the selection needs.
    pub top: &'a Cell<usize>,
    /// What the list says while it has no items.
    pub empty: &'a str,
    pub hint: &'a str,
}

impl FramedList<'_> {
    /// The lines it takes to show every item, frame and hint included.
    pub fn full_height(&self) -> usize {
        span(self.items, 0, self.items.len()).max(1) + 3
    }

    /// `height` lines, each `width` wide: the frame round the items that fit
    /// about the selected one, then the hint.
    pub fn lines(&self, width: usize, height: usize) -> Vec<Line<'static>> {
        let border = Style::new().fg(BORDER_FG).bg(BG);
        let inner = width.saturating_sub(2);
        let body_h = height.saturating_sub(3);

        let mut body: Vec<Vec<Span<'static>>> = if self.items.is_empty() {
            let empty = Span::styled(self.empty.to_string(), Style::new().fg(MUTED_FG).bg(BG));
            vec![row_spans(&Row::new(vec![empty]), inner, NO_MARK, false)]
        } else {
            let selected = self.selected.min(self.items.len() - 1);
            let (start, end) = window(self.items, self.top.get(), selected, body_h);
            self.top.set(start);
            let mut body = Vec::new();
            for (offset, item) in self.items[start..end].iter().enumerate() {
                let picked = start + offset == selected;
                for (r, row) in item.iter().enumerate() {
                    let mark = if picked && r == 0 { MARK } else { NO_MARK };
                    body.push(row_spans(row, inner, mark, picked));
                }
            }
            body
        };
        body.truncate(body_h);
        while body.len() < body_h {
            body.push(row_spans(&Row::default(), inner, NO_MARK, false));
        }

        let title = clip_display_width(&format!(" {} ", self.title), inner);
        let mut lines = vec![Line::from(vec![
            Span::styled(format!("╭{title}"), border),
            Span::styled("─".repeat(inner.saturating_sub(title.width())), border),
            Span::styled("╮", border),
        ])];
        lines.extend(body.into_iter().map(|spans| {
            let mut line = vec![Span::styled("│", border)];
            line.extend(spans);
            line.push(Span::styled("│", border));
            Line::from(line)
        }));
        lines.push(Line::from(Span::styled(
            format!("╰{}╯", "─".repeat(inner)),
            border,
        )));
        let hint = clip_display_width(&format!(" {}", self.hint), width);
        let hint_style = Style::new().fg(MUTED_FG).bg(BG);
        let pad = " ".repeat(width.saturating_sub(hint.width()));
        lines.push(Line::from(vec![
            Span::styled(hint, hint_style),
            Span::styled(pad, hint_style),
        ]));
        lines
    }
}

/// The items from `start` to `end` that fit `height` rows: from `top`, moved
/// as little as keeps `selected` and [`MARGIN`] items about it in view, and
/// the frame as full as the items allow.
fn window(items: &[Item], top: usize, selected: usize, height: usize) -> (usize, usize) {
    let span = |start, end| span(items, start, end);
    let mut start = top.min(selected.saturating_sub(MARGIN));
    let beyond = (selected + MARGIN + 1).min(items.len());
    while start < selected && span(start, beyond) > height {
        start += 1;
    }
    while start > 0 && span(start - 1, items.len()) <= height {
        start -= 1;
    }
    let mut end = selected + 1;
    while end < items.len() && span(start, end + 1) <= height {
        end += 1;
    }
    (start, end)
}

/// The rows the items from `start` to `end` take.
fn span(items: &[Item], start: usize, end: usize) -> usize {
    items[start..end].iter().map(Vec::len).sum()
}

/// `row` as `width` columns: the mark, its left side cut to fit, then its
/// right side and a space.
fn row_spans(row: &Row, width: usize, mark: &'static str, selected: bool) -> Vec<Span<'static>> {
    let hl = Style::new()
        .fg(SLASH_HL_PRIMARY_FG)
        .bg(SLASH_HL_BG)
        .add_modifier(Modifier::BOLD);
    let paint = |span: Span<'static>| {
        if selected { span.patch_style(hl) } else { span }
    };
    let base = if selected { hl } else { Style::new().bg(BG) };
    let room = width.saturating_sub(mark.width());
    let right_w: usize = row.right.iter().map(Span::width).sum();
    // A gap before the right side and a space after it.
    let right_w = if right_w == 0 || right_w + 2 > room {
        0
    } else {
        right_w + 2
    };
    let left = cut(&row.left, room - right_w);
    let left_w: usize = left.iter().map(Span::width).sum();

    let mut spans = vec![Span::styled(mark, base)];
    spans.extend(left.into_iter().map(paint));
    spans.push(Span::styled(" ".repeat(room - right_w - left_w), base));
    if right_w > 0 {
        spans.push(Span::styled(" ", base));
        spans.extend(row.right.iter().cloned().map(paint));
        spans.push(Span::styled(" ", base));
    }
    spans
}

/// `spans` cut to `width` columns, an ellipsis ending what was cut.
fn cut(spans: &[Span<'static>], width: usize) -> Vec<Span<'static>> {
    if width == 0 {
        return Vec::new();
    }
    if spans.iter().map(Span::width).sum::<usize>() <= width {
        return spans.to_vec();
    }
    let mut room = width - 1;
    let mut out = Vec::new();
    for span in spans {
        if span.width() > room {
            let text = truncate_to_display_width(&span.content, room) + "…";
            out.push(Span::styled(text, span.style));
            break;
        }
        room -= span.width();
        out.push(span.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    fn item(name: &str) -> Item {
        vec![Row::new(vec![Span::raw(name.to_string())]).right(vec![Span::raw("12:34")])]
    }

    #[test]
    fn every_line_fills_the_width_and_the_hint_is_last() {
        let items = [item("alpha"), item("beta")];
        let list = FramedList {
            title: "Menu",
            items: &items,
            selected: 1,
            top: &Cell::new(0),
            empty: "none",
            hint: "Esc cancel",
        };
        let lines = list.lines(30, 8);
        assert_eq!(lines.len(), 8);
        for line in &lines {
            assert_eq!(text(line).width(), 30, "{:?}", text(line));
        }
        assert!(text(&lines[0]).starts_with("╭ Menu ─"));
        assert!(text(&lines[1]).starts_with("│  alpha"));
        assert!(text(&lines[2]).starts_with("│› beta"));
        assert!(text(&lines[2]).ends_with(" 12:34 │"));
        assert!(text(&lines[7]).starts_with(" Esc cancel"));
    }

    #[test]
    fn selecting_an_item_moves_none_of_its_text() {
        let row = Row::new(vec![Span::raw("first line")]).right(vec![Span::raw("12:34")]);
        let line = |mark, selected| -> String {
            let spans = row_spans(&row, 40, mark, selected);
            spans.iter().map(|s| s.content.as_ref()).collect()
        };
        let (on, off) = (line(MARK, true), line(NO_MARK, false));
        assert_eq!(on.width(), 40);
        assert_eq!(
            on.chars().skip(1).collect::<String>(),
            off.chars().skip(1).collect::<String>()
        );
        assert!(on.starts_with("› first line") && on.ends_with(" 12:34 "));
    }

    #[test]
    fn a_long_left_side_is_cut_before_the_right_one() {
        let row = Row::new(vec![Span::raw("a".repeat(40))]).right(vec![Span::raw("12:34")]);
        let spans = row_spans(&row, 20, NO_MARK, false);
        let line: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(line, format!("  {}… 12:34 ", "a".repeat(10)));
    }

    #[test]
    fn the_list_scrolls_only_to_keep_an_item_beyond_the_selected_one() {
        let items: Vec<Item> = (0..20).map(|i| item(&format!("item{i}"))).collect();
        let top = Cell::new(0);
        // The five body rows of a frame eight lines tall.
        let body = |selected| -> Vec<String> {
            let list = FramedList {
                title: "Menu",
                items: &items,
                selected,
                top: &top,
                empty: "",
                hint: "",
            };
            list.lines(30, 8)[1..6].iter().map(text).collect()
        };
        // Going down, the selected item stops at the fourth row.
        let rows = body(4);
        assert!(rows[0].starts_with("│  item1") && rows[3].starts_with("│› item4"));
        // Going up, at the second.
        let rows = body(2);
        assert!(rows[0].starts_with("│  item1") && rows[1].starts_with("│› item2"));
        // Opened on the last, the frame is full up to it.
        let rows = body(19);
        assert!(rows[0].starts_with("│  item15") && rows[4].starts_with("│› item19"));
    }

    #[test]
    fn cjk_title_and_hint_never_exceed_narrow_width() {
        let items = [item("中文条目")];
        let list = FramedList {
            title: "工作区 · 很长的中文标题测试",
            items: &items,
            selected: 0,
            top: &Cell::new(0),
            empty: "空列表",
            hint: "Enter 选择 · n 新建 · d 删除 · r 刷新",
        };
        for w in [16usize, 21, 30] {
            for line in list.lines(w, 6) {
                assert_eq!(text(&line).width(), w, "width mismatch at {w}");
            }
        }
    }
}
