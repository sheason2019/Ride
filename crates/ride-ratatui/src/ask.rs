//! The question a run waits on, answered where the composer stands. The live
//! state names only the id of the waiting question; what was asked lives in
//! the row that made the call, so the two are read together here — the ask
//! part the view marks pending is the one that id answers, exactly as the
//! GUI's card finds it.

use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ride_daemon::prompts::Replica;
use ride_daemon::view::{self, AskQuestionView};
use ride_runtime::ask::AskAnswer;
use unicode_width::UnicodeWidthStr;

use crate::focus::Outcome;
use crate::text::{CONTENT_PAD, truncate_to_display_width, wrapped};
use crate::theme::{BG, COMPOSER_FG, ERROR_FG, MUTED_FG, SLASH_ACCENT, TEXT_FG};
use crate::ui;

/// The question the run waits on: the id an answer names, and what it asked.
pub struct WaitingAsk {
    pub id: String,
    pub questions: Vec<AskQuestionView>,
}

/// The waiting question as the history holds it, or none when nothing waits.
/// A question whose row has not arrived yet reads as none here; the next
/// history change brings it, and the panel opens then.
pub fn waiting(replica: Option<&Replica>) -> Option<WaitingAsk> {
    let history = replica?;
    let live = history.live_data();
    let id = live.waiting?;
    let len = history.row_len();
    let index = len.checked_sub(1)?;
    let (record, len) = history.row_at(index)?;
    // The last row's own results, read by the places its calls name.
    let (recorded, other) = history.results_at(index);
    let results: std::collections::HashMap<&str, &ride_ai::ToolResult> = recorded
        .iter()
        .chain(other.iter().copied())
        .map(|result| (result.tool_use_id.as_str(), result))
        .collect();
    let record = &record;
    let held: Vec<&ride_ai::ToolResult> = view::record_calls(record)
        .into_iter()
        .filter_map(|call| results.get(call).copied())
        .collect();
    let answers = view::answers(held, &live.returned);
    let running = view::Running {
        started: &live.tool_started,
        output: &live.tool_output,
        waiting: true,
    };
    let row = view::row(
        record,
        &answers,
        index,
        len,
        &running,
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
    );
    let questions = row
        .parts
        .into_iter()
        .find(|part| part.kind == "ask" && part.pending)
        .and_then(|part| part.questions)?;
    (!questions.is_empty()).then(|| WaitingAsk { id, questions })
}

/// The panel that answers a waiting question, standing where the composer
/// does: one question at a time, its options walked with the cursor, picked
/// with a number or the space bar, and written around where the question
/// allows it. The answer travels the same command path a chat message does.
pub struct AskPanel {
    /// The waiting question's id: what the answer names. Empty while no
    /// question waits.
    id: String,
    questions: Vec<AskQuestionView>,
    /// The question shown, one at a time: the GUI's card pages the same way.
    page: usize,
    /// The row the cursor is on: an option, or the free-text row last.
    cursor: usize,
    /// Whether the free-text row is being typed in.
    typing: bool,
    /// The options picked, by each question's position and its option's.
    picked: Vec<std::collections::BTreeSet<usize>>,
    /// What was written instead of — or beside — the options.
    other: Vec<crate::editor::Editor>,
    /// Why the last submit did not go, until a key moves the answer.
    note: Option<String>,
    /// An answer is in flight; the next one waits for its ack.
    sending: bool,
}

impl Default for AskPanel {
    fn default() -> Self {
        Self {
            id: String::new(),
            questions: Vec::new(),
            page: 0,
            cursor: 0,
            typing: false,
            picked: Vec::new(),
            other: Vec::new(),
            note: None,
            sending: false,
        }
    }
}

