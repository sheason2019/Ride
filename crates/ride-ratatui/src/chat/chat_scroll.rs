use uuid::Uuid;

#[derive(Debug, Clone, Copy, Default)]
pub struct ChatScroll {
    top_row: Option<Uuid>,

    lines_from_top: usize,

    cached_top_line: usize,
}

impl ChatScroll {
    pub fn scroll(
        &mut self,
        delta: i32,
        total_lines: usize,
        height: usize,
        buffer: &crate::chat::history_list::HistoryList,
        at_newest: bool,
    ) {
        if total_lines == 0 || height == 0 {
            self.cached_top_line = 0;
            return;
        }
        let max_top = total_lines.saturating_sub(height);

        let top_line = self.resolve_top(total_lines, height, buffer);
        let new_top = if delta > 0 {
            top_line.saturating_sub(delta as usize)
        } else {
            (top_line + (-delta) as usize).min(max_top)
        };

        if at_newest && new_top >= max_top {
            self.top_row = None;
            self.lines_from_top = 0;
            self.cached_top_line = max_top;
            return;
        }

        self.anchor_line(new_top.min(max_top), buffer);
    }

    /// Hold the visible top while a row changes height.
    pub fn anchor_line(&mut self, line: usize, buffer: &crate::chat::history_list::HistoryList) {
        if let Some(&id) = buffer.visible_rows(line, line + 1).first()
            && let Some(r) = buffer.row_range(id)
        {
            self.top_row = Some(id);
            self.lines_from_top = line.saturating_sub(r.start);
        } else {
            self.top_row = None;
            self.lines_from_top = 0;
        }
        self.cached_top_line = line;
    }

    pub fn recompute_top_line(
        &mut self,
        total_lines: usize,
        height: usize,
        buffer: &crate::chat::history_list::HistoryList,
    ) {
        self.cached_top_line = self.resolve_top(total_lines, height, buffer);
    }

    fn resolve_top(
        &self,
        total_lines: usize,
        height: usize,
        buffer: &crate::chat::history_list::HistoryList,
    ) -> usize {
        if total_lines == 0 || height == 0 {
            return 0;
        }
        let max_top = total_lines.saturating_sub(height);
        match self.top_row {
            Some(id) => buffer
                .resolve_top(id, self.lines_from_top)
                .map(|top| top.min(max_top))
                .unwrap_or(max_top),
            None => max_top,
        }
    }

    pub fn top_line(&self) -> usize {
        self.cached_top_line
    }

    pub fn is_following(&self) -> bool {
        self.top_row.is_none()
    }

