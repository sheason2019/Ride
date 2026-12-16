//! CJK-aware single-line & multiline text editor with `intercept_keys` arbitration.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthChar;

use super::text::wrap_chunks;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorKeyAction {
    /// Key matched `intercept_keys` or is an editor-external key (`Esc`, `Tab`, `Ctrl+*` unhandled).
    Passthrough,
    /// Cursor or viewport moved without mutating `input`.
    Moved,
    /// `input` text changed.
    Changed,
    /// `Enter` pressed when `submit_on_enter == true` (and not `Shift+Enter`).
    Submitted,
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
            self.clamp_cursor();
            return;
        };
        self.input.remove(byte_idx);
        self.cursor -= 1;
    }

    pub fn delete_forward(&mut self) -> bool {
        let count = self.input.chars().count();
        if self.cursor >= count {
            return false;
        }
        let Some((byte_idx, _)) = self.input.char_indices().nth(self.cursor) else {
            return false;
        };
        self.input.remove(byte_idx);
        true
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

    pub fn set_text_preserving_cursor_if_equal(&mut self, text: String) {
        if self.input != text {
            self.set_text(text);
        }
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

    /// Handles a host keystroke locally unless it matches `intercept_keys` or is
    /// a navigation/escape key outside the editor (`Esc`, `Tab`, `BackTab`).
    pub fn handle_key(
        &mut self,
        key: &KeyEvent,
        multiline: bool,
        submit_on_enter: bool,
        intercept_keys: &[String],
    ) -> EditorKeyAction {
        if is_key_intercepted(key, intercept_keys) {
            return EditorKeyAction::Passthrough;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Enter => {
                if multiline && (!submit_on_enter || shift || alt) {
                    self.insert("\n");
                    EditorKeyAction::Changed
                } else if submit_on_enter {
                    EditorKeyAction::Submitted
                } else {
                    EditorKeyAction::Passthrough
                }
            }
            KeyCode::Backspace if alt || ctrl => {
                self.delete_word_left();
                EditorKeyAction::Changed
            }
            KeyCode::Backspace => {
                let before = self.cursor;
                self.backspace();
                if self.cursor != before {
                    EditorKeyAction::Changed
                } else {
                    EditorKeyAction::Moved
                }
            }
            KeyCode::Delete => {
                if self.delete_forward() {
                    EditorKeyAction::Changed
                } else {
                    EditorKeyAction::Moved
                }
            }
            KeyCode::Left if ctrl || alt => {
                self.move_word_left();
                EditorKeyAction::Moved
            }
            KeyCode::Right if ctrl || alt => {
                self.move_word_right();
                EditorKeyAction::Moved
            }
            KeyCode::Left => {
                self.move_left();
                EditorKeyAction::Moved
            }
            KeyCode::Right => {
                self.move_right();
                EditorKeyAction::Moved
            }
            KeyCode::Up if multiline => {
                self.move_up();
                EditorKeyAction::Moved
            }
            KeyCode::Down if multiline => {
                self.move_down();
                EditorKeyAction::Moved
            }
            KeyCode::Home => {
                self.move_line_start();
                EditorKeyAction::Moved
            }
            KeyCode::End => {
                self.move_line_end();
                EditorKeyAction::Moved
            }
            KeyCode::Char('a') if ctrl => {
                self.move_line_start();
                EditorKeyAction::Moved
            }
            KeyCode::Char('e') if ctrl => {
                self.move_line_end();
                EditorKeyAction::Moved
            }
            KeyCode::Char('u') if ctrl => {
                self.delete_to_line_start();
                EditorKeyAction::Changed
            }
            KeyCode::Char('w') if ctrl => {
                self.delete_word_left();
                EditorKeyAction::Changed
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                let mut buf = [0u8; 4];
                self.insert(c.encode_utf8(&mut buf));
                EditorKeyAction::Changed
            }
            _ => EditorKeyAction::Passthrough,
        }
    }
}

pub fn format_key_spec(key: &KeyEvent) -> Option<String> {
    let base = match key.code {
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "Enter".to_string(),
        KeyCode::Esc => "Esc".to_string(),
        KeyCode::Backspace => "Backspace".to_string(),
        KeyCode::Tab => "Tab".to_string(),
        KeyCode::BackTab => "BackTab".to_string(),
        KeyCode::Up => "Up".to_string(),
        KeyCode::Down => "Down".to_string(),
        KeyCode::Left => "Left".to_string(),
        KeyCode::Right => "Right".to_string(),
        KeyCode::Home => "Home".to_string(),
        KeyCode::End => "End".to_string(),
        KeyCode::PageUp => "PageUp".to_string(),
        KeyCode::PageDown => "PageDown".to_string(),
        KeyCode::Delete => "Delete".to_string(),
        KeyCode::Insert => "Insert".to_string(),
        KeyCode::F(n) => format!("F{n}"),
        _ => return None,
    };
    let mut parts = Vec::new();
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        parts.push("Ctrl".to_string());
    }
    if key.modifiers.contains(KeyModifiers::ALT) {
        parts.push("Alt".to_string());
    }
    if key.modifiers.contains(KeyModifiers::SHIFT) && !matches!(key.code, KeyCode::Char(_)) {
        parts.push("Shift".to_string());
    }
    if key.modifiers.contains(KeyModifiers::SUPER) {
        parts.push("Super".to_string());
    }
    parts.push(base);
    Some(parts.join("+"))
}

pub fn is_key_intercepted(key: &KeyEvent, intercept_keys: &[String]) -> bool {
    if intercept_keys.is_empty() {
        return false;
    }
    let Some(spec) = format_key_spec(key) else {
        return false;
    };
    intercept_keys.iter().any(|k| {
        if k.eq_ignore_ascii_case(&spec) {
            return true;
        }
        if let KeyCode::Char(c) = key.code
            && key.modifiers.contains(KeyModifiers::CONTROL)
        {
            return k.eq_ignore_ascii_case(&format!("Ctrl+{}", c.to_ascii_uppercase()));
        }
        false
    })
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
        let cw = UnicodeWidthChar::width(*ch).unwrap_or(0).max(1);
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
                let cw = UnicodeWidthChar::width(*ch).unwrap_or(0).max(1);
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
        let cw = UnicodeWidthChar::width(chars[c]).unwrap_or(0).max(1);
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
    fn insert_backspace_and_cjk_cursor_pos() {
        let mut e = Editor::new();
        e.insert("你好");
        assert_eq!(cursor_visual_pos(&e.input, e.cursor, 25), (0, 4));
        e.insert("[]");
        assert_eq!(cursor_visual_pos(&e.input, e.cursor, 25), (0, 6));
        e.backspace();
        assert_eq!(e.input, "你好[");
    }

    #[test]
    fn intercept_keys_bypasses_local_editing() {
        let mut e = Editor::new();
        let intercept = vec!["Up".to_string(), "Tab".to_string(), "Ctrl+V".to_string()];
        assert_eq!(
            e.handle_key(
                &KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
                true,
                true,
                &intercept
            ),
            EditorKeyAction::Passthrough
        );
        assert_eq!(
            e.handle_key(
                &KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL),
                true,
                true,
                &intercept
            ),
            EditorKeyAction::Passthrough
        );
        assert_eq!(
            e.handle_key(
                &KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
                true,
                true,
                &intercept
            ),
            EditorKeyAction::Changed
        );
        assert_eq!(e.input, "a");
    }
}
