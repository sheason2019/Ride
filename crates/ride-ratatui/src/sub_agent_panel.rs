//! The sub-agents of the open conversation, at the foot of the chat: one row
//! each — what it is doing, for how long — indented under the agent that
//! spawned it, however deep the chain runs.
//!
//! The rows come from the same listing the picker reads: a sub-agent whose
//! runtime stands open is in it, and this panel keeps the part of that
//! listing whose parent chain reaches the open conversation. Which idle rows
//! are merged, and whether that merge is open, is a `bool` here — the panel's
//! own, not a field in the conversation's document.
//!
//! It is its own band of the layout, never part of the status bar:
//! [`SubAgentPanel::height`] is what the layout asks for, and the composer is
//! told the same number through `extra_chrome` so the editor never draws over
//! it.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ride_kernel::view::{AgentState, AgentView};
use unicode_width::UnicodeWidthStr;

use crate::app::{App, interrupt_agent, switch_to_session};
use crate::bus::BusHandle;
use crate::composer::Composer;
use crate::focus::{Outcome, PanelAction};
use crate::loader;
use crate::session::SessionInfo;
use crate::text::{CONTENT_PAD, pad_to_width};
use crate::theme::{BG, ERROR_FG, MUTED_FG, RIDE_ORANGE, TEXT_FG, THINKING_FG};

/// The rows the panel may take. Past this, the last row counts what is left.
pub const MAX_ROWS: usize = 5;

/// Idle rows past this many under one parent fold into a single row.
const MAX_IDLE: usize = 3;

/// What one level of nesting indents by.
const INDENT: usize = 2;

/// One line of the panel, at the depth it sits under the open conversation.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskRow {
    /// A sub-agent with something to say: running, failed, interrupted, or
    /// idle with work of its own below it. Boxed: the row is a line of text,
    /// and the view it names is far larger than the other two shapes.
    Agent { agent: Box<AgentView>, depth: usize },
    /// The idle sub-agents of one parent, folded into one row.
    Idle { count: usize, depth: usize },
    /// The rows the panel's height had no room for.
    More { count: usize },
}

impl TaskRow {
    /// How far the row sits under the open conversation.
    pub fn depth(&self) -> usize {
        match self {
            Self::Agent { depth, .. } | Self::Idle { depth, .. } => *depth,
            Self::More { .. } => 0,
        }
    }
}

/// The rows the tree under `root` draws: parents before their children, the
/// live work first and the idle rows of a parent folded after it.
pub fn rows_of(root: &str, agents: &[AgentView], unfolded: bool) -> Vec<TaskRow> {
    let mut rows = Vec::new();
    push_children(root, agents, 1, unfolded, &mut rows);
    rows
}

fn push_children(
    parent: &str,
    agents: &[AgentView],
    depth: usize,
    unfolded: bool,
    rows: &mut Vec<TaskRow>,
) {
    // A row holds its place in the open while anything below it is running,
    // failed or stopped: folding it would fold away the reason to look.
    let (idle, active): (Vec<&AgentView>, Vec<&AgentView>) = children_of(parent, agents)
        .into_iter()
        .partition(|agent| is_quiet(agent) && children_of(&agent.id, agents).is_empty());

    for agent in active {
        rows.push(TaskRow::Agent {
            agent: Box::new(agent.clone()),
            depth,
        });
        push_children(&agent.id, agents, depth + 1, unfolded, rows);
    }
    if !unfolded && idle.len() > MAX_IDLE {
        rows.push(TaskRow::Idle {
            count: idle.len(),
            depth,
        });
        return;
    }
    for agent in idle {
        rows.push(TaskRow::Agent {
            agent: Box::new(agent.clone()),
            depth,
        });
        push_children(&agent.id, agents, depth + 1, unfolded, rows);
    }
}

fn children_of<'a>(parent: &str, agents: &'a [AgentView]) -> Vec<&'a AgentView> {
    agents
        .iter()
        .filter(|agent| agent.parent_id.as_deref() == Some(parent))
        .collect()
}

/// Whether nothing is happening on this row itself: no run, no failure, no
/// stop left behind.
fn is_quiet(agent: &AgentView) -> bool {
    matches!(agent.state, AgentState::Idle)
}

