use crate::text::wrap_chunks;

pub const EDITOR_MIN_ROWS: u16 = 1;
pub const EDITOR_MAX_ROWS: u16 = 10;

pub const EDITOR_BORDER_V: u16 = 2;

#[derive(Debug, Clone, Default)]
pub struct Editor {
    pub input: String,

    pub cursor: usize,

    pub scroll: usize,

    pub text_width: usize,
    pub history: Vec<String>,

    history_index: Option<usize>,

    history_draft: String,
}

impl Editor {
    pub fn new() -> Self {
        Self {
            text_width: 80,
            ..Default::default()
        }
    }

    pub fn clamp_cursor(&mut self) {
        let len = self.input.chars().count();
        if self.cursor > len {
            self.cursor = len;
        }
    }

    pub fn insert(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let byte = self.cursor_byte();
        self.input.insert_str(byte, text);
        self.cursor += text.chars().count();
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let Some((byte_idx, _)) = self.input.char_indices().nth(self.cursor - 1) else {
            // A cursor past the text edits nothing; it lands back in range.
            self.clamp_cursor();
            return;
        };
        self.input.remove(byte_idx);
        self.cursor -= 1;
    }

    pub fn cursor_byte(&self) -> usize {
        self.input
            .char_indices()
            .nth(self.cursor)
            .map(|(i, _)| i)
            .unwrap_or(self.input.len())
    }

    pub fn drain_chars(&mut self, start: usize, end: usize) {
        if start >= end {
            return;
        }
        let count = self.input.chars().count();
        let end = end.min(count);
        let start = start.min(end);
        let start_byte = self
            .input
            .char_indices()
            .nth(start)
            .map(|(i, _)| i)
            .unwrap_or(self.input.len());
        let end_byte = self.input[start_byte..]
            .char_indices()
            .nth(end - start)
            .map_or(self.input.len(), |(i, _)| start_byte + i);
        self.input.replace_range(start_byte..end_byte, "");
        self.cursor = start;
    }

    pub fn delete_word_left(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let end = self.cursor;
        self.move_word_left();
        let start = self.cursor;
        self.drain_chars(start, end);
    }

    pub fn delete_to_line_start(&mut self) {
        let end = self.cursor;
        self.move_line_start();
        let start = self.cursor;
        self.drain_chars(start, end);
    }

    pub fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        let len = self.input.chars().count();
        if self.cursor < len {
            self.cursor += 1;
        }
    }

    pub fn move_word_left(&mut self) {
        let chars: Vec<char> = self.input.chars().collect();
        let mut i = self.cursor;
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !chars[i - 1].is_whitespace() {
            i -= 1;
        }
        self.cursor = i;
    }

    pub fn move_word_right(&mut self) {
        let chars: Vec<char> = self.input.chars().collect();
        let n = chars.len();
        let mut i = self.cursor;
        while i < n && !chars[i].is_whitespace() {
            i += 1;
        }
        while i < n && chars[i].is_whitespace() {
            i += 1;
        }
        self.cursor = i;
    }

    pub fn move_line_start(&mut self) {
        let byte = self.cursor_byte();
        let line_start = self.input[..byte]
            .rfind('\n')
            .map_or(0, |i| i + '\n'.len_utf8());
        self.cursor = self.input[..line_start].chars().count();
    }

    pub fn move_line_end(&mut self) {
        let byte = self.cursor_byte();
        let line_end = self.input[byte..]
            .find('\n')
            .map_or(self.input.len(), |i| byte + i);
        self.cursor = self.input[..line_end].chars().count();
    }

    pub fn move_up(&mut self) {
        let width = self.text_width.max(1);
        self.cursor = move_cursor_vertically(&self.input, self.cursor, width, -1);
    }

    pub fn move_down(&mut self) {
        let width = self.text_width.max(1);
        self.cursor = move_cursor_vertically(&self.input, self.cursor, width, 1);
    }

    pub fn clear(&mut self) {
        self.input.clear();
        self.cursor = 0;
        self.scroll = 0;
    }

    pub fn set_text(&mut self, text: String) {
        self.input = text;
        self.cursor = self.input.chars().count();
    }

    pub fn sync_scroll(&mut self, view_rows: usize) {
        let width = self.text_width.max(1);
        self.scroll = scroll_for_cursor(
            &self.input,
            self.cursor,
            width,
            view_rows.max(1),
            self.scroll,
        );
    }

    pub fn push_history(&mut self, text: &str) {
        self.history = record_history(std::mem::take(&mut self.history), text);
        self.history_index = None;
        self.history_draft.clear();
    }

    pub fn recall_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        if self.history_index.is_none() {
            self.history_draft = std::mem::take(&mut self.input);
        }
        let (idx, text) =
            step_history(&self.history, self.history_index, &self.history_draft, true);
        self.history_index = idx;
        self.set_text(text);
    }

    pub fn recall_next(&mut self) {
        if self.history_index.is_none() {
            return;
        }
        let (idx, text) = step_history(
            &self.history,
            self.history_index,
            &self.history_draft,
            false,
        );
        self.history_index = idx;
        self.set_text(text);
    }

    pub fn matches_recalled(&self) -> bool {
        match self.history_index {
            Some(i) => self.history.get(i).map(|h| h.as_str()) == Some(self.input.as_str()),
            None => false,
        }
    }

    pub fn reset_history_nav(&mut self) {
        self.history_index = None;
        self.history_draft.clear();
    }
}

