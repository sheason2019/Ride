pub mod character_dialogue;
pub mod chat_scroll;
pub mod compact_summary;
pub mod control;
pub mod help_card;
pub mod history_list;
pub mod mcp_card;
pub mod thinking_block;
pub mod tool_card;
pub mod user_prompt;

use crate::chat::help_card::HelpCard;
use crate::chat::history_list::Rows;
use crate::chat::mcp_card::McpCard;
use crate::chat::{chat_scroll::ChatScroll, history_list::HistoryList};
use ride_daemon::prompts::Replica;
use tokio::sync::watch;
use uuid::Uuid;

/// One agent's chat, drawn from its history as the client holds it: the
/// help card, and how far back it is scrolled.
/// The id of the row at the end of the conversation: what a screen names as
/// the row it is watching grow.
fn last_row_id(replica: &Option<Replica>) -> Option<Uuid> {
    let replica = replica.as_ref()?;
    let at = replica.row_len().checked_sub(1)?;
    replica.row_at(at).map(|(record, _)| record.id)
}

pub struct Chat {
    history: watch::Receiver<Option<Replica>>,
    /// The help card, and the last record when it was shown: the next
    /// record hides it.
    help: Option<(HelpCard, Option<Uuid>)>,
    /// The MCP servers card `/mcp` shows the same way.
    mcp: Option<(McpCard, Option<Uuid>)>,
    history_list: HistoryList,
    chat_scroll: ChatScroll,
    viewport_height: usize,
    viewport_width: usize,
}

impl Chat {
    pub fn new(history: watch::Receiver<Option<Replica>>) -> Self {
        Self {
            history,
            help: None,
            mcp: None,
            history_list: HistoryList::default(),
            chat_scroll: ChatScroll::default(),
            viewport_height: 0,
            viewport_width: 0,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new(self.history.clone());
    }

    /// The copy a screen draws from, when one is held: the document, what the
    /// agent is doing, and the inbox — all of it read off the one value.
    pub fn replica(&self) -> watch::Ref<'_, Option<Replica>> {
        self.history.borrow()
    }
    /// The inbox as a screen lists it, empty when nothing is held.
    pub fn inbox(&self) -> Vec<ride_daemon::view::InboxLine> {
        self.history
            .borrow()
            .as_ref()
            .map(|replica| replica.inbox())
            .unwrap_or_default()
    }

    /// How many rows the screen draws, none when nothing is held.
    pub fn row_len(&self) -> usize {
        self.history
            .borrow()
            .as_ref()
            .map(|replica| replica.row_len())
            .unwrap_or(0)
    }

    pub fn history_list(&self) -> &HistoryList {
        &self.history_list
    }

    pub fn mark_dirty(&mut self) {
        self.history_list.dirty = true;
    }

