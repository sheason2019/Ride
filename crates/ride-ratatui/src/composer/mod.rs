use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::focus::Outcome;
use crate::paste_burst::CharDecision;
use crate::theme::*;
use crate::ui;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ride_ai::{ContentBlock, ImageSource};
use ride_daemon::commands::{self, Menu};
use ride_runtime::InboxItem;
use std::time::Instant;
use unicode_width::UnicodeWidthStr;

use crate::editor::{EDITOR_BORDER_V, EDITOR_MIN_ROWS};
use crate::text::{CONTENT_PAD, LEAD, lead_span, pad_to_width};

pub mod attachments;

/// Rows the slash menu lists before it scrolls.
const SLASH_MAX_ROWS: usize = 5;

/// Rows the slash menu keeps between the selected command and its edge while
/// more lie beyond it.
const SLASH_MARGIN: usize = 1;

/// The width of the slash menu's name column.
const SLASH_NAME_WIDTH: usize = 32;

pub struct Composer {
    pub core: crate::editor::Editor,

    pub slash_selected: usize,

    /// The first matching command the slash menu shows.
    pub slash_top: usize,

    pub slash_dismissed: bool,

    pub paste_burst: crate::paste_burst::PasteBurst,

    pub attachments: attachments::EditorAttachments,

    /// What the slash menu offers.
    pub menu: Menu,
}

impl Default for Composer {
    fn default() -> Self {
        Self {
            core: crate::editor::Editor::new(),
            slash_selected: 0,
            slash_top: 0,
            slash_dismissed: false,
            paste_burst: crate::paste_burst::PasteBurst::default(),
            attachments: attachments::EditorAttachments::default(),
            menu: Menu::default(),
        }
    }
}

impl Composer {
    pub fn handle_key(&mut self, key: KeyEvent, busy: bool) -> Outcome {
        if !is_burst_input(&key) {
            self.flush_burst();
        }

        if key.code == KeyCode::Esc {
            if self.slash_menu_open() {
                self.slash_dismissed = true;
                return Outcome::Continue;
            }
            if busy {
                return Outcome::Interrupt;
            }
            if !self.core.input.is_empty() {
                return Outcome::ArmEsc;
            }
            return Outcome::Continue;
        }

        if self.slash_menu_open() {
            let filtered = self.menu.matching(&self.core.input);
            if !filtered.is_empty() {
                match key.code {
                    KeyCode::Up => {
                        if self.slash_selected == 0 {
                            self.slash_selected = filtered.len().saturating_sub(1);
                        } else {
                            self.slash_selected -= 1;
                        }
                        self.slash_top =
                            slash_top(self.slash_top, self.slash_selected, filtered.len());
                        return Outcome::Continue;
                    }
                    KeyCode::Down => {
                        self.slash_selected = (self.slash_selected + 1) % filtered.len();
                        self.slash_top =
                            slash_top(self.slash_top, self.slash_selected, filtered.len());
                        return Outcome::Continue;
                    }
                    KeyCode::Tab => {
                        let idx = self.slash_selected.min(filtered.len() - 1);
                        let next = commands::complete_line(&self.core.input, &filtered[idx].name);
                        self.set_text(next);
                        self.slash_selected = 0;
                        return Outcome::Continue;
                    }
                    _ => {}
                }
            }
        }

        let outcome = match key.code {
            KeyCode::Enter
                if key
                    .modifiers
                    .intersects(KeyModifiers::ALT | KeyModifiers::SUPER) =>
            {
                // An alt or super enter is an explicit intent to send: it is
                // never a pasted burst's trailing newline.
                self.flush_burst();
                Outcome::Submit
            }
            KeyCode::Enter
                if key
                    .modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL) =>
            {
                // Shift+Enter and Ctrl+Enter break the line: the one typed by
                // hand, never a pasted burst's trailing newline.
                let now = Instant::now();
                if !self.paste_burst.append_newline_if_active(now) {
                    self.insert("\n");
                }
                Outcome::Continue
            }
            KeyCode::Char('j') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.insert("\n");
                Outcome::Continue
            }
            KeyCode::Enter => {
                // A bare enter mid-burst is not a send: a paste arriving as
                // keys — a terminal without bracketed paste, a tmux or ssh
                // link that translates one — carries its line breaks as bare
                // enters a few milliseconds apart, and acting on the first
                // one would send the message at its first line. The burst
                // holding the pasted text takes the newline as more of it;
                // an enter after the burst is the reader's own, and sends.
                let now = Instant::now();
                if self.paste_burst.append_newline_if_active(now) {
                    Outcome::Continue
                } else {
                    self.flush_burst();
                    Outcome::Submit
                }
            }