impl AskPanel {
    pub fn is_open(&self) -> bool {
        !self.id.is_empty()
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Closes the panel: the question it held is gone, answered or not.
    pub fn close(&mut self) {
        *self = Self::default();
    }

    /// Follows the live state: the same question keeps its place — answers
    /// half-made survive the updates around them — a new one opens fresh,
    /// and none closes the panel.
    pub fn sync(&mut self, waiting: Option<WaitingAsk>) {
        match waiting {
            Some(ask) if self.id == ask.id => {}
            Some(ask) => {
                let editors = ask
                    .questions
                    .iter()
                    .map(|_| crate::editor::Editor::new())
                    .collect();
                let picked = ask.questions.iter().map(|_| Default::default()).collect();
                *self = Self {
                    id: ask.id,
                    questions: ask.questions,
                    page: 0,
                    cursor: 0,
                    typing: false,
                    picked,
                    other: editors,
                    note: None,
                    sending: false,
                };
            }
            None => *self = Self::default(),
        }
    }

    /// An answer went out; the next one waits for its ack.
    pub fn sent(&mut self) {
        self.sending = true;
    }

    /// An answer came back short: let the user try again.
    pub fn retry(&mut self) {
        self.sending = false;
    }

    /// Whether the free-text row is being typed in, for the caret.
    pub fn typing(&self) -> bool {
        self.is_open() && self.typing
    }

    fn question(&self) -> &AskQuestionView {
        &self.questions[self.page.min(self.questions.len() - 1)]
    }

    /// The rows the cursor walks: the options, then the free-text row when
    /// the question leaves room for a written answer.
    fn rows(&self) -> usize {
        self.question().options.len() + usize::from(self.question().free_text)
    }

    /// What question `at` is answered with: the labels picked and any text
    /// written. A written answer stands alone unless more than one value may
    /// be chosen, when it joins the labels — the GUI's card answers the same
    /// way.
    fn values(&self, at: usize) -> Vec<String> {
        let question = &self.questions[at];
        let mut values: Vec<String> = question
            .options
            .iter()
            .enumerate()
            .filter(|(option, _)| self.picked[at].contains(option))
            .map(|(_, option)| option.label.clone())
            .collect();
        let written = if question.free_text {
            self.other[at].input.trim()
        } else {
            ""
        };
        if !written.is_empty() {
            if question.multi_select {
                values.push(written.to_string());
            } else {
                values = vec![written.to_string()];
            }
        }
        values
    }

    fn answered(&self, at: usize) -> bool {
        !self.values(at).is_empty()
    }

    /// Every question's answer, in the order they were asked. What the
    /// daemon reads of an empty list is a skip, so the panel only offers the
    /// send once each question has an answer.
    pub fn answers(&self) -> Vec<AskAnswer> {
        (0..self.questions.len())
            .map(|at| AskAnswer {
                question: at,
                values: self.values(at),
            })
            .collect()
    }

    /// Picks row `at`, or opens the free-text row when the cursor is on it.
    /// One choice replaces the last in a single-choice question; a written
    /// answer takes over from the option picked the same way.
    fn pick(&mut self, at: usize) {
        let (multi, free_text, options) = {
            let question = self.question();
            (
                question.multi_select,
                question.free_text,
                question.options.len(),
            )
        };
        if at >= options {
            if free_text {
                self.typing = true;
                self.note = None;
            }
            return;
        }
        if multi {
            if !self.picked[self.page].insert(at) {
                self.picked[self.page].remove(&at);
            }
        } else {
            self.picked[self.page].clear();
            self.picked[self.page].insert(at);
            self.other[self.page].clear();
        }
        self.note = None;
    }

    /// A key wrote into the free-text row. A single-choice question's picked
    /// option steps aside once words are there, as the GUI's card has its
    /// field do.
    fn typed(&mut self) {
        let multi = self.question().multi_select;
        if !multi && !self.other[self.page].input.trim().is_empty() {
            self.picked[self.page].clear();
        }
    }

    /// The panel's keys. The chat's own — scrolling, the thinking fold — keep
    /// working under it; Esc leaves the question the way the composer's busy
    /// Esc does, by interrupting the run that asks it, which drops the
    /// question with the run.
    pub fn handle_key(&mut self, key: KeyEvent) -> Outcome {
        if !self.is_open() {
            return Outcome::Continue;
        }
        match key.code {
            KeyCode::PageUp => return Outcome::ScrollUp,
            KeyCode::PageDown => return Outcome::ScrollDown,
            KeyCode::Char('t') if key.modifiers == KeyModifiers::CONTROL => {
                return Outcome::ToggleThinking;
            }
            KeyCode::Char('o') if key.modifiers == KeyModifiers::CONTROL => {
                return Outcome::ToggleTools;
            }
            _ => {}
        }
        if self.typing {
            self.handle_typing(key)
        } else {
            self.handle_select(key)
        }
    }

    fn handle_typing(&mut self, key: KeyEvent) -> Outcome {
        let rows = self.rows().max(1);
        let editor = &mut self.other[self.page];
        match key.code {
            KeyCode::Esc | KeyCode::Tab => self.typing = false,
            KeyCode::Enter => {
                self.typing = false;
                return self.advance();
            }
            KeyCode::Up => {
                self.typing = false;
                self.cursor = (self.cursor + rows - 1) % rows;
            }
            KeyCode::Down => {
                self.typing = false;
                self.cursor = (self.cursor + 1) % rows;
            }
            KeyCode::Left
                if !key.modifiers.contains(KeyModifiers::ALT)
                    && !key.modifiers.contains(KeyModifiers::SUPER)
                    && !key.modifiers.contains(KeyModifiers::META)
                    && !key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                editor.move_left();
            }
            KeyCode::Right
                if !key.modifiers.contains(KeyModifiers::ALT)
                    && !key.modifiers.contains(KeyModifiers::SUPER)
                    && !key.modifiers.contains(KeyModifiers::META)
                    && !key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                editor.move_right();
            }
            KeyCode::Home => editor.move_line_start(),
            KeyCode::End => editor.move_line_end(),
            KeyCode::Backspace => editor.backspace(),
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT)
                    && !key.modifiers.contains(KeyModifiers::SUPER) =>
            {
                editor.insert(&c.to_string());
            }
            _ => {}
        }
        editor.clamp_cursor();
        self.typed();
        Outcome::Continue
    }

    fn handle_select(&mut self, key: KeyEvent) -> Outcome {
        let rows = self.rows().max(1);
        let free_text = self.question().free_text;
        match key.code {
            KeyCode::Esc => return Outcome::Interrupt,
            KeyCode::Up => {
                self.cursor = (self.cursor + rows - 1) % rows;
                self.note = None;
            }
            KeyCode::Down => {
                self.cursor = (self.cursor + 1) % rows;
                self.note = None;
            }
            KeyCode::Left | KeyCode::Backspace if self.page > 0 => {
                // Going back also leaves the free-text row, so the earlier
                // answer can be picked over again.
                self.page -= 1;
                self.cursor = 0;
                self.typing = false;
                self.note = None;
            }
            KeyCode::Right => return self.advance(),
            KeyCode::Enter => {
                let on_other = free_text && self.cursor + 1 == self.rows();
                if on_other && self.other[self.page].input.trim().is_empty() {
                    // Enter on an empty free-text row is the shortest way to
                    // write an answer rather than pick one.
                    self.typing = true;
                    self.note = None;
                    return Outcome::Continue;
                }
                return self.advance();
            }
            KeyCode::Tab if free_text => {
                self.cursor = self.rows() - 1;
                self.typing = true;
                self.note = None;
            }
            KeyCode::Char(' ') => self.pick(self.cursor),
            KeyCode::Char(c) if c.is_ascii_digit() && c != '0' => {
                let at = (c as u8 - b'1') as usize;
                if at < self.question().options.len() {
                    self.cursor = at;
                    self.pick(at);
                }
            }
            _ => {}
        }
        Outcome::Continue
    }

    /// Enter: the next question once this one is answered, then the whole
    /// answer sent. A question left without one holds the panel there, as the
    /// GUI's card keeps its button dark until every question has an answer —
    /// the empty list a submit would carry reads as a skip.
    fn advance(&mut self) -> Outcome {
        if self.sending {
            return Outcome::Continue;
        }
        if !self.answered(self.page) {
            self.note = Some("pick an option or write one first".into());
            return Outcome::Continue;
        }
        self.note = None;
        if self.page + 1 < self.questions.len() {
            self.page += 1;
            self.cursor = 0;
            self.typing = false;
            return Outcome::Continue;
        }
        if let Some(missing) = (0..self.questions.len()).find(|at| !self.answered(*at)) {
            self.note = Some(format!("question {} is unanswered", missing + 1));
            return Outcome::Continue;
        }
        Outcome::SubmitAnswer
    }

    /// A paste lands in the free-text row, when it is being typed in.
    pub fn paste(&mut self, text: &str) {
        if !self.typing || !self.is_open() {
            return;
        }
        let editor = &mut self.other[self.page];
        editor.insert(&text.replace("\r\n", "\n").replace('\r', "\n"));
        editor.clamp_cursor();
        self.typed();
    }

    /// The rows the panel takes, borders included, never more than `cap`:
    /// what the chat's layout reserves for it.
    pub fn height(&self, width: usize, cap: u16) -> u16 {
        if !self.is_open() {
            return 0;
        }
        let needed = self.shape(width).lines.len() as u16 + 2;
        needed.clamp(3, cap.max(3))
    }

    /// Draws the panel into `area`, the composer's place: a titled rule
    /// above, the question and its rows, and the keys below.
    pub fn render(&self, frame: &mut Frame, area: Rect) {
        if !self.is_open() {
            return;
        }
        let width = area.width.max(1) as usize;
        let border = Style::new().fg(COMPOSER_FG).bg(BG);
        let accent = Style::new().fg(SLASH_ACCENT).bg(BG);
        let muted = Style::new().fg(MUTED_FG).bg(BG);
        let shape = self.shape(width);
        let mut lines = Vec::with_capacity(area.height as usize);
        let title = format!(" ? {} ", self.question().header.trim());
        let count = if self.questions.len() > 1 {
            format!(" {} ", self.page + 1)
        } else {
            String::new()
        };
        let title_w = title.width() + count.width();
        lines.push(Line::from(vec![
            Span::styled("─", border),
            Span::styled(title, accent),
            Span::styled(count, muted),
            Span::styled("─".repeat(width.saturating_sub(title_w + 1).max(1)), border),
        ]));
        let body_rows = area.height.saturating_sub(2) as usize;
        lines.extend(shape.lines.into_iter().take(body_rows));
        while lines.len() < area.height.saturating_sub(1) as usize {
            lines.push(Line::from(Span::styled(" ".repeat(width), border)));
        }
        let hint = format!(" {} ", self.hint());
        let hint_w = hint.width();
        lines.push(Line::from(vec![
            Span::styled("─", border),
            Span::styled(hint, muted),
            Span::styled("─".repeat(width.saturating_sub(hint_w + 1).max(1)), border),
        ]));
        frame.render_widget(Paragraph::new(lines), area);
    }

    /// Where the free-text row's caret sits, while it is being typed in.
    pub fn cursor_position(&self, area: Rect) -> Position {
        let width = area.width.max(1) as usize;
        let shape = self.shape(width);
        let (row, column) = shape.other.unwrap_or((0, CONTENT_PAD));
        let editor = &self.other[self.page.min(self.questions.len() - 1)];
        let text_width = width.saturating_sub(column).max(1);
        let (col, line) = ui::cursor_offset(&editor.input, editor.cursor, text_width, 99, 0);
        Position::new(
            area.x + column as u16 + col,
            area.y + 1 + row as u16 + line as u16,
        )
    }

    /// What the panel says of its keys, below the rows.
    fn hint(&self) -> String {
        if self.sending {
            return "sending…".into();
        }
        if self.typing {
            return "Enter confirm · Esc back".into();
        }
        let enter = if self.page + 1 < self.questions.len() {
            "next"
        } else {
            "answer"
        };
        let options = self.question().options.len();
        let pick = if self.question().multi_select {
            format!("1-{options} space toggle")
        } else {
            format!("1-{options} choose")
        };
        // The way back matters only once there is a page behind the one
        // shown.
        let back = if self.page > 0 { "← back · " } else { "" };
        if self.question().free_text {
            format!("↑↓ move · {pick} · Tab other · Enter {enter} · {back}Esc interrupt")
        } else {
            format!("↑↓ move · {pick} · Enter {enter} · {back}Esc interrupt")
        }
    }

    /// The body between the borders, and where the free-text row's text
    /// begins in it — the caret needs the same place the text is drawn at.
    fn shape(&self, width: usize) -> Shape {
        let question = self.question();
        let body = Style::new().fg(TEXT_FG).bg(BG);
        let muted = Style::new().fg(MUTED_FG).bg(BG);
        let accent = Style::new().fg(SLASH_ACCENT).bg(BG);
        let mut lines = Vec::new();
        lines.extend(
            wrapped(
                &question.question,
                width.saturating_sub(CONTENT_PAD).max(1),
                body,
                0,
            )
            .into_iter()
            .map(|line| padded(line, width, body)),
        );
        for (at, option) in question.options.iter().enumerate() {
            let cursor = !self.typing && at == self.cursor;
            let picked = self.picked[self.page].contains(&at);
            let mark = if cursor { accent } else { muted };
            let mut spans = vec![
                Span::styled(" ".repeat(CONTENT_PAD), body),
                Span::styled(if cursor { "› " } else { "  " }, mark),
                Span::styled(if picked { "✓ " } else { "  " }, body),
                Span::styled(format!("{}. ", at + 1), muted),
                Span::styled(option.label.clone(), if cursor { accent } else { body }),
            ];
            pad_to_width(&mut spans, width, body);
            lines.push(Line::from(spans));
            if !option.description.is_empty() {
                let indent = CONTENT_PAD + 6;
                let desc = truncate_to_display_width(
                    &option.description,
                    width.saturating_sub(indent).max(1),
                );
                let desc = desc.trim_end().to_string();
                let mut spans = vec![
                    Span::styled(" ".repeat(indent), muted),
                    Span::styled(desc, muted),
                ];
                pad_to_width(&mut spans, width, muted);
                lines.push(Line::from(spans));
            }
        }
        // The free-text row, where the question leaves room for one: its
        // label, then what was written. The caret lands after the label, and
        // what was written wraps like any other text, so a long answer stays
        // inside the panel.
        let mut other = None;
        if question.free_text {
            let row = lines.len();
            let editor = &self.other[self.page];
            let written = editor.input.trim();
            let cursor = self.typing || self.cursor + 1 == self.rows();
            let mark = if cursor { accent } else { muted };
            let label = if written.is_empty() && !self.typing {
                "Other…".to_string()
            } else {
                "Other: ".to_string()
            };
            let mut prefix = vec![
                Span::styled(" ".repeat(CONTENT_PAD), body),
                Span::styled(if cursor { "› " } else { "  " }, mark),
                Span::styled(if written.is_empty() { "  " } else { "✓ " }, body),
                Span::styled(label, if cursor { accent } else { muted }),
            ];
            let column: usize = prefix.iter().map(Span::width).sum();
            let text_style = if self.typing { body } else { muted };
            let text = wrapped(written, width.saturating_sub(column).max(1), text_style, 0);
            let mut text = text.into_iter();
            prefix.extend(text.next().map(|line| line.spans).unwrap_or_default());
            pad_to_width(&mut prefix, width, body);
            lines.push(Line::from(prefix));
            for line in text {
                lines.push(padded(line, width, body));
            }
            other = Some((row, column));
        }
        if let Some(note) = &self.note {
            let mut spans = vec![
                Span::styled(" ".repeat(CONTENT_PAD), body),
                Span::styled(note.clone(), Style::new().fg(ERROR_FG).bg(BG)),
            ];
            pad_to_width(&mut spans, width, body);
            lines.push(Line::from(spans));
        }
        Shape { lines, other }
    }
}

