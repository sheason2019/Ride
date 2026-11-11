use ride_kernel::AgentView;

use ratatui::style::Style;
use ratatui::text::Span;

use crate::framed_list::{Item, Row};
use crate::theme::{BG, MUTED_FG, TEXT_FG};

/// One line of the agent list.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentRow {
    pub agent: AgentView,
}

pub fn index_after_delete(deleted_idx: Option<usize>, remaining_len: usize) -> Option<usize> {
    if remaining_len == 0 {
        return None;
    }
    Some(match deleted_idx {
        Some(i) if i > 0 => (i - 1).min(remaining_len - 1),
        _ => 0,
    })
}

impl AgentRow {
    /// The agent as rows of a [`FramedList`](crate::framed_list::FramedList):
    /// its name, status and when it last did something; then its work
    /// description if set.
    pub fn item(&self) -> Item {
        let text = Style::new().fg(TEXT_FG).bg(BG);
        let muted = Style::new().fg(MUTED_FG).bg(BG);
        let name = vec![Span::styled(self.agent.name.clone(), text)];
        let note = format!("{} · {}", self.agent.state_label, self.agent.time_label);
        let mut rows = vec![Row::new(name).right(vec![Span::styled(note, muted)])];

        let Some(description) = self
            .agent
            .description
            .as_deref()
            .filter(|d| !d.trim().is_empty())
        else {
            return rows;
        };
        rows.push(Row::new(vec![Span::styled(description.to_string(), text)]));
        rows
    }
}

#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;

    pub fn agent(id: &str, state_label: &str) -> AgentView {
        let busy = matches!(state_label, "answering" | "compacting");
        AgentView {
            id: id.into(),
            name: id.into(),
            model: Some("test-model".into()),
            effort: None,
            description: None,
            parent_id: None,
            state_label: state_label.into(),
            time_label: "just now".into(),
            status_label: String::new(),
            busy,
            interrupted: state_label == "interrupted",
            failed: (state_label == "failed").then(|| "down".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::agent;
    use super::*;

    fn rows_text(item: &Item) -> Vec<String> {
        let text =
            |spans: &[Span<'_>]| -> String { spans.iter().map(|s| s.content.as_ref()).collect() };
        item.iter()
            .map(|row| format!("{} | {}", text(&row.left), text(&row.right)))
            .collect()
    }

    fn row(agent: AgentView) -> AgentRow {
        AgentRow { agent }
    }

    #[test]
    fn index_after_delete_picks_previous_or_stays_first() {
        assert_eq!(index_after_delete(Some(0), 3), Some(0));
        assert_eq!(index_after_delete(Some(2), 3), Some(1));
        assert_eq!(index_after_delete(Some(1), 1), Some(0));
        assert_eq!(index_after_delete(None, 2), Some(0));
        assert_eq!(index_after_delete(Some(0), 0), None);
    }

    #[test]
    fn an_agent_shows_when_and_its_description() {
        let mut a = agent("alice", "failed");
        a.description = Some("fix the bug".into());
        let rows = rows_text(&row(a).item());
        assert!(rows[0].starts_with("alice | failed · "), "{rows:?}");
        assert_eq!(rows[1], "fix the bug | ");
    }

    #[test]
    fn an_agent_with_no_description_is_one_row() {
        let item = row(agent("alice", "idle")).item();
        let rows = rows_text(&item);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].starts_with("alice | idle · "), "{rows:?}");
    }
}
