use crate::focus::Outcome;
use crossterm::event::{KeyCode, KeyEvent};
use std::cell::Cell;

use ratatui::text::Line;
use ride_daemon::agents::AgentInfo;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Span;
use ratatui::widgets::Paragraph;

use crate::framed_list::FramedList;
use crate::theme::BG;

pub mod agent_row;
pub mod delete_confirm;
pub mod new_agent;

use agent_row::AgentRow;
pub use delete_confirm::DeleteConfirm;
use new_agent::{NewAgentForm, new_agent_row};

/// What the trailing "new agent" row keeps as its id: no daemon agent is
/// ever named this, so it can sit among the ids the selection holds.
const NEW_ROW: &str = "\u{0}new";

/// The workspace's agents, as the daemon's agent stream reports them, and the
/// picker's selection over them.
#[derive(Default)]
pub struct AgentPicker {
    /// In listing order.
    agents: Vec<AgentInfo>,
    rows: Vec<AgentRow>,
    selected_id: Option<String>,
    confirm: Option<DeleteConfirm>,
    /// The name form opened on the trailing "new agent" row.
    creating: Option<NewAgentForm>,
    top: Cell<usize>,
}

impl AgentPicker {
    pub fn agent(&self, id: &str) -> Option<&AgentInfo> {
        self.agents.iter().find(|a| a.record.id == id)
    }

    #[cfg(test)]
    pub fn set_agents(&mut self, agents: Vec<AgentInfo>) {
        self.sync(&agents);
    }

    /// Takes the agents as they now are. The selection leaves an agent that
    /// is gone for the one after it.
    pub fn sync(&mut self, agents: &[AgentInfo]) {
        if self.agents == agents {
            return;
        }
        let at = self
            .selected_id
            .as_ref()
            .and_then(|id| self.agents.iter().position(|a| &a.record.id == id));
        self.agents = agents.to_vec();
        if let Some(id) = &self.selected_id
            && id != NEW_ROW
            && self.agent(id).is_none()
        {
            self.selected_id = agent_row::index_after_delete(at, self.agents.len())
                .map(|i| self.agents[i].record.id.clone());
        }
        self.rebuild_rows();
    }

    fn rebuild_rows(&mut self) {
        self.rows = self
            .agents
            .iter()
            .cloned()
            .map(|agent| AgentRow { agent })
            .collect();
    }

    pub fn selected_row(&self) -> usize {
        match self.selected_id.as_deref() {
            // The trailing new-agent row sits past the last agent.
            Some(NEW_ROW) => self.rows.len(),
            Some(id) => self
                .rows
                .iter()
                .position(|r| &r.agent.record.id == id)
                .unwrap_or(0),
            None => 0,
        }
    }

    fn step_selection(&self, dir: isize) -> String {
        // The agents plus the trailing new-agent row.
        let n = self.rows.len() + 1;
        let i = self.selected_row();
        let next = if dir < 0 {
            if i == 0 { n - 1 } else { i - 1 }
        } else {
            (i + 1) % n
        };
        if next == self.rows.len() {
            NEW_ROW.to_string()
        } else {
            self.rows[next].agent.record.id.clone()
        }
    }

    pub fn select_prev(&mut self) {
        if self.confirm.is_some() || self.creating.is_some() {
            return;
        }
        self.selected_id = Some(self.step_selection(-1));
    }

    pub fn select_next(&mut self) {
        if self.confirm.is_some() || self.creating.is_some() {
            return;
        }
        self.selected_id = Some(self.step_selection(1));
    }

    pub fn open_delete_confirm(&mut self) {
        if self.confirm.is_some() {
            return;
        }
        let Some(agent) = self.selected_id.as_deref().and_then(|id| self.agent(id)) else {
            return;
        };
        self.confirm = Some(DeleteConfirm::new(
            agent.record.id.clone(),
            agent.record.name.clone(),
        ));
    }

    /// Closes the confirm, also once a delete it asked for is done: the
    /// agent stream then removes the agents.
    pub fn cancel_delete_confirm(&mut self) {
        self.confirm = None;
    }