            KeyCode::Char(c)
                if c.eq_ignore_ascii_case(&'v')
                    && (key.modifiers.contains(KeyModifiers::CONTROL)
                        || key.modifiers.contains(KeyModifiers::ALT)
                        || key.modifiers.contains(KeyModifiers::SUPER)) =>
            {
                match self.attach_from_clipboard() {
                    Ok(_) => Outcome::Continue,
                    Err(e) => Outcome::Failed(e.to_string()),
                }
            }

            KeyCode::Backspace
                if key.modifiers.contains(KeyModifiers::SUPER)
                    || key.modifiers.contains(KeyModifiers::META) =>
            {
                self.delete_to_line_start();
                Outcome::Continue
            }
            KeyCode::Backspace if key.modifiers.contains(KeyModifiers::ALT) => {
                self.delete_word_left();
                Outcome::Continue
            }
            KeyCode::Char('w') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.delete_word_left();
                Outcome::Continue
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.delete_to_line_start();
                Outcome::Continue
            }
            KeyCode::Backspace => {
                self.backspace();
                Outcome::Continue
            }

            KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.move_line_start();
                Outcome::Continue
            }
            KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.move_line_end();
                Outcome::Continue
            }
            // Bare arrows scroll the chat, never this cursor: a wheel a
            // terminal translates into arrows is indistinguishable from
            // pressed keys, and the composer keeps none of them. Why:
            // the composer never depends on the mouse — row-to-row
            // moves stay on the keyboard, readline-style.
            KeyCode::Char('p') if key.modifiers == KeyModifiers::CONTROL => {
                self.move_up();
                Outcome::Continue
            }
            KeyCode::Char('n') if key.modifiers == KeyModifiers::CONTROL => {
                self.move_down();
                Outcome::Continue
            }
            KeyCode::Left
                if key.modifiers.contains(KeyModifiers::SUPER)
                    || key.modifiers.contains(KeyModifiers::META) =>
            {
                self.move_line_start();
                Outcome::Continue
            }
            KeyCode::Right
                if key.modifiers.contains(KeyModifiers::SUPER)
                    || key.modifiers.contains(KeyModifiers::META) =>
            {
                self.move_line_end();
                Outcome::Continue
            }
            KeyCode::Home => {
                self.move_line_start();
                Outcome::Continue
            }
            KeyCode::End => {
                self.move_line_end();
                Outcome::Continue
            }

            KeyCode::Left if key.modifiers.contains(KeyModifiers::ALT) => {
                self.move_word_left();
                Outcome::Continue
            }
            KeyCode::Right if key.modifiers.contains(KeyModifiers::ALT) => {
                self.move_word_right();
                Outcome::Continue
            }
            KeyCode::Char('b') if key.modifiers.contains(KeyModifiers::ALT) => {
                self.move_word_left();
                Outcome::Continue
            }
            KeyCode::Char('f') if key.modifiers.contains(KeyModifiers::ALT) => {
                self.move_word_right();
                Outcome::Continue
            }

            KeyCode::Left
                if self.core.input.is_empty()
                    && !key.modifiers.contains(KeyModifiers::ALT)
                    && !key.modifiers.contains(KeyModifiers::SUPER)
                    && !key.modifiers.contains(KeyModifiers::META)
                    && !key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                return Outcome::OpenAgentPicker;
            }
            KeyCode::Left => {
                self.move_left();
                Outcome::Continue
            }
            KeyCode::Right => {
                self.move_right();
                Outcome::Continue
            }

            KeyCode::PageUp => Outcome::ScrollUp,
            KeyCode::PageDown => Outcome::ScrollDown,

            // Alt+arrows recall history too: a scrollable chat claims
            // the bare arrows outright (see focus), so recall keeps a
            // way in everywhere else.
            KeyCode::Up
                if key.modifiers == KeyModifiers::ALT
                    && (self.core.input.is_empty() || self.matches_recalled()) =>
            {
                self.recall_prev();
                Outcome::Continue
            }
            KeyCode::Down
                if key.modifiers == KeyModifiers::ALT
                    && (self.core.input.is_empty() || self.matches_recalled()) =>
            {
                self.recall_next();
                Outcome::Continue
            }

            KeyCode::Up
                if (self.core.input.is_empty() || self.matches_recalled())
                    && !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT)
                    && !key.modifiers.contains(KeyModifiers::SUPER)
                    && !key.modifiers.contains(KeyModifiers::META) =>
            {
                self.recall_prev();
                Outcome::Continue
            }
            KeyCode::Down
                if (self.core.input.is_empty() || self.matches_recalled())
                    && !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT)
                    && !key.modifiers.contains(KeyModifiers::SUPER)
                    && !key.modifiers.contains(KeyModifiers::META) =>
            {
                self.recall_next();
                Outcome::Continue
            }
            KeyCode::Up => {
                self.move_up();
                Outcome::Continue
            }
            KeyCode::Down => {
                self.move_down();
                Outcome::Continue
            }

            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT)
                    && !key.modifiers.contains(KeyModifiers::SUPER) =>
            {
                if !self.feed_burst_char(c, Instant::now()) {
                    self.insert(&c.to_string());
                }
                Outcome::Continue
            }
            _ => Outcome::Continue,
        };

        self.clamp_cursor();
        self.refresh_slash_state();
        outcome
    }

    pub fn paste(&mut self, text: &str) {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        self.insert(&normalized);
    }

    fn flush_burst(&mut self) {
        if let Some(pasted) = self.paste_burst.flush_before_modified_input() {
            self.paste(&pasted);
        }
    }

    fn feed_burst_char(&mut self, c: char, now: Instant) -> bool {
        let burst = &mut self.paste_burst;
        if !c.is_ascii() {
            match burst.on_plain_char_no_hold(now) {
                Some(CharDecision::BufferAppend) => {
                    burst.append_char_to_buffer(c, now);
                    true
                }
                Some(CharDecision::BeginBuffer { retro_chars }) => {
                    self.try_begin_buffer(retro_chars, c, now)
                }
                _ => false,
            }
        } else {
            match burst.on_plain_char(c, now) {
                CharDecision::RetainFirstChar => true,
                CharDecision::BeginBufferFromPending | CharDecision::BufferAppend => {
                    burst.append_char_to_buffer(c, now);
                    true
                }
                CharDecision::BeginBuffer { retro_chars } => {
                    self.try_begin_buffer(retro_chars, c, now)
                }
            }
        }
    }

    fn try_begin_buffer(&mut self, retro_chars: u16, c: char, now: Instant) -> bool {
        let cursor_byte = self
            .core
            .input
            .char_indices()
            .nth(self.core.cursor)
            .map(|(i, _)| i)
            .unwrap_or(self.core.input.len());
        let before = self.core.input[..cursor_byte].to_string();
        let burst = &mut self.paste_burst;
        if let Some(grab) = burst.decide_begin_buffer(now, &before, retro_chars as usize) {
            let grabbed_chars = grab.grabbed.chars().count();
            self.core
                .input
                .replace_range(grab.start_byte..cursor_byte, "");
            self.core.cursor = self.core.cursor.saturating_sub(grabbed_chars);
            burst.append_char_to_buffer(c, now);
            true
        } else {
            false
        }
    }

    pub fn refresh_slash_state(&mut self) {
        if commands::naming_command(&self.core.input) {
            let n = self.menu.matching(&self.core.input).len();
            if n > 0 {
                self.slash_selected = self.slash_selected.min(n - 1);
            } else {
                self.slash_selected = 0;
            }
        } else if !commands::is_slash_line(&self.core.input) {
            self.slash_dismissed = false;
        }
    }
}