/// The body's lines, with the free-text row's place among them.
struct Shape {
    lines: Vec<Line<'static>>,
    /// The free-text row's line, and the column its text begins at.
    other: Option<(usize, usize)>,
}

/// One line moved in by the panel's left padding, filled to `width`.
fn padded(line: Line<'static>, width: usize, style: Style) -> Line<'static> {
    let mut spans = vec![Span::styled(" ".repeat(CONTENT_PAD), style)];
    spans.extend(line.spans);
    pad_to_width(&mut spans, width, style);
    Line::from(spans)
}

/// Fills `spans` with spaces until they span `width` columns.
fn pad_to_width(spans: &mut Vec<Span<'static>>, width: usize, style: Style) {
    let used: usize = spans.iter().map(Span::width).sum();
    if used < width {
        spans.push(Span::styled(" ".repeat(width - used), style));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyCode;
    use ride_daemon::view::AskOptionView;

    fn option(label: &str, description: &str) -> AskOptionView {
        AskOptionView {
            label: label.into(),
            description: description.into(),
        }
    }

    fn question(multi: bool, free_text: bool) -> AskQuestionView {
        AskQuestionView {
            header: "Where".into(),
            question: "Where do you go?".into(),
            multi_select: multi,
            free_text,
            options: vec![option("North", "cold"), option("South", "warm")],
        }
    }

    fn panel(multi: bool, free_text: bool) -> AskPanel {
        let mut panel = AskPanel::default();
        panel.sync(Some(WaitingAsk {
            id: "q1".into(),
            questions: vec![question(multi, free_text)],
        }));
        panel
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn a_single_pick_replaces_the_last_one() {
        let mut panel = panel(false, true);
        panel.handle_key(key(KeyCode::Char('1')));
        panel.handle_key(key(KeyCode::Char('2')));
        assert_eq!(panel.answers()[0].values, ["South"]);
    }

    #[test]
    fn a_written_answer_takes_over_from_the_pick() {
        let mut panel = panel(false, true);
        panel.handle_key(key(KeyCode::Char('1')));
        panel.handle_key(key(KeyCode::Tab));
        panel.handle_key(key(KeyCode::Char('h')));
        panel.handle_key(key(KeyCode::Char('i')));
        assert_eq!(panel.answers()[0].values, ["hi"]);
    }

    #[test]
    fn a_multi_pick_keeps_every_choice_beside_the_written_one() {
        let mut panel = panel(true, true);
        panel.handle_key(key(KeyCode::Char('1')));
        panel.handle_key(key(KeyCode::Char(' ')));
        panel.handle_key(key(KeyCode::Char('2')));
        panel.handle_key(key(KeyCode::Tab));
        panel.handle_key(key(KeyCode::Char('!')));
        assert_eq!(panel.answers()[0].values, ["North", "South", "!"]);
    }

    #[test]
    fn enter_sends_only_once_every_question_is_answered() {
        let mut panel = AskPanel::default();
        panel.sync(Some(WaitingAsk {
            id: "q1".into(),
            questions: vec![question(false, false), question(false, false)],
        }));
        assert!(matches!(
            panel.handle_key(key(KeyCode::Enter)),
            Outcome::Continue
        ));
        assert!(panel.note.is_some(), "the empty page holds the panel");
        panel.handle_key(key(KeyCode::Char('1')));
        assert!(
            matches!(panel.handle_key(key(KeyCode::Enter)), Outcome::Continue),
            "the first page only advances"
        );
        assert_eq!(panel.page, 1);
        assert!(
            matches!(panel.handle_key(key(KeyCode::Enter)), Outcome::Continue),
            "the second page is unanswered"
        );
        panel.handle_key(key(KeyCode::Char('2')));
        assert!(matches!(
            panel.handle_key(key(KeyCode::Enter)),
            Outcome::SubmitAnswer
        ));
    }

    #[test]
    fn the_same_question_keeps_its_answers_a_new_one_opens_fresh() {
        let mut panel = panel(false, false);
        panel.handle_key(key(KeyCode::Char('1')));
        panel.sync(Some(WaitingAsk {
            id: "q1".into(),
            questions: vec![question(false, false)],
        }));
        assert_eq!(panel.answers()[0].values, ["North"], "sync kept the pick");
        panel.sync(Some(WaitingAsk {
            id: "q2".into(),
            questions: vec![question(false, false)],
        }));
        assert!(panel.answers()[0].values.is_empty());
        panel.sync(None);
        assert!(!panel.is_open());
    }

    #[test]
    fn a_question_without_free_text_offers_no_written_answer() {
        let mut panel = panel(false, false);
        assert!(!panel.question().free_text);
        panel.handle_key(key(KeyCode::Tab));
        assert!(!panel.typing);
    }

    #[test]
    fn esc_interrupts_and_the_chat_keys_pass_through() {
        let mut panel = panel(false, false);
        assert!(matches!(
            panel.handle_key(key(KeyCode::Esc)),
            Outcome::Interrupt
        ));
        assert!(matches!(
            panel.handle_key(key(KeyCode::PageUp)),
            Outcome::ScrollUp
        ));
    }

    #[test]
    fn the_shape_survives_a_narrow_terminal() {
        let panel = panel(true, true);
        for width in [1usize, 2, 5, 20, 80] {
            assert!(!panel.shape(width).lines.is_empty());
            assert!(panel.height(width, 3) <= 3);
        }
    }

    /// The panel reads what the live state and the row that asked hold: the
    /// id from the one, the questions from the other, the same pair the
    /// GUI's card is built on.
    #[test]
    fn waiting_reads_the_pending_ask_from_the_last_row() {
        use crate::chat::history_list::fixtures::{assistant, user};
        use ride_ai::{ContentBlock, ToolCall};
        use ride_runtime::LiveState;

        let call = ContentBlock::ToolCall(ToolCall {
            id: "c1".into(),
            name: "ask_user".into(),
            input: serde_json::json!({
                "questions": [{
                    "question": "Where do you go?",
                    "header": "Where",
                    "multi_select": false,
                    "options": [
                        {"label": "North", "description": "cold"},
                        {"label": "South", "description": "warm"}
                    ]
                }]
            }),
        });
        let mut history =
            ride_daemon::prompts::history_of(&[user(1, "hi"), assistant(2, vec![call])]);
        assert!(waiting(Some(&history)).is_none(), "nothing waits yet");
        history.set_state(LiveState {
            waiting: Some("q1".into()),
            ..Default::default()
        });
        let found = waiting(Some(&history)).expect("the pending ask is found");
        assert_eq!(found.id, "q1");
        assert_eq!(found.questions.len(), 1);
        assert_eq!(found.questions[0].options.len(), 2);
        assert!(found.questions[0].free_text, "no field hid the free answer");
    }
}