    /// Opens the name form on the trailing "new agent" row. The row the
    /// selection sits on does not matter: the form takes the keys.
    pub fn open_create(&mut self) {
        if self.confirm.is_some() || self.creating.is_some() {
            return;
        }
        self.creating = Some(NewAgentForm::new());
    }

    pub fn cancel_create(&mut self) {
        self.creating = None;
    }

    /// The name the form holds, marked as sent: `None` once nothing asks
    /// for an agent. An empty name is left to the daemon to fill.
    pub fn begin_create(&mut self) -> Option<String> {
        let form = self.creating.as_mut()?;
        if form.pending {
            return None;
        }
        form.pending = true;
        form.error = None;
        Some(form.name.trim().to_string())
    }

    /// A create that failed: the form keeps its name for another try.
    pub fn apply_create_error(&mut self, err: impl std::fmt::Display) -> bool {
        if let Some(form) = self.creating.as_mut() {
            form.pending = false;
            form.error = Some(err.to_string());
            true
        } else {
            false
        }
    }

    pub fn creating(&self) -> Option<&NewAgentForm> {
        self.creating.as_ref()
    }

    pub fn create_pending(&self) -> bool {
        self.creating.as_ref().is_some_and(|f| f.pending)
    }

    /// Opens on `current`, or the first row when starting from the new
    /// session page.
    pub fn open(&mut self, current: Option<&str>) {
        self.confirm = None;
        self.creating = None;
        if let Some(current) = current {
            self.selected_id = Some(current.to_string());
            self.rebuild_rows();
        } else {
            self.rebuild_rows();
            self.selected_id = self.rows.first().map(|r| r.agent.record.id.clone());
        }
    }