fn is_burst_input(key: &KeyEvent) -> bool {
    match key.code {
        KeyCode::Char(_) => {
            !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT)
                && !key.modifiers.contains(KeyModifiers::SUPER)
        }
        KeyCode::Enter => true,
        _ => false,
    }
}

impl Composer {
    pub fn clamp_cursor(&mut self) {
        self.core.clamp_cursor();
    }

    pub fn insert(&mut self, text: &str) {
        self.core.insert(text);
    }

    pub fn backspace(&mut self) {
        let cursor = self.core.cursor_byte();
        for n in (1..=self.attachments.len()).rev() {
            let token = attachments::EditorAttachments::token(n);
            let start = cursor.saturating_sub(token.len());
            if self
                .core
                .input
                .get(start..cursor)
                .is_some_and(|s| s == token.as_str())
            {
                self.core.input.replace_range(start..cursor, "");
                self.core.cursor = start;
                self.attachments.remove(n);
                return;
            }
        }
        self.core.backspace();
    }

    pub fn attach_from_clipboard(&mut self) -> Result<String, attachments::AttachmentError> {
        let n = attachments::stage_clipboard(&mut self.attachments)?;
        self.insert_attachment_token(n);
        Ok(format!(
            "attached {}",
            attachments::EditorAttachments::token(n)
        ))
    }

    pub fn attach_path(
        &mut self,
        path: &std::path::Path,
    ) -> Result<String, attachments::AttachmentError> {
        let (p, media_type) = attachments::stage_path(path)?;
        let n = self.attachments.stage(p, media_type, false);
        self.insert_attachment_token(n);
        Ok(format!(
            "attached {}",
            attachments::EditorAttachments::token(n)
        ))
    }