pub fn all_wrapped_rows(input: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    for hard in input.split('\n') {
        for chunk in wrap_chunks(hard, width.max(1)) {
            rows.push(chunk);
        }
    }
    rows
}

pub fn cursor_visual_pos(input: &str, cursor: usize, width: usize) -> (usize, usize) {
    let chars: Vec<char> = input.chars().collect();
    let cursor = cursor.min(chars.len());
    let width = width.max(1);
    let mut row = 0usize;
    let mut col = 0usize;
    for (i, ch) in chars.iter().enumerate() {
        if i == cursor {
            return (row, col);
        }
        if *ch == '\n' {
            row += 1;
            col = 0;
            continue;
        }
        let cw = unicode_width::UnicodeWidthChar::width(*ch)
            .unwrap_or(0)
            .max(1);
        if col + cw > width {
            row += 1;
            col = 0;
        }
        col += cw;
    }
    (row, col)
}

pub fn move_cursor_vertically(input: &str, cursor: usize, width: usize, delta: i32) -> usize {
    if width == 0 || delta == 0 {
        return cursor;
    }

    let chars: Vec<char> = input.chars().collect();
    let mut row_starts: Vec<usize> = Vec::new();
    let mut hard_start = 0usize;
    let mut i = 0usize;
    while i <= chars.len() {
        if i == chars.len() || chars[i] == '\n' {
            let mut col = 0usize;
            let mut row_start = hard_start;
            for (j, ch) in chars.iter().enumerate().take(i).skip(hard_start) {
                let cw = unicode_width::UnicodeWidthChar::width(*ch)
                    .unwrap_or(0)
                    .max(1);
                if col + cw > width && col > 0 {
                    row_starts.push(row_start);
                    row_start = j;
                    col = 0;
                }
                col += cw;
            }
            row_starts.push(row_start);
            hard_start = i + 1;
        }
        i += 1;
    }
    if row_starts.is_empty() {
        return 0;
    }
    let cursor = cursor.min(chars.len());
    let (row_idx, col) = cursor_visual_pos(input, cursor, width);
    let target = if delta < 0 {
        row_idx.saturating_sub((-delta) as usize)
    } else {
        (row_idx + delta as usize).min(row_starts.len().saturating_sub(1))
    };

    let start = row_starts[target];
    let mut c = start;
    let mut used = 0usize;
    while c < chars.len() && chars[c] != '\n' {
        let cw = unicode_width::UnicodeWidthChar::width(chars[c])
            .unwrap_or(0)
            .max(1);
        if used + cw > col || used + cw > width {
            break;
        }
        used += cw;
        c += 1;
    }
    c
}

