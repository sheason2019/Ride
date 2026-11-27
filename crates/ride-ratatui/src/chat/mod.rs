pub mod chat_scroll;
pub mod compact_summary;
pub mod help_card;
pub mod history_list;
pub mod rendered_row;
pub mod thinking_block;
pub mod tool_card;
pub mod user_prompt;

use crate::chat::help_card::HelpCard;
use crate::chat::history_list::Rows;
use crate::chat::{chat_scroll::ChatScroll, history_list::HistoryList};
use ride_std_types::ConversationMove;
use ride_std_types::view::{ConversationSnapshot, MessageDraft, PromptView};
use std::sync::Arc;
use tokio::sync::watch;

/// How a row of a conversation is read: by the agent's id and the row's place.
pub type ReadRow = Arc<dyn Fn(&str, usize) -> Option<PromptView> + Send + Sync>;

/// One agent's chat, drawn from the conversation the engine describes: the
/// help card, and how far back it is scrolled.
pub struct Chat {
    history: watch::Receiver<Option<ConversationSnapshot>>,
    /// One row of the selected conversation, read as asked.
    read_row: ReadRow,
    /// The help card, and how many rows the conversation held when it was
    /// shown: the next row hides it.
    help: Option<(HelpCard, usize)>,
    history_list: HistoryList,
    chat_scroll: ChatScroll,
    viewport_height: usize,
    viewport_width: usize,
}

impl Chat {
    pub fn new(history: watch::Receiver<Option<ConversationSnapshot>>, read_row: ReadRow) -> Self {
        Self {
            history,
            read_row,
            help: None,
            history_list: HistoryList::default(),
            chat_scroll: ChatScroll::default(),
            viewport_height: 0,
            viewport_width: 0,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new(self.history.clone(), Arc::clone(&self.read_row));
    }

    /// The selected conversation as the engine last described it, when one
    /// is: what the agent is doing and the inbox are read off it.
    pub fn conversation(&self) -> watch::Ref<'_, Option<ConversationSnapshot>> {
        self.history.borrow()
    }

    /// Notes one move of the engine's stream for the rows: which changed, or
    /// that every row may have. The next rebuild reads it.
    pub fn hear(&mut self, moved: ConversationMove) {
        self.history_list.hear(moved);
    }

    /// What the run is doing, off the copy the rows and the inbox come from.
    pub fn busy_label(&self) -> Option<&'static str> {
        match self.history.borrow().as_ref()?.state_label.as_deref()? {
            "answering" => Some("answering"),
            "compacting" => Some("compacting"),
            _ => None,
        }
    }

    /// The inbox as a screen lists it, empty when nothing is held.
    pub fn inbox(&self) -> Vec<MessageDraft> {
        self.history
            .borrow()
            .as_ref()
            .map(|snapshot| snapshot.inbox.clone())
            .unwrap_or_default()
    }

    /// How many rows the inbox panel draws at this width, none when nothing
    /// is held. A borrow does the counting; the drafts are never copied.
    pub fn inbox_height(&self, width: usize) -> u16 {
        self.history
            .borrow()
            .as_ref()
            .map(|snapshot| crate::inbox::height(&snapshot.inbox, width))
            .unwrap_or(0)
    }

    /// How many rows the screen draws, none when nothing is held.
    pub fn row_len(&self) -> usize {
        self.history
            .borrow()
            .as_ref()
            .map(|snapshot| snapshot.row_count as usize)
            .unwrap_or(0)
    }

    pub fn history_list(&self) -> &HistoryList {
        &self.history_list
    }

    pub fn mark_dirty(&mut self) {
        self.history_list.mark_dirty();
    }

    /// The spinner's beat: only the unsettled rows' clocks are drawn again.
    pub fn tick_clocks(&mut self) {
        self.history_list.tick_clocks();
    }

    pub fn chat_scroll(&self) -> &ChatScroll {
        &self.chat_scroll
    }

    pub fn set_viewport(&mut self, height: usize, width: usize) {
        self.viewport_height = height.max(1);
        self.viewport_width = width.max(1);
    }

    pub fn stick_to_bottom(&mut self) {
        self.chat_scroll.stick_to_bottom();
    }

    pub fn scroll_by_lines(&mut self, delta: i32) {
        if delta == 0 {
            return;
        }
        let height = self.viewport_height.max(1);
        let top = self.chat_scroll.top_line();
        if delta > 0 && top < (delta as usize).saturating_add(4) {
            if self.chat_scroll.is_following() {
                self.chat_scroll.anchor_line(top, &self.history_list);
            }
            let needed = (delta as usize).saturating_add(height).saturating_sub(top);
            if self.history_list.ensure_above(needed) {
                self.rebuild_buffer();
            }
        }
        let total = self.history_list.total_lines();
        self.chat_scroll
            .scroll(delta, total, height, &self.history_list, true);
    }

    pub fn page_up(&mut self) {
        let delta = self.page_step();
        self.scroll_by_lines(delta);
    }

    pub fn page_down(&mut self) {
        let delta = self.page_step();
        self.scroll_by_lines(-delta);
    }

    pub fn click_thinking(&mut self, column: usize, row: usize) -> bool {
        if column >= self.viewport_width || row >= self.viewport_height {
            return false;
        }
        let top = self.chat_scroll.top_line();
        if self.history_list.toggle_thinking_at(top + row) {
            self.chat_scroll.anchor_line(top, &self.history_list);
            return true;
        }
        false
    }

    /// A tool card's header, clicked: `true` when this click was one.
    pub fn click_tool(&mut self, column: usize, row: usize) -> bool {
        if column >= self.viewport_width || row >= self.viewport_height {
            return false;
        }
        let top = self.chat_scroll.top_line();
        if self.history_list.toggle_tool_at(top + row) {
            self.chat_scroll.anchor_line(top, &self.history_list);
            return true;
        }
        false
    }

    /// A report card's header, clicked: `true` when this click was one.
    pub fn click_report(&mut self, column: usize, row: usize) -> bool {
        if column >= self.viewport_width || row >= self.viewport_height {
            return false;
        }
        let top = self.chat_scroll.top_line();
        if self.history_list.toggle_report_at(top + row) {
            self.chat_scroll.anchor_line(top, &self.history_list);
            return true;
        }
        false
    }

    fn page_step(&self) -> i32 {
        (self.viewport_height.max(4).saturating_sub(3)) as i32
    }

    pub fn rebuild_buffer(&mut self) {
        if self.history.has_changed().unwrap_or(false) {
            self.mark_dirty();
        }
        let width = self.viewport_width.max(1);
        let height = self.viewport_height.max(1);
        if self.history_list.dirty
            || self.history_list.width() != width
            || self.history_list.needs_more_for(
                self.chat_scroll.top_row_id(),
                self.chat_scroll.lines_from_top(),
                height,
            )
        {
            let history = self.history.borrow_and_update();
            if self.help.is_some() {
                let rows = history
                    .as_ref()
                    .map(|snapshot| snapshot.row_count as usize)
                    .unwrap_or(0);
                if self.help.as_ref().is_some_and(|(_, after)| *after != rows) {
                    self.help = None;
                }
            }
            let rows = Rows {
                snapshot: history.as_ref(),
                row: &|index| {
                    history
                        .as_ref()
                        .and_then(|snapshot| (self.read_row)(&snapshot.agent_id, index))
                },
                help: self.help.as_ref().map(|(help, _)| help),
            };
            self.history_list
                .rebuild_viewport(&rows, width, height, self.chat_scroll.top_row_id());
            self.history_list.dirty = false;
        }

        // The viewport's height alone may have changed, when the composer
        // grows or shrinks: the top line is resolved again regardless.
        let total = self.history_list.total_lines();
        self.chat_scroll
            .recompute_top_line(total, height, &self.history_list);
    }

    /// Whether the list holds more lines than the viewport shows: bare
    /// arrow keys scroll it only when there is somewhere to scroll.
    pub fn scrollable(&self) -> bool {
        self.history_list.total_lines() > self.viewport_height.max(1)
            || self.history_list.has_more_above()
    }

    /// The help card, at the end of the chat until the next record comes.
    pub fn show_help(&mut self, help: HelpCard) {
        let after = self
            .history
            .borrow()
            .as_ref()
            .map(|snapshot| snapshot.row_count as usize)
            .unwrap_or(0);
        self.help = Some((help, after));
        self.stick_to_bottom();
        self.mark_dirty();
    }
}