    /// Puts what was taken back from the inbox where the cursor is: a
    /// prompt's text, its images staged again; a compaction as the command
    /// that asks for one.
    pub fn take_back(&mut self, item: InboxItem) -> Result<(), attachments::AttachmentError> {
        let text = ride_daemon::view::take_back_line(&item).text;
        if !text.is_empty() {
            self.insert(&text);
        }
        if let InboxItem::Prompt(content) = item {
            for block in &content {
                if let ContentBlock::Image {
                    source: ImageSource::Base64 { media_type, data },
                } = block
                {
                    attachments::stage_base64(&mut self.attachments, media_type, data)?;
                }
            }
        }
        Ok(())
    }

    fn insert_attachment_token(&mut self, n: usize) {
        let token = attachments::EditorAttachments::token(n);
        self.core.insert(&format!("{token} "));
    }

    pub fn push_history(&mut self, text: &str) {
        self.core.push_history(text);
    }

    pub fn recall_prev(&mut self) {
        self.core.recall_prev();
    }

    pub fn recall_next(&mut self) {
        self.core.recall_next();
    }

    pub fn matches_recalled(&self) -> bool {
        self.core.matches_recalled()
    }

    pub fn reset_history_nav(&mut self) {
        self.core.reset_history_nav();
    }

    pub fn move_left(&mut self) {
        self.core.move_left();
    }
    pub fn move_right(&mut self) {
        self.core.move_right();
    }
    pub fn move_word_left(&mut self) {
        self.core.move_word_left();
    }
    pub fn move_word_right(&mut self) {
        self.core.move_word_right();
    }
    pub fn move_line_start(&mut self) {
        self.core.move_line_start();
    }
    pub fn move_line_end(&mut self) {
        self.core.move_line_end();
    }
    pub fn move_up(&mut self) {
        self.core.move_up();
    }
    pub fn move_down(&mut self) {
        self.core.move_down();
    }
    pub fn delete_word_left(&mut self) {
        self.core.delete_word_left();
    }

    pub fn delete_to_line_start(&mut self) {
        let end = self.core.cursor;
        self.core.move_line_start();
        let start = self.core.cursor;
        if start >= end {
            self.backspace();
            return;
        }
        self.core.drain_chars(start, end);
    }

    pub fn clear(&mut self) {
        self.core.clear();
        self.slash_selected = 0;
        self.slash_dismissed = false;
        self.attachments.clear();
    }

    pub fn set_text(&mut self, text: String) {
        self.core.set_text(text);
        self.slash_dismissed = false;
    }

    pub fn total_height(&self, term_width: u16, term_height: u16, extra_chrome: u16) -> u16 {
        ui::editor_total_height(
            &self.core.input,
            term_width,
            term_height,
            extra_chrome,
            self.slash_menu_height(),
        )
    }

    pub fn sync_scroll(&mut self, view_rows: usize) {
        self.core.sync_scroll(view_rows);
    }

    /// Whether the slash menu shows: the cursor is on a command's name, and
    /// Esc has not closed it.
    pub fn slash_menu_open(&self) -> bool {
        commands::naming_command(&self.core.input) && !self.slash_dismissed
    }

    /// The slash menu's row budget: its rows and their count, or one row
    /// saying nothing matches.
    pub fn slash_menu_height(&self) -> u16 {
        if !self.slash_menu_open() {
            return 0;
        }
        match self.menu.matching(&self.core.input).len() {
            0 => 1,
            n => (n.min(SLASH_MAX_ROWS) + 1) as u16,
        }
    }
}