    pub fn set_story(&mut self, is_story: bool) {
        self.history_list.set_story(is_story);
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

    pub fn toggle_thinking(&mut self) {
        self.chat_scroll
            .anchor_line(self.chat_scroll.top_line(), &self.history_list);
        self.history_list.toggle_thinking();
    }

    /// Every tool card folds or unfolds, as one command.
    pub fn toggle_tool(&mut self) {
        self.chat_scroll
            .anchor_line(self.chat_scroll.top_line(), &self.history_list);
        self.history_list.toggle_tool();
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

    fn page_step(&self) -> i32 {
        (self.viewport_height.max(4).saturating_sub(3)) as i32
    }

    pub fn rebuild_buffer(&mut self) {
        if self.history.has_changed().unwrap_or(false) {
            self.mark_dirty();
        }
        let width = self.viewport_width.max(1);
        if self.history_list.dirty || self.history_list.width() != width {
            let history = self.history.borrow_and_update();
            let last = last_row_id(&history);
            if self.help.as_ref().is_some_and(|(_, after)| *after != last) {
                self.help = None;
            }
            if self.mcp.as_ref().is_some_and(|(_, after)| *after != last) {
                self.mcp = None;
            }
            let rows = Rows {
                replica: history.as_ref(),
                help: self.help.as_ref().map(|(help, _)| help),
                mcp: self.mcp.as_ref().map(|(mcp, _)| mcp),
            };
            self.history_list.rebuild(&rows, width);
            self.history_list.dirty = false;
        }

        // The viewport's height alone may have changed, when the composer
        // grows or shrinks: the top line is resolved again regardless.
        let total = self.history_list.total_lines();
        let height = self.viewport_height.max(1);
        self.chat_scroll
            .recompute_top_line(total, height, &self.history_list);
    }

    /// Whether the chat is scrolled to the top of what it holds, where
    /// older records are wanted.
    pub fn at_top(&self) -> bool {
        !self.chat_scroll.is_following() && self.chat_scroll.top_line() == 0
    }

    /// Whether the list holds more lines than the viewport shows: bare
    /// arrow keys scroll it only when there is somewhere to scroll.
    pub fn scrollable(&self) -> bool {
        self.history_list.total_lines() > self.viewport_height.max(1)
    }

    /// The help card, at the end of the chat until the next record comes.
    pub fn show_help(&mut self, help: HelpCard) {
        let after = last_row_id(&self.history.borrow());
        self.help = Some((help, after));
        self.stick_to_bottom();
        self.mark_dirty();
    }

    /// The MCP servers card, at the end of the chat until the next record
    /// comes.
    pub fn show_mcp(&mut self, mcp: McpCard) {
        let after = last_row_id(&self.history.borrow());
        self.mcp = Some((mcp, after));
        self.stick_to_bottom();
        self.mark_dirty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::history_list::fixtures::*;
    use ride_runtime::store::model::prompts;
    use ride_runtime::{LiveState, Status};

    /// A live state while an answer is being written.
    fn writing_live() -> LiveState {
        LiveState {
            status: Status::Answering,
            ..Default::default()
        }
    }

    /// The answer being written, with `body` so far.
    fn writing_body(body: &str) -> prompts::Model {
        writing(assistant(
            2,
            vec![ride_ai::ContentBlock::Text { text: body.into() }],
        ))
    }

    #[test]
    fn the_answer_being_written_has_its_own_row() {
        let (history, rx) = watch::channel(None);
        history.send_modify(|h| {
            *h = Some(ride_daemon::prompts::history_of(&[user(1, "hi")]));
        });
        let mut view = Chat::new(rx);
        view.set_viewport(10, 80);
        for body in ["hel", "hello"] {
            history.send_modify(|h| {
                // The answer joins the document as it starts, and what
                // streams into it is what the row draws.
                let record = writing_body(body);
                *h = Some(ride_daemon::prompts::history_of(&[
                    user(1, "hi"),
                    record.clone(),
                ]));
                if let Some(h) = h.as_mut() {
                    h.set_state(writing_live())
                };
            });
        }
        view.rebuild_buffer();
        assert_eq!(view.history_list().row_ids(), vec![uid(1), uid(2)]);

        history.send_modify(|h| {
            if let Some(h) = h.as_mut() {
                h.set_state(LiveState::default())
            };
            *h = Some(ride_daemon::prompts::history_of(&[
                user(1, "hi"),
                assistant(2, text("hello")),
            ]));
        });
        view.rebuild_buffer();
        assert_eq!(view.history_list().row_ids(), vec![uid(1), uid(2)]);
    }

    #[test]
    fn a_following_view_keeps_its_bottom_when_only_its_height_changes() {
        let (history, rx) = watch::channel(None);
        let mut view = Chat::new(rx);
        history.send_modify(|h| {
            let records: Vec<_> = (1..=20).map(|n| user(n, "line")).collect();
            *h = Some(ride_daemon::prompts::history_of(&records));
        });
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
        let (history, rx) = watch::channel(None);
        let mut records: Vec<_> = (1..=10).map(|id| user(id, "message")).collect();
        records.push(assistant(
            11,
            vec![
                ride_ai::ContentBlock::Thinking(ride_ai::Thinking {
                    text: "thought\n".repeat(30),
                    signature: None,
                }),
                ride_ai::ContentBlock::Text {
                    text: "answer".into(),
                },
            ],
        ));
        history.send_modify(|h| {
            *h = Some(ride_daemon::prompts::history_of(&records));
        });
        let mut chat = Chat::new(rx);
        chat.set_viewport(8, 80);
        chat.rebuild_buffer();
        let top = chat.chat_scroll().top_line();
        let header = chat.history_list().row_range(uid(11)).unwrap().start;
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