/// The panel as it stands: one conversation's sub-agents, the row the cursor
/// is on, and whether the idle fold is open.
#[derive(Debug, Default)]
pub struct SubAgentPanel {
    /// Every depth, in listing order: what the rows are built from.
    agents: Vec<AgentView>,
    /// The whole model; [`SubAgentPanel::visible_rows`] is the part the
    /// height shows.
    rows: Vec<TaskRow>,
    selected: usize,
    unfolded: bool,
    focused: bool,
}

impl SubAgentPanel {
    /// Takes the listing as it now is, for the conversation rooted at `root`.
    pub fn sync(&mut self, root: &str, agents: &[AgentView]) {
        self.agents = agents
            .iter()
            .filter(|agent| descends_from(root, agents, agent))
            .cloned()
            .collect();
        self.rebuild(root);
    }

    fn rebuild(&mut self, root: &str) {
        self.rows = rows_of(root, &self.agents, self.unfolded);
        self.selected = self.selected.min(self.height().saturating_sub(1) as usize);
        if self.rows.is_empty() {
            self.focused = false;
        }
    }

    /// Forgets the conversation's rows: another conversation's sub-agents are
    /// not this one's, and the cursor has nothing left to stand on.
    pub fn clear(&mut self) {
        self.agents.clear();
        self.rows.clear();
        self.selected = 0;
        self.unfolded = false;
        self.focused = false;
    }

    /// The rows the height shows, the last of them counting what did not fit.
    pub fn visible_rows(&self) -> Vec<TaskRow> {
        let height = self.height() as usize;
        if self.rows.len() <= height {
            return self.rows.clone();
        }
        let mut rows: Vec<TaskRow> = self.rows[..height - 1].to_vec();
        rows.push(TaskRow::More {
            count: self.rows.len() - (height - 1),
        });
        rows
    }

    /// The band the layout must leave it: nothing when there is no one to
    /// show, and never more than [`MAX_ROWS`].
    pub fn height(&self) -> u16 {
        self.rows.len().min(MAX_ROWS) as u16
    }

    /// Whether a row is work in flight — what the spinner's beat follows.
    pub fn is_busy(&self) -> bool {
        self.agents.iter().any(AgentView::is_busy)
    }

    /// How many are running, for the status bar's count.
    pub fn busy_count(&self) -> usize {
        self.agents.iter().filter(|agent| agent.is_busy()).count()
    }

    pub fn is_focused(&self) -> bool {
        self.focused
    }

    pub fn focus(&mut self) {
        self.focused = !self.rows.is_empty();
    }

    pub fn blur(&mut self) {
        self.focused = false;
    }

    /// Whether `agent_id` is one of the rows: where the failure of a stop
    /// belongs, once it is the panel that asked for it.
    pub fn shows(&self, agent_id: &str) -> bool {
        self.agents.iter().any(|agent| agent.id == agent_id)
    }

    /// The row's agent, as the listing has it.
    pub fn agent(&self, agent_id: &str) -> Option<&AgentView> {
        self.agents.iter().find(|agent| agent.id == agent_id)
    }

    /// Whether a bare `Down` belongs to the panel rather than to the composer:
    /// the panel has rows, no menu of its own wants the key, and the composer's
    /// cursor already stands on its last visual row. That edge is what hands
    /// the arrow over, and only then — above it the arrow still walks the
    /// draft, as it always did.
    pub fn takes_down(&self, composer: &Composer) -> bool {
        if self.rows.is_empty() || composer.slash_menu_open() {
            return false;
        }
        let width = composer.core.text_width.max(1);
        let input = &composer.core.input;
        let (row, _) = crate::editor::cursor_visual_pos(input, composer.core.cursor, width);
        row + 1 >= crate::text::visual_row_count(input, width)
    }