    pub fn stick_to_bottom(&mut self) {
        self.top_row = None;
        self.lines_from_top = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::history_list::HistoryList;
    use crate::chat::history_list::{Rows, fixtures};
    use ride_daemon::prompts::History;
    use ride_runtime::store::model::prompts;

    fn msg(id: u128, text: &str) -> prompts::Model {
        fixtures::user(id, text)
    }

    fn build(records: &[prompts::Model]) -> HistoryList {
        let history = history_of(records, "");
        let mut buf = HistoryList::default();
        buf.rebuild(
            &Rows {
                history: &history,
                help: None,
                mcp: None,
            },
            80,
        );
        buf
    }

    fn history_of(records: &[prompts::Model], answer: &str) -> History {
        let mut history = History::default();
        history.absorb(records.to_vec(), Default::default());
        if !answer.is_empty() {
            let mut record = fixtures::assistant(99, vec![]);
            if let ride_runtime::Prompt::Provider(prompt) = &mut record.prompt {
                prompt.content.push(ride_ai::ContentBlock::Text {
                    text: answer.into(),
                });
            }
            record.state = ride_runtime::State::Writing;
            history.set_live(ride_runtime::LiveState {
                status: ride_runtime::Status::Answering,
                ..Default::default()
            });
            history.set_draft(Some(fixtures::draft(record)));
        }
        history
    }

    #[test]
    fn following_starts_pinned_to_bottom() {
        let buf = build(&[msg(1, "a"), msg(2, "b"), msg(3, "c")]);
        let mut s = ChatScroll::default();
        s.recompute_top_line(buf.total_lines(), 2, &buf);
        assert!(s.is_following());
        assert_eq!(s.top_line(), buf.total_lines() - 2);
    }

    #[test]
    fn scroll_up_unfollows() {
        let buf = build(&[msg(1, "a"), msg(2, "b"), msg(3, "c")]);
        let mut s = ChatScroll::default();
        s.scroll(1, buf.total_lines(), 2, &buf, true);
        assert!(!s.is_following());
        assert!(s.top_row.is_some());
    }

    #[test]
    fn scroll_down_past_bottom_refollows() {
        let buf = build(&[msg(1, "a"), msg(2, "b"), msg(3, "c")]);
        let mut s = ChatScroll::default();
        s.scroll(1, buf.total_lines(), 2, &buf, true);
        assert!(!s.is_following());
        s.scroll(-100, buf.total_lines(), 2, &buf, true);
        assert!(s.is_following());
    }

    #[test]
    fn scroll_down_at_buffer_edge_does_not_follow_when_not_at_newest() {
        let buf = build(&[msg(1, "a"), msg(2, "b"), msg(3, "c")]);
        let mut s = ChatScroll::default();

        s.scroll(1, buf.total_lines(), 2, &buf, true);
        assert!(!s.is_following());

        s.scroll(-100, buf.total_lines(), 2, &buf, false);
        assert!(
            !s.is_following(),
            "should stay anchored, not jump to bottom"
        );
    }

    #[test]
    fn stick_to_bottom_resets() {
        let buf = build(&[msg(1, "a")]);
        let mut s = ChatScroll::default();
        s.scroll(1, buf.total_lines(), 2, &buf, true);
        assert!(!s.is_following());
        s.stick_to_bottom();
        assert!(s.is_following());
    }

    #[test]
    fn top_line_cached_after_scroll() {
        let buf = build(&[msg(1, "first message text"), msg(2, "second message text")]);
        let total = buf.total_lines();
        let height = 3;
        let mut s = ChatScroll::default();
        s.scroll(2, total, height, &buf, true);
        let t1 = s.top_line();

        let t2 = s.top_line();
        assert_eq!(t1, t2);
    }

    #[test]
    fn scroll_up_one_then_the_streamed_row_itself_grows() {
        let records = vec![msg(1, "first")];
        let history0 = history_of(&records, "short answer");
        let mut buf = HistoryList::default();
        buf.rebuild(
            &Rows {
                history: &history0,
                help: None,
                mcp: None,
            },
            80,
        );
        let mut s = ChatScroll::default();
        s.recompute_top_line(buf.total_lines(), 2, &buf);
        s.scroll(1, buf.total_lines(), 2, &buf, true);
        let anchored_top = s.top_line();
        let id = s.top_row;

        let history1 = history_of(
            &records,
            "short answer that keeps growing with much more streamed text so the same row gets taller and taller every frame",
        );
        buf.rebuild(
            &Rows {
                history: &history1,
                help: None,
                mcp: None,
            },
            80,
        );
        s.recompute_top_line(buf.total_lines(), 2, &buf);
        assert_eq!(s.top_row, id);
        assert_eq!(
            s.top_line(),
            anchored_top,
            "even a growing anchor row holds the view"
        );
    }

    #[test]
    fn a_streaming_row_below_the_anchor_does_not_drag_the_view() {
        let records = vec![msg(1, "first"), msg(2, "second")];
        let mut buf = build(&records);
        let total = buf.total_lines();
        let height = 3;
        let mut s = ChatScroll::default();
        s.scroll(2, total, height, &buf, true);
        let before = s.top_line();
        let anchor = s.top_row;

        let mut answer = String::from("a long answer that keeps growing line by line");
        for extra in [
            "more words",
            "even more words",
            "yet another line of output",
        ] {
            answer.push(' ');
            answer.push_str(extra);
            let history = history_of(&records, &answer);
            buf.rebuild(
                &Rows {
                    history: &history,
                    help: None,
                    mcp: None,
                },
                80,
            );
            s.recompute_top_line(buf.total_lines(), height, &buf);
        }

        assert_eq!(s.top_row, anchor, "the anchor row survives");
        assert_eq!(
            s.top_line(),
            before,
            "a streaming row below must not move the view"
        );
    }
}