#[cfg(test)]
mod tests {
    use crate::chat::history_list::fixtures::*;
    use serde_json::json;

    /// The answer being written, with `body` so far.
    fn writing_body(body: &str) -> serde_json::Value {
        writing(assistant(2, vec![json!({ "type": "text", "text": body })]))
    }

    #[test]
    fn the_answer_being_written_has_its_own_row() {
        let (screen, mut view) = Screen::chat();
        view.set_viewport(10, 80);
        for body in ["hel", "hello"] {
            // The answer joins the document as it starts, and what
            // streams into it is what the row draws.
            screen.show(&[user(1, "hi"), writing_body(body)]);
        }
        view.rebuild_buffer();
        assert_eq!(view.history_list().row_ids(), vec![0, 1]);

        screen.show(&[user(1, "hi"), assistant(2, text("hello"))]);
        view.rebuild_buffer();
        assert_eq!(view.history_list().row_ids(), vec![0, 1]);
    }

    #[test]
    fn a_following_view_keeps_its_bottom_when_only_its_height_changes() {
        let (screen, mut view) = Screen::chat();
        let records: Vec<_> = (1..=20).map(|n| user(n, "line")).collect();
        screen.show(&records);
        view.set_viewport(10, 80);
        view.rebuild_buffer();
        let total = view.history_list().total_lines();
        assert_eq!(view.chat_scroll().top_line(), total - 10);

        view.set_viewport(6, 80);
        view.rebuild_buffer();
        assert_eq!(view.chat_scroll().top_line(), total - 6);
    }

    #[test]
    fn opening_thinking_holds_the_view_and_ignores_clicks_in_the_composer() {
        let (screen, mut chat) = Screen::chat();
        let mut records: Vec<_> = (1..=10).map(|id| user(id, "message")).collect();
        records.push(assistant(
            11,
            vec![
                json!({ "type": "thinking", "text": "thought\n".repeat(30), "signature": null }),
                json!({ "type": "text", "text": "answer" }),
            ],
        ));
        screen.show(&records);
        chat.set_viewport(8, 80);
        chat.rebuild_buffer();
        let top = chat.chat_scroll().top_line();
        let header = chat.history_list().row_range(10).unwrap().start;
        let before = chat.history_list().total_lines();
        chat.click_thinking(0, 8);
        chat.rebuild_buffer();
        assert_eq!(chat.history_list().total_lines(), before);
        assert!(chat.chat_scroll().is_following());

        chat.click_thinking(2, header - top);
        chat.rebuild_buffer();
        assert!(chat.history_list().total_lines() > before);
        assert_eq!(chat.chat_scroll().top_line(), top);
        assert!(!chat.chat_scroll().is_following());
        chat.click_thinking(2, header - top);
        chat.rebuild_buffer();
        assert_eq!(chat.history_list().total_lines(), before);
        assert_eq!(chat.chat_scroll().top_line(), top);
    }
}