impl Composer {
    pub fn render(&self, frame: &mut Frame, area: Rect, meta: Vec<Span<'static>>) {
        let w = area.width.max(1) as usize;
        let body = Style::new().fg(TEXT_FG).bg(BG);
        let border = Style::new().fg(COMPOSER_FG).bg(BG);
        let slash_h = self.slash_menu_height();
        let box_h = self
            .total_height(area.width, u16::MAX, 0)
            .saturating_sub(slash_h)
            .max(EDITOR_BORDER_V + EDITOR_MIN_ROWS);
        let inner_h = (box_h - EDITOR_BORDER_V).max(1) as usize;
        let text_width = crate::text::body_width(w);

        let rows = ui::visual_rows(&self.core.input, text_width);
        let max_scroll = rows.len().saturating_sub(inner_h);
        let scroll = self.core.scroll.min(max_scroll);

        let mut lines: Vec<Line<'static>> = Vec::with_capacity((box_h + slash_h) as usize);
        let top = match meta.first() {
            Some(s) => Line::from(vec![
                Span::styled("─".repeat((CONTENT_PAD + LEAD).saturating_sub(1)), border),
                Span::styled(format!(" {} ", s.content), s.style),
                Span::styled(
                    "─".repeat(w.saturating_sub(CONTENT_PAD + LEAD + 1 + s.content.width())),
                    border,
                ),
            ]),
            None => Line::from(Span::styled("─".repeat(w.max(1)), border)),
        };
        lines.push(top);

        let blank = || Line::from(Span::styled(" ".repeat(w.max(1)), body));
        // The draft opens on a filled diamond — white, the text's own
        // colour, where a message's is orange: the draft is not the
        // message yet. An empty draft wraps to one empty row, so its mark
        // shows the same way: one path, empty or not.
        let mark = Style::new().fg(TEXT_FG).bg(BG);
        let text_lines: Vec<Line<'static>> =
            crate::text::wrapped(&self.core.input, text_width, body, 0)
                .into_iter()
                .enumerate()
                .map(|(index, l)| {
                    let marker = (index == 0).then_some(("◆", mark));
                    let mut line = Line::from(lead_span(marker, BG));
                    line.spans.extend(l.spans);
                    pad_to_width(&mut line.spans, w, body);
                    line
                })
                .collect();
        for i in 0..inner_h {
            match text_lines.get(i + scroll) {
                Some(l) => lines.push(l.clone()),
                None => lines.push(blank()),
            }
        }
        lines.push(Line::from(Span::styled("─".repeat(w.max(1)), border)));
        if slash_h > 0 {
            lines.extend(slash_lines(self, w));
        }
        frame.render_widget(Paragraph::new(lines), area);
    }
}

impl Composer {
    pub fn cursor_position(&self, area: Rect) -> Position {
        let width = area.width.max(1) as usize;
        let slash_h = self.slash_menu_height();
        let box_h = area
            .height
            .saturating_sub(slash_h)
            .max(EDITOR_BORDER_V + EDITOR_MIN_ROWS);
        let inner_h = box_h.saturating_sub(EDITOR_BORDER_V).max(1);
        let text_width = width.saturating_sub(CONTENT_PAD + LEAD).max(1);
        let pad = (CONTENT_PAD + LEAD) as u16;
        let text_area = Rect {
            x: area.x.saturating_add(pad),
            y: area.y.saturating_add(1),
            width: area.width.saturating_sub(pad).max(1),
            height: inner_h,
        };
        let view_rows = inner_h as usize;
        let rows = ui::visual_rows(&self.core.input, text_width);
        let max_scroll = rows.len().saturating_sub(view_rows);
        let scroll = self.core.scroll.min(max_scroll);
        let (cx, cy) = ui::cursor_offset(
            &self.core.input,
            self.core.cursor,
            text_width,
            view_rows,
            scroll as u16,
        );
        Position::new(text_area.x + cx, text_area.y + cy)
    }
}

/// The first of `n` matching commands the slash menu shows: `top`, moved as
/// little as keeps `selected` [`SLASH_MARGIN`] rows off the menu's edges.
fn slash_top(top: usize, selected: usize, n: usize) -> usize {
    let lowest = (selected + SLASH_MARGIN + 1).saturating_sub(SLASH_MAX_ROWS);
    let highest = selected.saturating_sub(SLASH_MARGIN);
    top.clamp(lowest, highest)
        .min(n.saturating_sub(SLASH_MAX_ROWS))
}