pub fn scroll_for_cursor(
    input: &str,
    cursor: usize,
    width: usize,
    view_rows: usize,
    current: usize,
) -> usize {
    let view_rows = view_rows.max(1);
    let width = width.max(1);
    let content_rows = all_wrapped_rows(input, width).len().max(1);
    let max_scroll = content_rows.saturating_sub(view_rows);
    let (cursor_row, _) = cursor_visual_pos(input, cursor, width);
    let margin = if view_rows > 2 { 1 } else { 0 };

    let mut scroll = current.min(max_scroll);
    if cursor_row < scroll + margin {
        scroll = cursor_row.saturating_sub(margin);
    }
    if cursor_row > scroll + view_rows.saturating_sub(1).saturating_sub(margin) {
        scroll = cursor_row + margin + 1 - view_rows;
    }
    scroll.min(max_scroll)
}

fn record_history(mut history: Vec<String>, text: &str) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() {
        return history;
    }
    if history.last().map(|h| h.as_str()) == Some(text) {
        return history;
    }
    const MAX_HISTORY: usize = 200;
    if history.len() >= MAX_HISTORY {
        history.remove(0);
    }
    history.push(text.to_string());
    history
}

fn step_history(
    history: &[String],
    index: Option<usize>,
    draft: &str,
    older: bool,
) -> (Option<usize>, String) {
    if history.is_empty() {
        return (None, draft.to_string());
    }
    match (index, older) {
        (None, true) => (Some(history.len() - 1), history[history.len() - 1].clone()),
        (Some(i), true) => {
            if i == 0 {
                (Some(0), history[0].clone())
            } else {
                (Some(i - 1), history[i - 1].clone())
            }
        }
        (Some(i), false) => {
            if i + 1 >= history.len() {
                (None, draft.to_string())
            } else {
                (Some(i + 1), history[i + 1].clone())
            }
        }
        (None, false) => (None, draft.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_and_backspace_roundtrip() {
        let mut e = Editor::new();
        e.insert("hello");
        e.backspace();
        assert_eq!(e.input, "hell");
        assert_eq!(e.cursor, 4);
    }

    #[test]
    fn word_navigation_skips_whitespace() {
        let mut e = Editor::new();
        e.insert("foo   bar");
        e.move_line_end();
        e.move_word_left();
        assert_eq!(e.cursor, 6);
        e.move_word_left();
        assert_eq!(e.cursor, 0);
        e.move_word_right();
        assert_eq!(e.cursor, 6);
    }

    #[test]
    fn delete_word_left_removes_word_and_leading_space() {
        let mut e = Editor::new();
        e.insert("foo bar");
        e.move_line_end();
        e.delete_word_left();
        assert_eq!(e.input, "foo ");
    }

    #[test]
    fn history_recall_roundtrip() {
        let mut e = Editor::new();
        e.push_history("a");
        e.push_history("b");
        e.push_history("b");
        e.push_history("");
        assert_eq!(e.history, vec!["a", "b"]);
        e.recall_prev();
        assert_eq!(e.input, "b");
        assert!(e.matches_recalled());
        e.recall_prev();
        assert_eq!(e.input, "a");
        e.recall_next();
        assert_eq!(e.input, "b");
        e.recall_next();
        assert_eq!(e.input, "");
        assert!(!e.matches_recalled());
    }

    #[test]
    fn cursor_visual_pos_wraps() {
        let (row, col) = cursor_visual_pos("abcdefgh", 5, 4);
        assert_eq!((row, col), (1, 1));
    }

    #[test]
    fn vertical_move_preserves_column() {
        let input = "abcd\nefgh";
        let down = move_cursor_vertically(input, 4, 80, 1);
        assert_eq!(down, 9, "↓ from end of line 1 lands at end of line 2");
        let up = move_cursor_vertically(input, 9, 80, -1);
        assert_eq!(up, 4, "↑ from end of line 2 lands at end of line 1");
    }

    #[test]
    fn scroll_follows_cursor() {
        let input = "aaaa\nbbbb\ncccc\ndddd";

        assert_eq!(scroll_for_cursor(input, 15, 10, 2, 0), 2);

        assert_eq!(scroll_for_cursor(input, 0, 10, 2, 2), 0);
    }

    #[test]
    fn scroll_keeps_caret_off_the_rim() {
        let input = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj";

        assert_eq!(scroll_for_cursor(input, 6, 80, 5, 3), 2);
        assert_eq!(scroll_for_cursor(input, 6, 80, 5, 2), 2);

        let end = input.chars().count();
        assert_eq!(scroll_for_cursor(input, end, 80, 5, 0), 5);
    }
}