    pub fn handle_key(&mut self, key: crossterm::event::KeyEvent) -> Outcome {
        let last = self.height().saturating_sub(1) as usize;
        match key.code {
            crossterm::event::KeyCode::Esc => {
                self.focused = false;
                Outcome::Continue
            }
            crossterm::event::KeyCode::Up => {
                self.selected = self.selected.saturating_sub(1);
                Outcome::Continue
            }
            crossterm::event::KeyCode::Down => {
                self.selected = (self.selected + 1).min(last);
                Outcome::Continue
            }
            crossterm::event::KeyCode::Enter => self.open_selected(),
            crossterm::event::KeyCode::Char('x') if key.modifiers.is_empty() => {
                self.interrupt_selected()
            }
            _ => Outcome::Continue,
        }
    }

    /// Enter: the idle fold opens, or the row's own conversation is entered.
    fn open_selected(&mut self) -> Outcome {
        match self.visible_rows().get(self.selected) {
            Some(TaskRow::Idle { .. }) => {
                self.unfolded = true;
                Outcome::Continue
            }
            Some(TaskRow::Agent { agent, .. }) => {
                Outcome::EnterSubAgents(PanelAction::Open(agent.id.clone()))
            }
            _ => Outcome::Continue,
        }
    }

    fn interrupt_selected(&mut self) -> Outcome {
        match self.visible_rows().get(self.selected) {
            Some(TaskRow::Agent { agent, .. }) if agent.is_busy() => {
                Outcome::EnterSubAgents(PanelAction::Interrupt(agent.id.clone()))
            }
            _ => Outcome::Continue,
        }
    }

    pub fn render(&self, frame: &mut Frame, area: Rect) {
        if area.height == 0 {
            return;
        }
        let lines = self.lines(area.width.max(1) as usize);
        frame.render_widget(Paragraph::new(lines), area);
    }

    /// One line per visible row: the cursor's mark, the indent, the name and
    /// what it is doing on the left, how long it has been so on the right.
    fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let rows = self.visible_rows();
        let lines = rows
            .iter()
            .enumerate()
            .map(|(index, row)| self.row_line(index, row, width));
        lines.collect()
    }

    fn row_line(&self, index: usize, row: &TaskRow, width: usize) -> Line<'static> {
        let muted = Style::new().fg(MUTED_FG).bg(BG);
        let mark_style = if self.focused {
            Style::new().fg(RIDE_ORANGE).bg(BG)
        } else {
            muted
        };
        let mark = if index == self.selected {
            Span::styled("▸ ", mark_style)
        } else {
            Span::styled("  ", muted)
        };
        let mut spans = vec![
            Span::styled(
                " ".repeat(CONTENT_PAD + row.depth() * INDENT),
                Style::new().bg(BG),
            ),
            mark,
        ];
        let right = match row {
            TaskRow::Agent { agent, .. } => {
                spans.extend(agent_spans(agent));
                duration_label(&agent.seen_at)
            }
            TaskRow::Idle { count, .. } => {
                spans.push(Span::styled(format!("{count} idle agents"), muted));
                String::new()
            }
            TaskRow::More { count } => {
                spans.push(Span::styled(format!("↓ {count} more"), muted));
                String::new()
            }
        };
        let used: usize = spans.iter().map(Span::width).sum();
        let gap = width.saturating_sub(used + right.width()).max(1);
        spans.push(Span::styled(" ".repeat(gap), muted));
        spans.push(Span::styled(right, muted));
        pad_to_width(&mut spans, width, muted);
        Line::from(spans)
    }
}

/// The icon and the name a sub-agent's row carries: a spinner while it runs,
/// a mark for how it ended, then the name and a word on what it is doing.
fn agent_spans(agent: &AgentView) -> Vec<Span<'static>> {
    let text = Style::new().fg(TEXT_FG).bg(BG);
    let (icon, style) = match &agent.state {
        AgentState::Answering | AgentState::Compacting => {
            (loader::frame_now(), Style::new().fg(RIDE_ORANGE).bg(BG))
        }
        AgentState::Failed(_) => ("✗", Style::new().fg(ERROR_FG).bg(BG)),
        AgentState::Interrupted => ("⏸", Style::new().fg(MUTED_FG).bg(BG)),
        AgentState::Idle => ("·", Style::new().fg(THINKING_FG).bg(BG)),
    };
    let activity = agent
        .description
        .as_deref()
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(|| agent.state_label());
    vec![
        Span::styled(format!("{icon} "), style),
        Span::styled(agent.name.clone(), text),
        Span::styled(format!(" · {activity}"), muted_span()),
    ]
}