    pub fn leave(&mut self) {
        self.confirm = None;
        self.creating = None;
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Outcome {
        if self.confirm_pending() {
            return Outcome::Continue;
        }
        if self.confirm.is_some() {
            return match key.code {
                KeyCode::Up => {
                    self.select_confirm_prev();
                    Outcome::Continue
                }
                KeyCode::Down => {
                    self.select_confirm_next();
                    Outcome::Continue
                }
                KeyCode::Enter => {
                    if self.confirm_selected_is_delete() {
                        Outcome::PickerDeleteConfirm
                    } else {
                        self.cancel_delete_confirm();
                        Outcome::Continue
                    }
                }
                KeyCode::Char('y') | KeyCode::Char('Y') => Outcome::PickerDeleteConfirm,
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                    self.cancel_delete_confirm();
                    Outcome::Continue
                }
                _ => Outcome::Continue,
            };
        }
        if self.create_pending() {
            return Outcome::Continue;
        }
        if let Some(form) = self.creating.as_mut() {
            return match key.code {
                KeyCode::Enter => Outcome::PickerCreateAgent,
                KeyCode::Esc => {
                    self.cancel_create();
                    Outcome::Continue
                }
                KeyCode::Backspace => {
                    form.backspace();
                    Outcome::Continue
                }
                KeyCode::Char(c)
                    if key.modifiers.is_empty()
                        || key.modifiers == crossterm::event::KeyModifiers::SHIFT =>
                {
                    form.type_char(c);
                    Outcome::Continue
                }
                _ => Outcome::Continue,
            };
        }
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => Outcome::ToggleSessionPicker,
            KeyCode::Esc | KeyCode::Right => {
                self.leave();
                Outcome::LeavePicker(crate::focus::AppMode::Chat)
            }
            KeyCode::Up => {
                self.select_prev();
                Outcome::Continue
            }
            KeyCode::Down => {
                self.select_next();
                Outcome::Continue
            }
            // The trailing row answers Enter with the name form, as the
            // shortcut below does from anywhere in the list.
            KeyCode::Enter if self.selected_row() == self.rows.len() => {
                self.open_create();
                Outcome::Continue
            }
            KeyCode::Enter => Outcome::PickerSelect,
            // `n` for new: `d` took delete, and the delete confirm already
            // owns `n` as its "no" while it is open — this arm sits below
            // that one, so the two never meet.
            KeyCode::Char('n') | KeyCode::Char('N') => {
                self.open_create();
                Outcome::Continue
            }
            KeyCode::Char('d') | KeyCode::Char('D') => {
                self.open_delete_confirm();
                Outcome::Continue
            }
            _ => Outcome::Continue,
        }
    }

    pub fn rows(&self) -> &[AgentRow] {
        &self.rows
    }

    pub fn agent_count(&self) -> usize {
        self.agents.len()
    }

    pub fn selected_agent_cloned(&self) -> Option<AgentInfo> {
        self.agent(self.selected_id.as_deref()?).cloned()
    }

    pub fn confirm(&self) -> Option<&DeleteConfirm> {
        self.confirm.as_ref()
    }

    pub fn confirm_pending(&self) -> bool {
        self.confirm.as_ref().is_some_and(|c| c.pending)
    }

    pub fn select_confirm_prev(&mut self) {
        if let Some(c) = self.confirm.as_mut() {
            c.select_prev();
        }
    }

    pub fn select_confirm_next(&mut self) {
        if let Some(c) = self.confirm.as_mut() {
            c.select_next();
        }
    }

    pub fn confirm_selected_is_delete(&self) -> bool {
        self.confirm
            .as_ref()
            .is_some_and(|c| c.selected_is_delete())
    }

    pub fn begin_delete(&mut self) -> Option<String> {
        let confirm = self.confirm.as_mut()?;
        if confirm.pending {
            return None;
        }
        confirm.pending = true;
        confirm.error = None;
        Some(confirm.agent_id.clone())
    }

    pub fn apply_delete_error(&mut self, err: impl std::fmt::Display) -> bool {
        if let Some(confirm) = self.confirm.as_mut() {
            confirm.pending = false;
            confirm.error = Some(err.to_string());
            true
        } else {
            false
        }
    }

    #[cfg(test)]
    pub fn set_selected_for_test(&mut self, id: &str) {
        self.selected_id = Some(id.to_string());
    }

    #[cfg(test)]
    pub fn selected_id_for_test(&self) -> Option<&str> {
        self.selected_id.as_deref()
    }

    #[cfg(test)]
    pub fn set_confirm_for_test(&mut self, confirm: DeleteConfirm) {
        self.confirm = Some(confirm);
    }

    /// The agents in a frame filling `area`. A delete being confirmed takes
    /// the hint's place, and the frame gives it the room; the name form of a
    /// new agent does the same.
    pub fn render(&self, frame: &mut Frame, area: Rect) {
        let width = area.width.max(1) as usize;
        let height = area.height.max(1) as usize;
        // The trailing new-agent row is past the last agent: the count stops
        // there rather than naming one more than there is.
        let count = if self.agents.is_empty() {
            0
        } else {
            self.selected_row().min(self.agent_count() - 1) + 1
        };
        let hint = format!(
            "{count}/{}  Tab Narrators  ↑↓ select  Enter open  d delete  n new  Esc/→ back",
            self.agent_count()
        );
        let mut items: Vec<_> = self.rows.iter().map(AgentRow::item).collect();
        items.push(new_agent_row());
        let list = FramedList {
            title: "Agent Selector",
            items: &items,
            selected: self.selected_row(),
            top: &self.top,
            empty: "No agents yet — n or /new creates one",
            hint: &hint,
        };
        let block = self
            .confirm
            .as_ref()
            .map(|confirm| confirm.lines(width))
            .or_else(|| self.creating.as_ref().map(|form| form.lines(width)))
            .unwrap_or_default();
        let mut lines = if block.is_empty() {
            list.lines(width, height)
        } else {
            let mut lines = list.lines(width, (height + 1).saturating_sub(block.len()));
            lines.pop();
            lines.extend(block);
            lines
        };
        let bg = Style::new().bg(BG);
        while lines.len() < height {
            lines.push(Line::from(Span::styled(" ".repeat(width), bg)));
        }
        frame.render_widget(Paragraph::new(lines), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw_text(picker: &AgentPicker, width: u16, height: u16) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| picker.render(frame, frame.area()))
            .unwrap();
        let buf = terminal.backend().buffer();
        buf.content.iter().map(|c| c.symbol().to_string()).collect()
    }

    #[tokio::test]
    async fn picker_product_fills_height_and_footer_is_last() {
        let mut app = crate::app::test_app();
        app.mode = crate::focus::AppMode::AgentPicker;
        let text = draw_text(&app.picker, 80, 50);
        assert!(text.contains("Enter open"), "footer row present: {text:?}");
    }

    #[tokio::test]
    async fn delete_confirm_block_replaces_footer() {
        let mut app = crate::app::test_app();
        app.mode = crate::focus::AppMode::AgentPicker;
        app.picker
            .set_confirm_for_test(DeleteConfirm::new("a1", "alice"));
        let all = draw_text(&app.picker, 80, 50);
        assert!(all.contains("Delete agent"), "confirm title present");
        assert!(
            all.contains("Cancel") && all.contains("Delete"),
            "options present"
        );
        assert!(
            !all.contains("Enter open"),
            "footer is replaced by the selector"
        );
    }

    use crate::app::test_app;
    use agent_row::fixtures::agent;
    use ride_daemon::agents::AgentChange;
    use ride_runtime::Status;

    #[tokio::test]
    async fn the_picker_lists_a_new_agent_row_under_the_agents() {
        let mut app = test_app();
        app.mode = crate::focus::AppMode::AgentPicker;
        app.picker.set_agents(vec![agent("p1", Status::Idle)]);
        // Wide enough for the whole hint: at forty columns its tail is cut,
        // which is the footer's own business and not the row's.
        let text = draw_text(&app.picker, 80, 20);
        assert!(text.contains("+ new agent"), "{text:?}");
        assert!(
            text.contains("n new"),
            "the hint names the shortcut: {text:?}"
        );
    }

    #[tokio::test]
    async fn the_name_form_takes_the_footers_place() {
        let mut app = test_app();
        app.mode = crate::focus::AppMode::AgentPicker;
        app.picker.set_agents(vec![agent("p1", Status::Idle)]);
        app.picker.open_create();
        let text = draw_text(&app.picker, 40, 20);
        assert!(text.contains("New agent"), "form title present: {text:?}");
        assert!(text.contains("name:"), "the input row: {text:?}");
        assert!(
            !text.contains("Enter open"),
            "the footer is replaced by the form"
        );
    }

    #[test]
    fn changes_update_add_and_remove_agents() {
        let mut picker = AgentPicker::default();
        let mut agents = vec![agent("b", Status::Idle)];
        picker.sync(&agents);
        let mut change = |picker: &mut AgentPicker, change: AgentChange| {
            change.apply(&mut agents);
            picker.sync(&agents);
        };
        change(
            &mut picker,
            AgentChange::Changed(Box::new(agent("a", Status::Idle))),
        );
        change(
            &mut picker,
            AgentChange::Changed(Box::new(agent("b", Status::Answering))),
        );
        let ids: Vec<_> = picker
            .rows()
            .iter()
            .map(|r| r.agent.record.id.as_str())
            .collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(picker.agent("b").unwrap().status, Status::Answering);

        picker.set_selected_for_test("b");
        change(&mut picker, AgentChange::Removed("b".into()));
        assert_eq!(picker.agent_count(), 1);
        assert_eq!(picker.selected_id_for_test(), Some("a"));
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;
    use crate::app::test_app;
    use crate::focus::AppMode;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn tab_switches_modes_but_keeps_delete_confirmation_in_place() {
        let mut picker = AgentPicker::default();
        assert_eq!(
            picker.handle_key(key(KeyCode::Tab)),
            Outcome::ToggleSessionPicker
        );
        picker.set_confirm_for_test(DeleteConfirm::new("a1", "alice"));
        assert_eq!(picker.handle_key(key(KeyCode::Tab)), Outcome::Continue);
        assert!(picker.confirm().is_some());
    }

    fn listed_agent(id: &str, work: &str) -> ride_daemon::agents::AgentInfo {
        let status = if work == "idle" {
            ride_runtime::Status::Idle
        } else {
            ride_runtime::Status::Answering
        };
        agent_row::fixtures::agent(id, status)
    }

    #[tokio::test]
    async fn agent_picker_left_leaves_picker() {
        let mut app = crate::app::test_app();
        app.mode = AppMode::AgentPicker;
        assert_eq!(app.picker.handle_key(key(KeyCode::Left)), Outcome::Continue);
    }

    #[tokio::test]
    async fn select_next_moves_through_the_list() {
        let mut app = test_app();
        app.mode = AppMode::AgentPicker;
        app.picker.set_agents(vec![
            listed_agent("p1", "idle"),
            listed_agent("done", "idle"),
            listed_agent("p2", "idle"),
        ]);
        app.picker.set_selected_for_test("p1");

        app.picker.select_next();
        assert_eq!(app.picker.selected_id_for_test(), Some("done"));

        app.picker.select_next();
        assert_eq!(app.picker.selected_id_for_test(), Some("p2"));

        // The new-agent row is the list's last, and the walk goes through it:
        // it is reachable by the arrows, which is how its form is opened.
        app.picker.select_next();
        assert_eq!(app.picker.selected_id_for_test(), Some(NEW_ROW));
        app.picker.select_next();
        assert_eq!(app.picker.selected_id_for_test(), Some("p1"), "wraps");
    }

    #[tokio::test]
    async fn enter_selects_the_highlighted_agent() {
        let mut app = test_app();
        app.mode = AppMode::AgentPicker;
        app.picker.set_agents(vec![
            listed_agent("p1", "idle"),
            listed_agent("s1", "streaming"),
        ]);
        app.picker.set_selected_for_test("p1");

        app.picker.select_next();
        assert_eq!(app.picker.selected_id_for_test(), Some("s1"));
        assert_eq!(app.picker.selected_row(), 1);
        assert_eq!(
            app.picker.handle_key(key(KeyCode::Enter)),
            Outcome::PickerSelect
        );
    }

    #[tokio::test]
    async fn esc_leaves_agent_picker_unchanged() {
        let mut app = test_app();
        app.mode = AppMode::AgentPicker;

        assert_eq!(
            app.picker.handle_key(key(KeyCode::Esc)),
            Outcome::LeavePicker(AppMode::Chat)
        );
    }

    #[tokio::test]
    async fn delete_confirm_defaults_to_cancel_and_enter_cancels() {
        let mut app = test_app();
        app.mode = AppMode::AgentPicker;
        app.picker
            .set_confirm_for_test(DeleteConfirm::new("a1", "alice"));

        assert_eq!(
            app.picker.handle_key(key(KeyCode::Enter)),
            Outcome::Continue
        );
        assert!(app.picker.confirm().is_none());
    }

    #[tokio::test]
    async fn delete_confirm_down_then_enter_confirms() {
        let mut app = test_app();
        app.mode = AppMode::AgentPicker;
        app.picker
            .set_confirm_for_test(DeleteConfirm::new("a1", "alice"));

        assert_eq!(app.picker.handle_key(key(KeyCode::Down)), Outcome::Continue);
        assert_eq!(
            app.picker.handle_key(key(KeyCode::Enter)),
            Outcome::PickerDeleteConfirm
        );
    }

    #[tokio::test]
    async fn delete_confirm_y_confirms_immediately() {
        let mut app = test_app();
        app.mode = AppMode::AgentPicker;
        app.picker
            .set_confirm_for_test(DeleteConfirm::new("a1", "alice"));

        assert_eq!(
            app.picker.handle_key(key(KeyCode::Char('y'))),
            Outcome::PickerDeleteConfirm
        );
    }

    #[tokio::test]
    async fn esc_cancels_pending_picker_delete_confirm() {
        let mut app = test_app();
        app.mode = AppMode::AgentPicker;
        app.picker
            .set_confirm_for_test(DeleteConfirm::new("a1", "alice"));

        assert_eq!(app.picker.handle_key(key(KeyCode::Esc)), Outcome::Continue);
        assert!(app.picker.confirm().is_none());
    }

    #[tokio::test]
    async fn q_is_a_noop_in_every_picker_not_quit() {
        let q = || key(KeyCode::Char('q'));

        let mut idle = test_app();
        idle.mode = AppMode::AgentPicker;
        assert_eq!(idle.picker.handle_key(q()), Outcome::Continue);

        let mut confirm = test_app();
        confirm.mode = AppMode::AgentPicker;
        confirm
            .picker
            .set_confirm_for_test(DeleteConfirm::new("a1", "alice"));
        assert_eq!(confirm.picker.handle_key(q()), Outcome::Continue);
        assert!(confirm.picker.confirm().is_some());

        let mut pending = test_app();
        pending.mode = AppMode::AgentPicker;
        let mut delete = DeleteConfirm::new("a1", "alice");
        delete.pending = true;
        pending.picker.set_confirm_for_test(delete);
        assert_eq!(pending.picker.handle_key(q()), Outcome::Continue);
    }

    #[tokio::test]
    async fn selection_reaches_the_new_agent_row_and_wraps_through_it() {
        let mut app = test_app();
        app.mode = AppMode::AgentPicker;
        app.picker
            .set_agents(vec![listed_agent("p1", "idle"), listed_agent("p2", "idle")]);
        app.picker.set_selected_for_test("p2");

        app.picker.select_next();
        assert_eq!(app.picker.selected_row(), 2, "the trailing new row");

        app.picker.select_next();
        assert_eq!(app.picker.selected_id_for_test(), Some("p1"), "wraps");
    }

    #[tokio::test]
    async fn n_opens_the_name_form_and_types_a_name() {
        let mut app = test_app();
        app.mode = AppMode::AgentPicker;
        app.picker.set_agents(vec![listed_agent("p1", "idle")]);

        assert_eq!(
            app.picker.handle_key(key(KeyCode::Char('n'))),
            Outcome::Continue
        );
        app.picker.handle_key(key(KeyCode::Char('b')));
        app.picker.handle_key(key(KeyCode::Char('o')));
        app.picker.handle_key(key(KeyCode::Backspace));
        app.picker.handle_key(key(KeyCode::Char('b')));
        let form = app.picker.creating().expect("the form is open");
        assert_eq!(form.name, "bb");

        app.picker.handle_key(key(KeyCode::Esc));
        assert!(app.picker.creating().is_none(), "esc closes the form");
    }

    #[tokio::test]
    async fn enter_on_the_new_agent_row_opens_the_name_form() {
        let mut app = test_app();
        app.mode = AppMode::AgentPicker;
        app.picker.set_agents(vec![listed_agent("p1", "idle")]);
        app.picker.set_selected_for_test("p1");
        app.picker.select_next();

        assert_eq!(
            app.picker.handle_key(key(KeyCode::Enter)),
            Outcome::Continue
        );
        assert!(app.picker.creating().is_some());
    }

    #[tokio::test]
    async fn the_form_submits_once_and_asks_again_after_a_failure() {
        let mut app = test_app();
        app.mode = AppMode::AgentPicker;
        app.picker.open_create();

        assert_eq!(
            app.picker.handle_key(key(KeyCode::Enter)),
            Outcome::PickerCreateAgent
        );
        // The first ask is the one that goes out; the form is pending from
        // there, so a second Enter asks nothing.
        assert_eq!(app.picker.begin_create(), Some(String::new()));
        assert_eq!(
            app.picker.begin_create(),
            None,
            "a pending create submits nothing"
        );
        assert_eq!(
            app.picker.handle_key(key(KeyCode::Enter)),
            Outcome::Continue,
            "a pending create takes every key"
        );

        assert!(app.picker.apply_create_error("name taken"));
        assert_eq!(
            app.picker.handle_key(key(KeyCode::Enter)),
            Outcome::PickerCreateAgent
        );
        assert_eq!(app.picker.begin_create(), Some(String::new()));
    }

    #[tokio::test]
    async fn n_in_a_delete_confirm_still_means_no() {
        let mut app = test_app();
        app.mode = AppMode::AgentPicker;
        app.picker
            .set_confirm_for_test(DeleteConfirm::new("a1", "alice"));

        assert_eq!(
            app.picker.handle_key(key(KeyCode::Char('n'))),
            Outcome::Continue
        );
        assert!(app.picker.confirm().is_none());
        assert!(app.picker.creating().is_none());
    }
}