fn slash_lines(composer: &Composer, width: usize) -> Vec<Line<'static>> {
    if !composer.slash_menu_open() {
        let style = Style::new().bg(BG);
        return vec![Line::from(Span::styled(" ".repeat(width.max(1)), style))];
    }
    let filtered = composer.menu.matching(&composer.core.input);
    let white = Style::new().fg(TEXT_FG).bg(BG);
    let accent = Style::new().fg(SLASH_ACCENT).bg(BG);
    let muted = Style::new().fg(SLASH_MUTED).bg(BG);
    let primary_w = SLASH_NAME_WIDTH;
    let content_w = width.saturating_sub(CONTENT_PAD).max(1);

    if filtered.is_empty() {
        let mut spans = vec![
            Span::styled(" ".repeat(CONTENT_PAD), muted),
            Span::styled("(no matching command)", muted),
        ];
        crate::text::pad_to_width(&mut spans, width, muted);
        return vec![Line::from(spans)];
    }
    let selected = composer.slash_selected.min(filtered.len() - 1);
    let start = slash_top(composer.slash_top, selected, filtered.len());
    let mut lines = Vec::new();
    for (i, cmd) in filtered.iter().enumerate().skip(start).take(SLASH_MAX_ROWS) {
        let desc = if cmd.description.is_empty() {
            String::new()
        } else {
            let budget = content_w.saturating_sub(primary_w + 2);
            crate::text::truncate_to_display_width(&cmd.description, budget)
        };
        let gap = primary_w.saturating_sub(cmd.name.as_str().width()).max(1) + 1;
        let primary_padded = format!("{}{}", cmd.name, " ".repeat(gap));
        let name_style = if selected == i { accent } else { white };
        let mut spans = vec![
            Span::styled(" ".repeat(CONTENT_PAD), muted),
            Span::styled(primary_padded, name_style),
            Span::styled(desc, muted),
        ];
        let content: String = spans.iter().map(|s| s.content.clone()).collect();
        let used = content.width();
        spans.push(Span::styled(
            " ".repeat(width.saturating_sub(used).max(CONTENT_PAD)),
            muted,
        ));
        lines.push(Line::from(spans));
    }
    let count = format!(
        "{}{}/{}",
        " ".repeat(CONTENT_PAD),
        selected + 1,
        filtered.len()
    );
    lines.push(Line::from(Span::styled(format!("{count:<width$}"), muted)));
    lines
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn insert_keeps_slash_menu_dismissed() {
        let mut e = Composer::default();
        e.slash_dismissed = true;
        e.insert("/c");
        assert!(e.slash_dismissed);
        e.core.cursor = e.core.input.chars().count();
        assert_eq!(e.slash_menu_height(), 0, "dismissed menu stays closed");
    }

    #[test]
    fn slash_menu_height_tracks_the_matching_rows() {
        let mut e = Composer::default();
        e.insert("/");
        // Every command matches a bare slash, and the count rides under them.
        let offered = ride_runtime::slash::commands()
            .len()
            .min(SLASH_MAX_ROWS as usize);
        assert_eq!(
            e.slash_menu_height() as usize,
            offered + 1,
            "the commands, and the count"
        );
        e.insert("help ");
        assert_eq!(e.slash_menu_height(), 0, "a space closes it");
        e.core.input = "/zzz".into();
        assert_eq!(e.slash_menu_height(), 1);
    }

    #[test]
    fn the_slash_menu_scrolls_to_keep_the_selected_command_in_view() {
        let mut e = Composer::default();
        e.menu.items = (0..8)
            .map(|i| commands::MenuItem {
                name: format!("cmd{i}"),
                usage: format!("/cmd{i}"),
                description: String::new(),
                kind: commands::MenuKind::Daemon,
            })
            .collect();
        e.insert("/cmd");
        let mut press = |code, times| {
            for _ in 0..times {
                e.handle_key(KeyEvent::new(code, KeyModifiers::NONE), false);
            }
            let lines: Vec<String> = (slash_lines(&e, 40).iter())
                .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect();
            lines
        };
        // Going down, the selected command stops at the fourth row.
        let lines = press(KeyCode::Down, 4);
        assert!(
            lines[0].contains("cmd1") && lines[3].contains("cmd4"),
            "{lines:#?}"
        );
        assert_eq!(lines[5].trim(), "5/8");
        // Going up, at the second.
        let lines = press(KeyCode::Up, 2);
        assert!(
            lines[0].contains("cmd1") && lines[1].contains("cmd2"),
            "{lines:#?}"
        );
        let lines = press(KeyCode::Up, 1);
        assert!(
            lines[0].contains("cmd0") && lines[1].contains("cmd1"),
            "{lines:#?}"
        );
    }

    #[test]
    fn what_is_taken_back_returns_as_text_and_staged_images() {
        let mut e = Composer::default();
        let prompt = InboxItem::Prompt(vec![
            ContentBlock::Text {
                text: "[image #1] look".into(),
            },
            ContentBlock::Image {
                source: ImageSource::Base64 {
                    media_type: "image/png".into(),
                    data: "aGk=".into(),
                },
            },
        ]);
        e.take_back(prompt).unwrap();
        assert_eq!(e.core.input, "[image #1] look");
        assert_eq!(e.attachments.len(), 1);
        e.attachments.clear();

        let mut e = Composer::default();
        e.take_back(InboxItem::Compaction).unwrap();
        assert_eq!(e.core.input, "/compact");
    }

    #[test]
    fn delete_to_line_start_on_empty_is_inert() {
        let mut e = Composer::default();
        e.delete_to_line_start();
        assert_eq!(e.core.input, "");
        assert_eq!(e.core.cursor, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backspace_removes_whole_token_with_attachment() {
        let mut ed = Composer::default();
        ed.core.insert("look ");
        let n = ed.attachments.stage(
            std::env::temp_dir().join("ride-test-tok.png"),
            "image/png".into(),
            false,
        );
        ed.core
            .insert(&format!("{} ", attachments::EditorAttachments::token(n)));
        assert_eq!(ed.core.input, "look [image #1] ");
        assert_eq!(ed.attachments.len(), 1);

        ed.backspace();
        assert_eq!(ed.core.input, "look [image #1]");
        ed.backspace();
        assert_eq!(ed.core.input, "look ");
        assert_eq!(ed.attachments.len(), 0, "attachment dropped with its token");
    }
}

#[cfg(test)]
mod key_tests {
    use super::Composer;
    use crate::app::test_app;
    use crate::focus::Outcome;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// Marks the session busy the way the listing does: `busy` is what a
    /// badge reads, and it is the status' own shape said as one flag.
    fn mark_busy(app: &mut crate::app::App) {
        if let Some(crate::session::SessionInfo::Agent(agent)) = app.session.as_mut() {
            agent.status = ride_runtime::Status::Answering;
            agent.busy = true;
        }
    }

    fn handle_editor(app: &mut crate::app::App, key: KeyEvent) -> Outcome {
        let busy = app.is_agent_busy();
        app.composer.handle_key(key, busy)
    }

    #[test]
    fn ctrl_t_toggles_thinking_without_changing_the_draft() {
        let mut composer = Composer::default();
        composer.set_text("draft".into());
        let cursor = composer.core.cursor;
        assert_eq!(
            composer.handle_key(
                KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
                true,
            ),
            Outcome::Continue
        );
        assert_eq!(composer.core.input, "draft");
        assert_eq!(composer.core.cursor, cursor);
    }

    /// Bare arrows scroll the chat now (see focus), so Ctrl+P / Ctrl+N
    /// stay the way to move between a multi-line draft's rows.
    #[test]
    fn ctrl_p_and_ctrl_n_move_between_a_multiline_drafts_rows() {
        let mut composer = Composer::default();
        // "one\ntwo": a cursor is a character index, so 4 is the first of the
        // second row and 3 is the newline that ends the first.
        composer.set_text("one\ntwo".into());
        composer.core.cursor = 4;

        composer.handle_key(
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
            false,
        );
        assert_eq!(composer.core.cursor, 0, "Ctrl+P steps up a row");

        composer.handle_key(
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL),
            false,
        );
        assert_eq!(composer.core.cursor, 4, "Ctrl+N steps back down a row");
    }

    #[tokio::test]
    async fn esc_interrupts_busy_agent_in_chat_mode() {
        let mut app = test_app();
        mark_busy(&mut app);
        assert!(app.is_agent_busy());

        assert_eq!(
            handle_editor(&mut app, key(KeyCode::Esc)),
            Outcome::Interrupt
        );
    }

    #[tokio::test]
    async fn esc_is_noop_when_idle_in_chat_mode() {
        let mut app = test_app();
        assert!(!app.is_agent_busy());

        assert_eq!(
            handle_editor(&mut app, key(KeyCode::Esc)),
            Outcome::Continue
        );
    }

    #[tokio::test]
    async fn esc_dismisses_slash_menu_even_when_busy() {
        let mut app = test_app();
        mark_busy(&mut app);
        app.composer.core.input = "/comp".into();

        assert_eq!(
            handle_editor(&mut app, key(KeyCode::Esc)),
            Outcome::Continue
        );
        assert!(app.composer.slash_dismissed);
    }

    #[tokio::test]
    async fn empty_input_q_types_instead_of_quitting() {
        let mut app = test_app();
        assert!(app.composer.core.input.is_empty());

        assert_eq!(
            handle_editor(&mut app, key(KeyCode::Char('q'))),
            Outcome::Continue
        );

        let flushed = app
            .composer
            .paste_burst
            .flush_if_due(std::time::Instant::now() + std::time::Duration::from_millis(200));
        if let crate::paste_burst::FlushResult::Typed(c) = flushed {
            app.composer.insert(&c.to_string());
        }
        assert_eq!(app.composer.core.input, "q");
    }

    #[tokio::test]
    async fn super_v_does_not_type_text() {
        let mut app = test_app();
        let ev = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::SUPER);
        let _ = handle_editor(&mut app, ev);
        assert!(app.composer.core.input.is_empty());
    }

    #[tokio::test]
    async fn rapid_chars_are_buffered_then_flush_as_text() {
        let mut app = test_app();

        assert_eq!(
            handle_editor(&mut app, key(KeyCode::Char('h'))),
            Outcome::Continue
        );
        assert_eq!(
            handle_editor(&mut app, key(KeyCode::Char('i'))),
            Outcome::Continue
        );

        assert!(app.composer.core.input.is_empty());
        assert!(app.composer.paste_burst.is_active());

        let flushed = app
            .composer
            .paste_burst
            .flush_if_due(std::time::Instant::now() + std::time::Duration::from_millis(200));
        match flushed {
            crate::paste_burst::FlushResult::Paste(s) => app.composer.paste(&s),
            other => panic!("expected paste flush, got {other:?}"),
        }
        assert_eq!(app.composer.core.input, "hi");
    }

    #[tokio::test]
    async fn slow_typing_is_not_captured_by_burst() {
        let mut app = test_app();

        assert_eq!(
            handle_editor(&mut app, key(KeyCode::Char('a'))),
            Outcome::Continue
        );

        let flushed = app
            .composer
            .paste_burst
            .flush_if_due(std::time::Instant::now() + std::time::Duration::from_millis(200));
        assert!(matches!(
            flushed,
            crate::paste_burst::FlushResult::Typed('a')
        ));
        app.composer.insert("a");
        assert_eq!(app.composer.core.input, "a");
    }

    #[tokio::test]
    async fn rapid_image_path_burst_inserts_path_text() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("burst-shot.png");
        image::RgbaImage::from_pixel(1, 1, image::Rgba([1, 1, 1, 255]))
            .save(&png)
            .unwrap();

        let mut app = test_app();
        for c in png.to_str().unwrap().chars() {
            handle_editor(&mut app, key(KeyCode::Char(c)));
        }
        assert!(
            app.composer.paste_burst.is_active(),
            "path burst should buffer"
        );

        let flushed = app
            .composer
            .paste_burst
            .flush_if_due(std::time::Instant::now() + std::time::Duration::from_millis(200));
        match flushed {
            crate::paste_burst::FlushResult::Paste(s) => app.composer.paste(&s),
            other => panic!("expected paste flush, got {other:?}"),
        }

        assert_eq!(app.composer.core.input, png.to_str().unwrap());
    }

    #[tokio::test]
    async fn shift_enter_during_burst_inserts_newline_not_submit() {
        let mut app = test_app();
        for c in "ab".chars() {
            handle_editor(&mut app, key(KeyCode::Char(c)));
        }
        assert!(app.composer.paste_burst.is_active());

        assert_eq!(
            handle_editor(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),),
            Outcome::Continue
        );

        let flushed = app
            .composer
            .paste_burst
            .flush_if_due(std::time::Instant::now() + std::time::Duration::from_millis(200));
        match flushed {
            crate::paste_burst::FlushResult::Paste(s) => app.composer.paste(&s),
            other => panic!("expected paste flush, got {other:?}"),
        }
        assert_eq!(app.composer.core.input, "ab\n");
    }

    #[tokio::test]
    async fn enter_idle_flushes_burst_then_submits() {
        let mut app = test_app();
        for c in "ab".chars() {
            handle_editor(&mut app, key(KeyCode::Char(c)));
        }

        let flushed = app
            .composer
            .paste_burst
            .flush_if_due(std::time::Instant::now() + std::time::Duration::from_millis(200));
        if let crate::paste_burst::FlushResult::Paste(s) = flushed {
            app.composer.paste(&s);
        }
        assert_eq!(app.composer.core.input, "ab");

        assert_eq!(
            handle_editor(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),),
            Outcome::Submit,
            "a bare enter flushes the burst and submits"
        );
    }

    /// A paste without bracketed paste arrives as keys: its line breaks are
    /// bare enters a few milliseconds apart. Not one of them may send.
    #[tokio::test]
    async fn a_multiline_paste_arriving_as_keys_never_sends() {
        let mut app = test_app();
        for c in "line one".chars() {
            assert_eq!(
                handle_editor(&mut app, key(KeyCode::Char(c))),
                Outcome::Continue
            );
        }
        assert!(
            app.composer.paste_burst.is_active(),
            "a fast run of chars is a burst"
        );
        assert_eq!(
            handle_editor(&mut app, key(KeyCode::Enter)),
            Outcome::Continue,
            "the first line break of a paste is more of the paste"
        );
        for c in "line two".chars() {
            assert_eq!(
                handle_editor(&mut app, key(KeyCode::Char(c))),
                Outcome::Continue
            );
        }
        assert_eq!(
            handle_editor(&mut app, key(KeyCode::Enter)),
            Outcome::Continue,
            "the last line break of a paste is more of the paste"
        );

        let flushed = app
            .composer
            .paste_burst
            .flush_if_due(std::time::Instant::now() + std::time::Duration::from_millis(200));
        if let crate::paste_burst::FlushResult::Paste(s) = flushed {
            app.composer.paste(&s);
        }
        assert_eq!(app.composer.core.input, "line one\nline two\n");

        // And once the burst is over, a bare enter is the reader's own.
        assert_eq!(
            handle_editor(&mut app, key(KeyCode::Enter)),
            Outcome::Submit
        );
    }

    #[tokio::test]
    async fn ctrl_enter_breaks_the_line_instead_of_sending() {
        let mut app = test_app();
        handle_editor(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL),
        );
        assert_eq!(app.composer.core.input, "\n", "ctrl+enter is a newline");
    }
}