fn muted_span() -> Style {
    Style::new().fg(MUTED_FG).bg(BG)
}

/// How long a sub-agent has been at this: seconds under a minute, then
/// minutes, then hours — a coarse clock that only moves when the run's own
/// beat redraws the screen anyway.
pub fn duration_label(seen_at: &str) -> String {
    let Ok(at) = chrono::DateTime::parse_from_rfc3339(seen_at) else {
        return String::new();
    };
    let secs = (chrono::Utc::now() - at.with_timezone(&chrono::Utc))
        .num_seconds()
        .max(0);
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m", secs / 60),
        _ => format!("{}h", secs / 3600),
    }
}

/// Whether `agent`'s parent chain reaches `root`, so it belongs to the open
/// conversation's tree however many levels down it was spawned.
fn descends_from(root: &str, agents: &[AgentView], agent: &AgentView) -> bool {
    let mut at = agent;
    while let Some(parent) = at.parent_id.as_deref() {
        if parent == root {
            return true;
        }
        match agents.iter().find(|candidate| candidate.id == parent) {
            Some(next) => at = next,
            None => return false,
        }
    }
    false
}

impl App {
    /// Hands the panel the listing for the conversation that is open: the
    /// sub-agents of its own tree, at every depth.
    pub fn sync_sub_agents(&mut self, agents: &[AgentView]) {
        let root = self
            .session
            .as_ref()
            .map(|session| session.id().to_string());
        match root {
            Some(root) => self.panel.sync(&root, agents),
            None => self.panel.clear(),
        }
    }

    /// Runs what the panel asked for: the arrow crossing into it, a row's
    /// conversation entered, or a running row stopped.
    pub fn panel_act(&mut self, action: PanelAction, bus: &BusHandle) {
        match action {
            PanelAction::Focus => self.panel.focus(),
            PanelAction::Open(agent_id) => {
                let agent = self.panel.agent(&agent_id).cloned();
                if let Some(agent) = agent {
                    self.panel.blur();
                    switch_to_session(self, SessionInfo(agent));
                }
            }
            PanelAction::Interrupt(agent_id) => interrupt_agent(self.client.clone(), agent_id, bus),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_picker::agent_row::fixtures::agent;

    fn child(id: &str, parent: &str, state: &str) -> AgentView {
        let mut agent = agent(id, state);
        agent.parent_id = Some(parent.into());
        agent.description = Some(format!("works on {id}"));
        agent
    }

    fn ids(rows: &[TaskRow]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                TaskRow::Agent { agent, depth } => format!("{}@{}", agent.id, depth),
                TaskRow::Idle { count, depth } => format!("idle{count}@{depth}"),
                TaskRow::More { count } => format!("more{count}"),
            })
            .collect()
    }

    fn line_text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn rows_run_depth_first_with_a_grandchild_indented_under_its_parent() {
        let agents = vec![
            child("w1", "root", "answering"),
            child("w2", "root", "answering"),
            child("g1", "w1", "answering"),
            child("g2", "g1", "answering"),
        ];
        let rows = rows_of("root", &agents, false);
        assert_eq!(ids(&rows), ["w1@1", "g1@2", "g2@3", "w2@1"]);
    }

    #[test]
    fn four_idle_children_fold_into_one_row_until_it_is_opened() {
        let agents: Vec<AgentView> = (0..4)
            .map(|i| child(&format!("s{i}"), "root", "idle"))
            .collect();
        assert_eq!(ids(&rows_of("root", &agents, false)), ["idle4@1"]);
        assert_eq!(
            ids(&rows_of("root", &agents, true)),
            ["s0@1", "s1@1", "s2@1", "s3@1"]
        );
    }

    #[test]
    fn a_running_child_is_never_folded_away() {
        let mut agents: Vec<AgentView> = (0..4)
            .map(|i| child(&format!("s{i}"), "root", "idle"))
            .collect();
        agents.push(child("runner", "root", "answering"));
        let rows = rows_of("root", &agents, false);
        assert_eq!(ids(&rows), ["runner@1", "idle4@1"]);
    }

