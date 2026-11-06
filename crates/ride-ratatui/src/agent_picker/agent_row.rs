use ride_daemon::agents::{AgentInfo, time_label};

use ratatui::style::Style;
use ratatui::text::Span;

use crate::framed_list::{Item, Row};
use crate::theme::{BG, MUTED_FG, TEXT_FG};

/// One line of the agent list.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentRow {
    pub agent: AgentInfo,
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
        let name = vec![Span::styled(self.agent.record.name.clone(), text)];
        let mut note = self.agent.state_label().to_string();
        note = format!("{note} · {}", time_label(self.agent.seen_at));
        let mut rows = vec![Row::new(name).right(vec![Span::styled(note, muted)])];

        let Some(description) = self.agent.description() else {
            return rows;
        };
        rows.push(Row::new(vec![Span::styled(description.to_string(), text)]));
        rows
    }
}

#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;
    use ride_runtime::Status;
    use ride_runtime::store::model::agents;

    pub fn agent(id: &str, status: Status) -> AgentInfo {
        AgentInfo {
            record: agents::Model {
                id: id.into(),
                name: id.into(),
                model: Some("test-model".into()),
                effort: None,
                created_at: chrono::DateTime::from_timestamp_millis(0).unwrap().into(),
                parent_id: None,
                description: None,
                avatar: None,
                role: agents::AGENT_ROLE.into(),
                story_id: None,
                archived: false,
            },
            // A listing's `busy` is the status' own shape said as one flag,
            // which is how the daemon makes one: a fixture that named a
            // running status and left this false would be a row no daemon
            // could send.
            busy: status.is_busy(),
            status,
            failed: None,
            interrupted: false,
            usage_parts: Vec::new(),
            context_label: None,
            seen_at: Default::default(),
            status_label: String::new(),
            question: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::agent;
    use super::*;
    use ride_runtime::Status;

    /// Each row as its left side, then ` | ` and its right side.
    fn rows_text(item: &Item) -> Vec<String> {
        let text =
            |spans: &[Span<'_>]| -> String { spans.iter().map(|s| s.content.as_ref()).collect() };
        item.iter()
            .map(|row| format!("{} | {}", text(&row.left), text(&row.right)))
            .collect()
    }

    fn row(agent: AgentInfo) -> AgentRow {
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
        let mut a = agent("alice", Status::Failed("down".into()));
        a.seen_at = chrono::Utc::now();
        a.record.description = Some("fix the bug".into());
        let rows = rows_text(&row(a).item());
        assert!(rows[0].starts_with("alice | failed · "), "{rows:?}");
        assert_eq!(rows[1], "fix the bug | ");
    }

    #[test]
    fn an_agent_with_no_description_is_one_row() {
        let item = row(agent("alice", Status::Idle)).item();
        let rows = rows_text(&item);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].starts_with("alice | idle · "), "{rows:?}");
    }
}