    /// A tree whose rows are more than the panel may take ends on a count of
    /// what did not fit, and its height stops at `MAX_ROWS`.
    #[test]
    fn more_rows_than_the_height_shows_end_on_a_count() {
        let mut panel = SubAgentPanel::default();
        let agents: Vec<AgentView> = (0..7)
            .map(|i| child(&format!("s{i}"), "root", "answering"))
            .collect();
        panel.sync("root", &agents);
        assert_eq!(panel.height(), MAX_ROWS as u16);
        assert_eq!(
            ids(&panel.visible_rows()),
            ["s0@1", "s1@1", "s2@1", "s3@1", "more3"]
        );
    }

    /// A conversation with no sub-agent of its own takes no room, and another
    /// tree's sub-agents are not this one's.
    #[test]
    fn an_empty_panel_takes_no_rows_and_drops_focus() {
        let mut panel = SubAgentPanel::default();
        panel.sync("root", &[child("other", "elsewhere", "answering")]);
        assert_eq!(panel.height(), 0);
        assert!(panel.visible_rows().is_empty());
        assert!(!panel.is_busy());

        panel.focus();
        assert!(!panel.is_focused(), "an empty panel cannot hold the arrows");
    }

    #[test]
    fn the_count_is_the_running_rows_alone() {
        let mut panel = SubAgentPanel::default();
        panel.sync(
            "root",
            &[
                child("a", "root", "answering"),
                child("b", "root", "idle"),
                child("c", "root", "failed"),
            ],
        );
        assert_eq!(panel.busy_count(), 1);
        assert!(panel.is_busy());
    }

    #[test]
    fn a_row_draws_its_indent_and_what_it_is_doing() {
        let mut panel = SubAgentPanel::default();
        panel.sync(
            "root",
            &[child("w1", "root", "answering"), child("g1", "w1", "idle")],
        );
        let lines = panel.lines(60);
        let first = line_text(&lines[0]);
        assert!(first.starts_with("   "), "one level in: {first:?}");
        assert!(first.contains("w1"), "{first:?}");
        assert!(first.contains("works on w1"), "{first:?}");
        let second = line_text(&lines[1]);
        assert!(second.starts_with("     "), "two levels in: {second:?}");
        assert!(second.contains("g1"), "{second:?}");
        assert_eq!(line_text(&lines[0]).width(), 60);
    }

    /// As drawn: every level of nesting moves the row two columns right, so a
    /// grandchild stands four columns in from the conversation's own edge.
    #[test]
    fn a_grandchild_is_drawn_two_columns_deeper_than_its_parent() {
        let mut panel = SubAgentPanel::default();
        panel.sync(
            "root",
            &[
                child("w1", "root", "answering"),
                child("g1", "w1", "answering"),
                child("gg1", "g1", "answering"),
            ],
        );
        // Where each name starts, in columns — the indent, then the cursor's
        // mark and the state's icon, which are as wide on every row.
        let columns: Vec<usize> = ["w1", "g1", "gg1"]
            .iter()
            .zip(panel.lines(60))
            .map(|(name, line)| {
                let chars: Vec<char> = line_text(&line).chars().collect();
                chars
                    .windows(name.len())
                    .position(|window| window.iter().collect::<String>() == *name)
                    .unwrap()
            })
            .collect();
        let first = CONTENT_PAD + INDENT;
        assert_eq!(
            columns[0] - first,
            columns[1] - first - INDENT,
            "two, then one"
        );
        assert_eq!(columns[1] - columns[0], INDENT, "{columns:?}");
        assert_eq!(columns[2] - columns[1], INDENT, "{columns:?}");
    }

    #[test]
    fn a_duration_reads_in_the_unit_that_fits() {
        let now = chrono::Utc::now();
        let at = |secs: i64| (now - chrono::Duration::seconds(secs)).to_rfc3339();
        assert_eq!(duration_label(&at(3)), "3s");
        assert_eq!(duration_label(&at(61)), "1m");
        assert_eq!(duration_label(&at(3 * 3600 + 5)), "3h");
        assert_eq!(duration_label("not a time"), "");
    }
}
