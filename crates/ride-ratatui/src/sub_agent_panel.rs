//! The agents of the open conversation's tree, at the very foot of the screen:
//! one row each — the top agent first, then what it spawned, indented under
//! it, however deep the chain runs.
//!
//! The rows come from the same listing the picker reads: a sub-agent whose
//! runtime stands open is in it, and this panel keeps the part of that
//! listing whose parent chain reaches the tree's top agent. Which idle rows
//! are merged, and whether that merge is open, is a `bool` here — the panel's
//! own, not a field in the conversation's document.
//!
//! It is the last band of the layout, under the status bar, and it is there
//! only while a row is at work: [`SubAgentPanel::height`] is what the layout
//! asks for, and the composer is told the same number through `extra_chrome`
//! so the editor never draws over it.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ride_std_types::view::{AgentState, AgentView};
use std::collections::HashMap;
use unicode_width::UnicodeWidthStr;

use crate::app::{App, interrupt_agent, switch_to_session};
use crate::bus::BusHandle;
use crate::composer::Composer;
use crate::focus::{Outcome, PanelAction};
use crate::loader;
use crate::session::SessionInfo;
use crate::text::{self, CONTENT_PAD, lead_span, pad_to_width};
use crate::theme::{BG, ERROR_FG, MUTED_FG, RIDE_ORANGE, TEXT_FG, THINKING_FG};

/// The rows the panel may take. Past this, the list scrolls under the cursor.
pub const MAX_ROWS: usize = 5;

/// Rows the panel keeps between the cursor and its edge while more lie beyond.
const MARGIN: usize = 1;

/// One line of the panel: one agent of the tree.
///
/// A row says nothing about how deep its agent sits. The listing is flat — the
/// tree is walked in parent-before-child order, and that order is the whole of
/// what a reader needs; an indent would spend columns on a hierarchy the panel
/// is too short to draw.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskRow {
    /// One agent of the tree: its top agent, or a sub-agent with something to
    /// say. Boxed: the row is a line of text, and the view it names is far
    /// larger than the other two shapes.
    Agent { agent: Box<AgentView> },
}

/// One listing's shape, built once per pass: every agent by its id, and every
/// agent's children under it. The tree walk reads lookups from here instead
/// of scanning the whole listing at every step.
struct Tree<'a> {
    by_id: HashMap<&'a str, &'a AgentView>,
    children: HashMap<&'a str, Vec<&'a AgentView>>,
}

impl<'a> Tree<'a> {
    fn of(agents: &'a [AgentView]) -> Self {
        let mut tree = Self {
            by_id: HashMap::with_capacity(agents.len()),
            children: HashMap::new(),
        };
        for agent in agents {
            tree.by_id.insert(agent.id.as_str(), agent);
            if let Some(parent) = agent.parent_id.as_deref() {
                tree.children.entry(parent).or_default().push(agent);
            }
        }
        // The listing arrives in the server's order, and that order moves:
        // `seen_at` jumps whenever an agent reports, so siblings interleave
        // turns and the rows would reshuffle under a reader. Sorting every
        // level by (name, id) pins the siblings in place — the tree's own
        // walk order is then stable whatever order the slice came in.
        for children in tree.children.values_mut() {
            children.sort_by(|left, right| {
                left.name
                    .cmp(&right.name)
                    .then_with(|| left.id.cmp(&right.id))
            });
        }
        tree
    }
}

/// The rows the tree under `root` draws: the tree's top agent first, then its
/// children below it — parents before their own children, and every level's
/// siblings in (name, id) ascending order. The live work comes first and the
/// idle rows of a parent fold after it. Every row stands in the same column;
/// the order is what says who spawned whom, and pinning the siblings to (name,
/// id) keeps that order steady while the agents report at their own pace.
///
/// `open` is the conversation on screen. Its row and the root's are navigation
/// anchors — the way in and the way back out — so they are kept even while
/// idle. The whole parent chain from `open` up to `root` is kept with it: a row
/// that is filtered out is not recursed into, so dropping an idle ancestor
/// would strand the anchor beneath it.
pub fn rows_of(root: &str, open: &str, agents: &[AgentView]) -> Vec<TaskRow> {
    let tree = Tree::of(agents);
    let anchor = anchor_chain(open, &tree);
    let mut rows = Vec::new();
    // The top agent is a row of its own: the whole tree hangs under it, so it
    // is where a reader who climbed down into a sub-agent climbs back out.
    if let Some(top) = tree.by_id.get(root) {
        rows.push(TaskRow::Agent {
            agent: Box::new((*top).clone()),
        });
    }
    push_children(root, &anchor, &tree, &mut rows);
    rows
}

/// The open conversation and its ancestors, up to the root. A row on this
/// chain is the way in and back out, so it keeps its place even while idle;
/// keeping every ancestor matters because a row that is filtered out is not
/// recursed into, which would strand the open row off the list.
fn anchor_chain(open: &str, tree: &Tree<'_>) -> Vec<String> {
    let mut chain = Vec::new();
    let mut at = open;
    for _ in 0..=tree.by_id.len() {
        let Some(found) = tree.by_id.get(at) else {
            break;
        };
        chain.push(found.id.clone());
        match found.parent_id.as_deref() {
            Some(parent) if !parent.is_empty() => at = parent,
            _ => break,
        }
    }
    chain
}

fn push_children(parent: &str, anchor: &[String], tree: &Tree<'_>, rows: &mut Vec<TaskRow>) {
    let Some(children) = tree.children.get(parent) else {
        return;
    };
    for agent in children {
        // A row stands only while it is worth a look: its own run, its own
        // failure, or something under it that is. The anchor chain to the open
        // conversation is the exception — an idle row there is the way in and
        // out, not work that earned a look, and it earns its place anyway.
        if !shows(agent, tree) && !anchor.iter().any(|id| id == &agent.id) {
            continue;
        }
        rows.push(TaskRow::Agent {
            agent: Box::new((*agent).clone()),
        });
        push_children(&agent.id, anchor, tree, rows);
    }
}

/// Whether `agent` earns a row: it is at work, or something below it is. This
/// is the one place that answers "does this show at all" — the rows are built
/// from it and the panel's height is decided by it, so the two cannot disagree
/// about what an agent that stopped is worth.
fn shows(agent: &AgentView, tree: &Tree<'_>) -> bool {
    is_at_work(agent)
        || tree
            .children
            .get(agent.id.as_str())
            .is_some_and(|children| children.iter().any(|child| shows(child, tree)))
}

/// Whether an agent is at work: it runs, or it ended failed and is worth a
/// look. Idle and interrupted are both "stopped" — neither is a run in flight
/// and neither is a failure left behind — so neither earns a row. That is the
/// same reading the screen gives the listing, so both clients agree on what is
/// worth showing.
fn is_at_work(agent: &AgentView) -> bool {
    agent.is_busy() || agent.failed().is_some()
}

/// The panel as it stands: one conversation's sub-agents, the row the cursor
/// is on, and whether the idle fold is open.
#[derive(Debug, Default)]
pub struct SubAgentPanel {
    /// Every depth, in listing order: what the rows are built from.
    agents: Vec<AgentView>,
    /// The agent at the top of the tree the rows describe. Its own row is the
    /// way back up, not work the conversation handed off — so it is named
    /// here rather than counted among the rows that hold the panel open.
    root: String,
    /// The conversation this screen has open: whose row opens on a filled
    /// circle. The cursor is a different thing — it moves without switching
    /// the conversation — so it is marked behind the text, not on the circle.
    open: String,
    /// The whole model; [`SubAgentPanel::visible_rows`] is the part the
    /// height shows.
    rows: Vec<TaskRow>,
    selected: usize,
    /// The first row the band shows. Carried between frames the way the slash
    /// menu carries its own, so the list moves only as far as the selection
    /// needs and never jumps back to the start between two keystrokes.
    top: usize,
    focused: bool,
}

impl SubAgentPanel {
    /// Takes the listing as it now is, for the tree rooted at `root`: the tree's
    /// top agent — whose own row is the first one — and everything under it.
    /// A listing that leaves the tree exactly as it was leaves the panel
    /// alone: no rebuild, no window moved, no rows made again.
    pub fn sync(&mut self, root: &str, open: &str, agents: &[AgentView]) {
        let tree = Tree::of(agents);
        let next_agents: Vec<AgentView> = agents
            .iter()
            .filter(|agent| agent.id == root || descends_from(root, &tree.by_id, agent))
            .cloned()
            .collect();
        if self.root == root && self.open == open && self.agents == next_agents {
            return;
        }
        self.agents = next_agents;
        self.root = root.to_string();
        self.open = open.to_string();
        self.rebuild();
    }

    fn rebuild(&mut self) {
        self.rows = rows_of(&self.root, &self.open, &self.agents);
        // The cursor is a place in the rows, not a place on the screen — the
        // same bound `handle_key` walks to, so the two cannot disagree. Holding
        // it to the height instead would drag the cursor back every time the
        // listing moved, and with it the window: a streamed update lands far
        // more often than a keystroke, so the list would jump rather than
        // scroll.
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        self.top = text::scroll_top(
            self.top,
            self.selected,
            self.rows.len(),
            self.height() as usize,
            MARGIN,
        );
        if self.height() == 0 {
            self.focused = false;
        }
    }

    /// Forgets the conversation's rows: another conversation's sub-agents are
    /// not this one's, and the cursor has nothing left to stand on.
    pub fn clear(&mut self) {
        self.agents.clear();
        self.rows.clear();
        self.root.clear();
        self.open.clear();
        self.selected = 0;
        self.top = 0;
        self.focused = false;
    }

    /// The rows the band shows: `height` of them from where the window
    /// stands. The list scrolls under the cursor rather than counting what did
    /// not fit — the same way the slash menu moves.
    pub fn visible_rows(&self) -> Vec<TaskRow> {
        let height = self.height() as usize;
        if height == 0 {
            return Vec::new();
        }
        let end = (self.top + height).min(self.rows.len());
        self.rows[self.top.min(end)..end].to_vec()
    }

    /// Moves the window the least it can to keep the cursor inside it, with
    /// [`MARGIN`] rows of warning before either edge.
    fn follow_cursor(&mut self) {
        self.top = text::scroll_top(
            self.top,
            self.selected,
            self.rows.len(),
            self.height() as usize,
            MARGIN,
        );
    }

    /// The band the layout must leave it: nothing only while the conversation
    /// on screen is the tree's top and nothing under it is at work. Off the
    /// top — inside a sub-agent — the panel stays up even with no work running:
    /// its rows are the way back out, so the reader can keep moving between
    /// agents. Never more than [`MAX_ROWS`].
    pub fn height(&self) -> u16 {
        if self.open == self.root && !self.has_work() {
            return 0;
        }
        self.rows.len().min(MAX_ROWS) as u16
    }

    /// The rows the tree put under its top agent — what is at work for this
    /// conversation. The top agent's own row is how a reader climbs out, not
    /// work it handed off, so it is not one of these.
    fn below_top(&self) -> impl Iterator<Item = &AgentView> {
        self.rows.iter().filter_map(|row| match row {
            TaskRow::Agent { agent } if agent.id != self.root => Some(agent.as_ref()),
            _ => None,
        })
    }

    /// Whether any row below the top is at work: running, or failed and worth
    /// a look.
    fn has_work(&self) -> bool {
        self.below_top().any(is_at_work)
    }

    /// Whether a row below the top is work in flight — what the spinner's beat
    /// follows.
    pub fn is_busy(&self) -> bool {
        self.below_top().any(AgentView::is_busy)
    }

    /// How many are running, for the status bar's count.
    pub fn busy_count(&self) -> usize {
        self.below_top().filter(|agent| agent.is_busy()).count()
    }

    pub fn is_focused(&self) -> bool {
        self.focused
    }

    pub fn focus(&mut self) {
        self.focused = self.height() > 0;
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
    /// the panel has rows, no menu of its own wants the key, and the composer
    /// holds no draft. A draft is the composer's — the arrow walks its rows, or
    /// steps its history — so only there is the key free to hand over.
    pub fn takes_down(&self, composer: &Composer) -> bool {
        self.height() > 0 && !composer.slash_menu_open() && composer.core.input.is_empty()
    }

    pub fn handle_key(&mut self, key: crossterm::event::KeyEvent) -> Outcome {
        // The cursor walks the whole list, not just the rows on screen: its
        // index is a place in the rows, and the window follows it.
        let last = self.rows.len().saturating_sub(1);
        match key.code {
            crossterm::event::KeyCode::Esc => {
                self.focused = false;
                Outcome::Continue
            }
            crossterm::event::KeyCode::Up => {
                // The panel's top row is the way back out, the mirror of the
                // edge that let Down hand the arrows over: Up crosses back to
                // the composer instead of standing still on the first row.
                if self.selected == 0 {
                    self.focused = false;
                    return Outcome::Continue;
                }
                self.selected -= 1;
                self.follow_cursor();
                Outcome::Continue
            }
            crossterm::event::KeyCode::Down => {
                self.selected = (self.selected + 1).min(last);
                self.follow_cursor();
                Outcome::Continue
            }
            crossterm::event::KeyCode::PageUp => Outcome::ScrollUp,
            crossterm::event::KeyCode::PageDown => Outcome::ScrollDown,
            crossterm::event::KeyCode::Enter => self.open_selected(),
            crossterm::event::KeyCode::Char('x') if key.modifiers.is_empty() => {
                self.interrupt_selected()
            }
            _ => Outcome::Continue,
        }
    }

    /// Enter: the row's own conversation is entered.
    fn open_selected(&mut self) -> Outcome {
        match self.visible_rows().get(self.selected) {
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

    /// One line per visible row: the reply's circle, the name and what it is
    /// doing on the left, how long it has been so on the right.
    fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let rows = self.visible_rows();
        let lines = rows
            .iter()
            .enumerate()
            // The row's place in the whole list, not its place on the screen:
            // the cursor's index is a place in the rows, and once the window
            // has moved the two stop agreeing. Handing the row its own place
            // is what keeps the mark on the row the arrows are actually on.
            .map(|(offset, row)| self.row_line(self.top + offset, row, width));
        lines.collect()
    }

    /// One row, drawn. `at` is the row's place in the whole list — not its
    /// offset within the window — because that is what the cursor's index is.
    fn row_line(&self, at: usize, row: &TaskRow, width: usize) -> Line<'static> {
        // Two marks, two meanings, and neither one moves a column.
        //
        // The circle says which conversation is open — filled and in the
        // accent, on every frame, whether or not the arrows are in the panel.
        // Which conversation is open is not a fact about the focus; it does
        // not dim when the arrows leave.
        //
        // The name says where the arrows are: the row under the cursor carries
        // it in the same accent the slash menu gives the command it stands on.
        // The circle keeps that accent too, so the open row still reads as the
        // open one — the cursor never overrules what the circle says.
        let muted = Style::new().fg(MUTED_FG).bg(BG);
        let open = matches!(row, TaskRow::Agent { agent } if agent.id == self.open);
        let under_cursor = at == self.selected && self.focused;
        let accent = Style::new().fg(RIDE_ORANGE).bg(BG);
        let mark_style = if open { accent } else { muted };
        // The circle stands where a reply's does — the same three columns of
        // lead, from the same function — and every row of the panel opens on
        // it: the listing is flat, so how deep an agent sits in the tree is
        // not something a column says.
        let mut spans = vec![lead_span(
            Some((if open { "●" } else { "○" }, mark_style)),
            BG,
        )];
        let right = match row {
            TaskRow::Agent { agent } => {
                spans.extend(agent_spans(agent, under_cursor));
                duration_label(&agent.seen_at)
            }
        };
        let used: usize = spans.iter().map(Span::width).sum();
        // One column of air after the timer — the same pad the status bar's
        // right text holds — so the panel's edge and the bar's edge read as
        // one line instead of timer and bar touching the same wall.
        let gap = width
            .saturating_sub(used + right.width() + CONTENT_PAD)
            .max(1);
        spans.push(Span::styled(" ".repeat(gap), muted));
        spans.push(Span::styled(right, muted));
        spans.push(Span::styled(" ".repeat(CONTENT_PAD), muted));
        pad_to_width(&mut spans, width, muted);
        Line::from(spans)
    }
}

/// The icon and the name a sub-agent's row carries: a spinner while it runs,
/// a mark for how it ended, then the name and — when it has one — the word on
/// what it is doing.
///
/// The icon slot is one column on every row, filled or not, so the names line
/// up. What the icon already says is not said again: a row at rest opens on a
/// blank rather than a dot, because the circle in the lead is the mark every
/// row carries and a second one only repeats it. And no state word follows the
/// name when there is no description — the spinner says a run is in flight,
/// and the circle says the rest.
fn agent_spans(agent: &AgentView, under_cursor: bool) -> Vec<Span<'static>> {
    // The row the arrows stand on says so in the accent, the way the slash
    // menu paints the command it stands on: the colour of the name is the
    // mark, so no character is spent saying it and no column moves.
    let text = match under_cursor {
        true => Style::new().fg(RIDE_ORANGE).bg(BG),
        false => Style::new().fg(TEXT_FG).bg(BG),
    };
    let (icon, style) = match &agent.state {
        AgentState::Answering | AgentState::Compacting => {
            (loader::frame_now(), Style::new().fg(RIDE_ORANGE).bg(BG))
        }
        AgentState::Failed(_) => ("✗", Style::new().fg(ERROR_FG).bg(BG)),
        AgentState::Interrupted => ("⏸", Style::new().fg(MUTED_FG).bg(BG)),
        AgentState::Idle => (" ", Style::new().fg(THINKING_FG).bg(BG)),
    };
    let mut spans = vec![
        Span::styled(format!("{icon} "), style),
        Span::styled(agent.name.clone(), text),
    ];
    if let Some(activity) = agent
        .description
        .as_deref()
        .filter(|description| !description.trim().is_empty())
    {
        spans.push(Span::styled(format!(" — {activity}"), muted_span()));
    }
    spans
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

/// Whether `agent`'s parent chain reaches `root`, so it belongs to the tree
/// `root` stands on top of, however many levels down it was spawned. `root`
/// itself is not one of them: a row's own agent is named, and its ancestry is
/// what this asks about.
fn descends_from(root: &str, by_id: &HashMap<&str, &AgentView>, agent: &AgentView) -> bool {
    let mut at = agent;
    while let Some(parent) = at.parent_id.as_deref() {
        if parent == root {
            return true;
        }
        match by_id.get(parent) {
            Some(next) => at = next,
            None => return false,
        }
    }
    false
}

/// The agent at the top of `start`'s tree: the one whose `parent_id` is none.
///
/// The panel is the whole tree, not the branch the open conversation stands
/// on — so the conversation may be a sub-agent and the tree still starts at
/// the agent that spawned it, which is what makes its row there to go back to.
/// A listing that does not reach the top — the parents it names are not in it —
/// falls back to `start`: the branch is all that is known, and it is still
/// this conversation's.
pub fn tree_top<'a>(start: &'a str, agents: &'a [AgentView]) -> &'a str {
    // One lookup table for the whole climb: a parent is read by id, not
    // found by a scan of the listing at every step.
    let tree = Tree::of(agents);
    let mut at = start;
    // A parent loop is not a tree this walk should follow forever; the
    // listing bounds it.
    for _ in 0..agents.len() + 1 {
        let Some(found) = tree.by_id.get(at) else {
            return start;
        };
        match found.parent_id.as_deref() {
            Some(parent) if !parent.is_empty() => at = parent,
            _ => return found.id.as_str(),
        }
    }
    start
}

impl App {
    /// Hands the panel the listing for the conversation that is open: its whole
    /// tree — the agent at the top of it first, then what that agent spawned,
    /// at every depth. Being a sub-agent narrows the conversation, not the
    /// tree: the top agent stays the first row, so Enter on it is the way back.
    pub fn sync_sub_agents(&mut self, agents: &[AgentView]) {
        let session = self.session.as_ref();
        match session {
            Some(session) => {
                let root = tree_top(session.id(), agents).to_string();
                self.panel.sync(&root, session.id(), agents);
            }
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
                    // A switch rebuilds the panel for the conversation it opens
                    // — the same tree, one level down it — so the top agent is
                    // still there to climb out again from, without the panel
                    // having to hand its own listing back in. Focus is left on
                    // the panel: moving between agents is the point, so the
                    // arrows stay here to pick the next one.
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
                TaskRow::Agent { agent } => agent.id.clone(),
            })
            .collect()
    }

    fn line_text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    /// A tree's top agent: the one with no parent above it.
    fn top(id: &str, state: &str) -> AgentView {
        agent(id, state)
    }

    /// The whole tree a listing holds, top agent first.
    fn tree() -> Vec<AgentView> {
        vec![
            top("main", "answering"),
            child("w1", "main", "answering"),
            child("g1", "w1", "answering"),
        ]
    }

    /// The tree's own top agent is a row of its own, first, above all of its
    /// descendants — the row a reader who climbed down climbs back out on.
    #[test]
    fn the_top_agent_is_the_first_row() {
        let rows = rows_of("main", "main", &tree());
        assert_eq!(ids(&rows), ["main", "w1", "g1"]);
    }

    /// It is selectable like any other row, and Enter on it asks for its own
    /// conversation: `Open` is the same request every row makes.
    #[test]
    fn enter_on_the_top_row_asks_for_the_conversations_own_agent() {
        let mut panel = SubAgentPanel::default();
        panel.sync("main", "main", &tree());
        panel.focus();
        assert_eq!(
            panel.handle_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Enter,
                crossterm::event::KeyModifiers::NONE,
            )),
            Outcome::EnterSubAgents(PanelAction::Open("main".into()))
        );
    }

    /// The listing's own reach is what the panel keeps: the top agent and
    /// everything under it, and nothing of another tree.
    #[test]
    fn sync_keeps_the_top_agent_and_its_descendants_alone() {
        let mut agents = tree();
        agents.push(top("other", "answering"));
        agents.push(child("x1", "other", "answering"));
        let mut panel = SubAgentPanel::default();
        panel.sync("main", "main", &agents);
        assert_eq!(
            ids(&panel.rows),
            ["main", "w1", "g1"],
            "the other tree stays out of it"
        );
    }

    /// Walking up the parents reaches the agent the whole tree hangs under,
    /// whatever level it starts from.
    #[test]
    fn the_tree_top_is_the_agent_with_no_parent_above_it() {
        let agents = tree();
        assert_eq!(tree_top("main", &agents), "main");
        assert_eq!(tree_top("w1", &agents), "main", "from a sub-agent");
        assert_eq!(tree_top("g1", &agents), "main", "from a grandchild");
        assert_eq!(
            tree_top("gone", &agents),
            "gone",
            "a listing that does not reach the top falls back to where it began"
        );

        // A parent chain that names an agent the listing does not carry is
        // still bounded: it falls back rather than looping.
        let cut = vec![
            child("w1", "main", "answering"),
            child("g1", "w1", "answering"),
        ];
        assert_eq!(tree_top("g1", &cut), "g1");
    }

    /// The path that matters: a conversation that moved down into a sub-agent
    /// still shows the whole tree, its top agent on the first row, so Enter on
    /// that row is the way back up — the reason the panel reads the top of the
    /// tree and not the open conversation.
    #[tokio::test]
    async fn entering_a_sub_agent_keeps_the_top_of_the_tree_on_the_first_row() {
        let mut app = crate::app::test_app();
        assert_eq!(app.session.as_ref().unwrap().id(), "a1");
        let listing = vec![top("a1", "answering"), child("s1", "a1", "answering")];
        app.sync_sub_agents(&listing);
        assert_eq!(ids(&app.panel.rows), ["a1", "s1"]);

        // Enter on the sub-agent's row: the conversation moves down a level.
        let bus = crate::bus::BusHandle::for_test();
        app.panel_act(PanelAction::Open("s1".into()), &bus);
        assert_eq!(app.session.as_ref().unwrap().id(), "s1");
        app.sync_sub_agents(&listing);

        assert_eq!(
            ids(&app.panel.rows),
            ["a1", "s1"],
            "the tree stands as it was: the top agent is still the first row"
        );
        assert!(
            app.panel.agent("a1").is_some(),
            "Enter on it can open the conversation above"
        );
    }

    /// Browsing is the point: enter an idle sub-agent with no live work below
    /// it and the panel must stay up with the arrows still in it — showing the
    /// open agent and the way back to main as navigation anchors, and counting
    /// neither as work.
    #[tokio::test]
    async fn entering_an_idle_sub_agent_keeps_the_panel_shown_and_focused() {
        let mut app = crate::app::test_app();
        let busy = vec![top("a1", "idle"), child("s1", "a1", "answering")];
        let idle = vec![top("a1", "idle"), child("s1", "a1", "idle")];
        let bus = crate::bus::BusHandle::for_test();

        // On main with no active sub-agent the panel folds away (rule ②).
        app.sync_sub_agents(&idle);
        assert_eq!(app.panel.height(), 0, "main with no work hides the panel");

        // With s1 at work the panel shows, and the arrows can enter it.
        app.sync_sub_agents(&busy);
        app.panel_act(PanelAction::Focus, &bus);
        assert!(app.panel.is_focused());

        // Enter s1; then it goes idle, so the whole tree is idle.
        app.panel_act(PanelAction::Open("s1".into()), &bus);
        assert_eq!(app.session.as_ref().unwrap().id(), "s1");

        // `switch_to_session` calls `start_view`, which re-syncs the panel from
        // the client's listing. A test app has no daemon link, so that listing
        // is absent and `start_view` clears the panel; the real client has it.
        // Rebuild for the idle tree first, then re-enter the panel — this is
        // the real client's order: `start_view` syncs from a live listing with
        // rows, so focus can take. Focus survives every rebuild after it.
        app.sync_sub_agents(&idle);
        app.panel_act(PanelAction::Focus, &bus);

        // The stream keeps re-syncing the same idle tree; each rebuild must
        // leave the arrows where they are.
        app.sync_sub_agents(&idle);
        assert!(
            app.panel.is_focused(),
            "an idle tree under a sub-agent keeps the arrows in the panel"
        );
        assert_eq!(
            ids(&app.panel.rows),
            ["a1", "s1"],
            "the open agent and main are navigation anchors (rule ①)"
        );
        assert!(
            app.panel.height() > 0,
            "off main the panel stays up (rule ②)"
        );
        assert!(!app.panel.is_busy(), "anchors are not counted as work");
        assert_eq!(app.panel.busy_count(), 0);
    }

    /// The order is a parent's before its children's, all the way down — a
    /// grandchild standing right under its own parent, not after the next
    /// branch.
    #[test]
    fn rows_run_parent_before_child_all_the_way_down() {
        let agents = vec![
            child("w1", "root", "answering"),
            child("w2", "root", "answering"),
            child("g1", "w1", "answering"),
            child("g2", "g1", "answering"),
        ];
        let rows = rows_of("root", "root", &agents);
        assert_eq!(ids(&rows), ["w1", "g1", "g2", "w2"]);
    }

    /// The server pushes the listing in its own order — `seen_at` jumps
    /// whenever an agent reports, so siblings interleave turns and the slice
    /// arrives shuffled between passes. The rows must not follow it: every
    /// level's siblings hold a fixed (name, id) order, so the same tree always
    /// draws the same list.
    #[test]
    fn siblings_hold_a_fixed_order_whatever_the_listing_said() {
        // The tree as one pass of the stream names it.
        let agents = vec![
            child("charlie", "root", "answering"),
            child("alpha", "root", "answering"),
            child("bravo", "root", "answering"),
            child("zeta", "bravo", "answering"),
            child("adam", "bravo", "answering"),
        ];
        let rows = rows_of("root", "root", &agents);
        assert_eq!(
            ids(&rows),
            ["alpha", "bravo", "adam", "zeta", "charlie"],
            "siblings by name, a parent before its own children"
        );

        // The same tree after the turns interleaved the other way.
        let mut agents = agents;
        agents.reverse();
        let rows = rows_of("root", "root", &agents);
        assert_eq!(ids(&rows), ["alpha", "bravo", "adam", "zeta", "charlie"]);

        // And the panel is steady too: two syncs fed different orders of the
        // same tree leave it drawing one list.
        let shuffled = vec![
            child("zeta", "bravo", "answering"),
            child("charlie", "root", "answering"),
            child("adam", "bravo", "answering"),
            child("alpha", "root", "answering"),
            child("bravo", "root", "answering"),
        ];
        let mut panel = SubAgentPanel::default();
        panel.sync("root", "root", &agents);
        let steady = ids(&panel.visible_rows());
        panel.sync("root", "root", &shuffled);
        assert_eq!(ids(&panel.visible_rows()), steady, "two passes, one order");
        assert_eq!(steady, ["alpha", "bravo", "adam", "zeta", "charlie"]);
    }

    /// Two siblings carrying the same name are ordered by their ids: the name
    /// alone cannot say who is first, so the id breaks the tie — and it breaks
    /// it the same way whichever order the listing named them in.
    #[test]
    fn same_named_siblings_line_up_by_id() {
        let mut one = child("same", "root", "answering");
        one.id = "aaa".into();
        let mut two = child("same", "root", "answering");
        two.id = "zzz".into();

        let mut agents = vec![two.clone(), one.clone()];
        let rows = rows_of("root", "root", &agents);
        assert_eq!(ids(&rows), ["aaa", "zzz"], "ids ascending");

        agents.reverse();
        let rows = rows_of("root", "root", &agents);
        assert_eq!(
            ids(&rows),
            ["aaa", "zzz"],
            "the reversed listing reads the same"
        );
    }

    /// The anchor is reachable: opening an idle grandchild keeps its idle
    /// parent's row too, because a row that is filtered out is not recursed
    /// into and the grandchild would otherwise be stranded off the list.
    #[test]
    fn an_idle_open_agent_keeps_its_idle_ancestors() {
        let agents = vec![
            top("root", "idle"),
            child("w1", "root", "idle"),
            child("g1", "w1", "idle"),
        ];
        assert_eq!(ids(&rows_of("root", "g1", &agents)), ["root", "w1", "g1"]);
    }

    /// An agent that stopped — done, or interrupted — takes no row, and no
    /// row is left counting it: the panel lists what is worth a look and
    /// nothing else.
    #[test]
    fn a_stopped_child_takes_no_row_at_all() {
        let agents: Vec<AgentView> = (0..4)
            .map(|i| child(&format!("s{i}"), "root", "idle"))
            .collect();
        assert_eq!(ids(&rows_of("root", "root", &agents)), Vec::<String>::new());

        let mut with_stopped = agents.clone();
        with_stopped.push(child("stopped", "root", "interrupted"));
        assert_eq!(
            ids(&rows_of("root", "root", &with_stopped)),
            Vec::<String>::new(),
            "an interrupted row is as quiet as an idle one"
        );
    }

    /// A parent that stopped keeps its row while something under it is at
    /// work: folding it away would fold away the reason to look.
    #[test]
    fn a_stopped_parent_keeps_its_row_while_a_child_runs() {
        let agents = vec![
            child("parent", "root", "idle"),
            child("runner", "parent", "answering"),
        ];
        let rows = rows_of("root", "root", &agents);
        assert_eq!(ids(&rows), ["parent", "runner"]);
    }

    /// The one test the user asked for, at the level the rows are built: of an
    /// idle, an interrupted and a running agent, only the running one earns a
    /// row.
    #[test]
    fn of_an_idle_an_interrupted_and_a_running_agent_only_the_runner_shows() {
        let agents = vec![
            child("sleeper", "root", "idle"),
            child("stopped", "root", "interrupted"),
            child("runner", "root", "answering"),
        ];
        assert_eq!(ids(&rows_of("root", "root", &agents)), ["runner"]);
    }

    /// A panel of eight rows shows them five at a time, and the list scrolls
    /// under the cursor instead of counting what did not fit.
    ///
    /// This is the shape the new content adds, so it is worth saying exactly:
    /// eight rows, a band of five, the cursor walked from the top to the
    /// bottom, and the window following it one row at a time.
    #[test]
    fn a_list_taller_than_the_band_scrolls_under_the_cursor() {
        let mut panel = SubAgentPanel::default();
        let mut agents: Vec<AgentView> = vec![top("root", "answering")];
        agents.extend((0..7).map(|i| child(&format!("s{i}"), "root", "answering")));
        panel.sync("root", "root", &agents);
        panel.focus();
        assert_eq!(panel.height(), MAX_ROWS as u16);
        assert_eq!(panel.rows.len(), 8, "the top agent and seven under it");

        // The cursor starts at the top: the window does too.
        assert_eq!(panel.selected, 0);
        assert_eq!(ids(&panel.visible_rows()), ["root", "s0", "s1", "s2", "s3"]);

        // Down to the last row: the window follows, and the cursor is in it.
        for _ in 0..7 {
            panel.handle_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Down,
                crossterm::event::KeyModifiers::NONE,
            ));
        }
        assert_eq!(panel.selected, 7, "the cursor reached the last row");
        assert_eq!(
            ids(&panel.visible_rows()),
            ["s2", "s3", "s4", "s5", "s6"],
            "the window scrolled to keep it in view"
        );

        // And back up: past the top, Up gives the arrows back rather than
        // scrolling further.
        for _ in 0..7 {
            panel.handle_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Up,
                crossterm::event::KeyModifiers::NONE,
            ));
        }
        assert_eq!(panel.selected, 0);
        assert_eq!(ids(&panel.visible_rows()), ["root", "s0", "s1", "s2", "s3"]);
    }

    /// A cursor that walks to the bottom of the list stays there across a
    /// listing update, and the window stays with it.
    ///
    /// The update is the point: `rebuild` runs on every listing change, and a
    /// streamed run moves the listing far more often than a keystroke does. A
    /// rebuild that held the cursor to the height rather than to the rows would
    /// drop it back to the last row on screen and compute the window from
    /// there — the list would jump back under the reader mid-scroll.
    #[test]
    fn the_window_follows_a_cursor_that_walks_the_whole_list() {
        let mut panel = SubAgentPanel::default();
        let mut agents: Vec<AgentView> = vec![top("root", "answering")];
        agents.extend((0..6).map(|i| child(&format!("s{i}"), "root", "answering")));
        panel.sync("root", "root", &agents);
        panel.focus();
        assert_eq!(panel.rows.len(), 7, "the top agent and six under it");
        assert_eq!(panel.height(), MAX_ROWS as u16, "the band is five rows");

        // Every step is a keystroke followed by a listing update, which is what
        // the stream does: the cursor must survive the update each time.
        let expected = [
            (0usize, ["root", "s0", "s1", "s2", "s3"]),
            (1, ["root", "s0", "s1", "s2", "s3"]),
            (2, ["root", "s0", "s1", "s2", "s3"]),
            (3, ["root", "s0", "s1", "s2", "s3"]),
            (4, ["s0", "s1", "s2", "s3", "s4"]),
            (5, ["s1", "s2", "s3", "s4", "s5"]),
            (6, ["s1", "s2", "s3", "s4", "s5"]),
        ];
        for (step, (selected, window)) in expected.iter().enumerate() {
            if step > 0 {
                panel.handle_key(crossterm::event::KeyEvent::new(
                    crossterm::event::KeyCode::Down,
                    crossterm::event::KeyModifiers::NONE,
                ));
            }
            // The listing moved under the cursor, as it does mid-stream.
            panel.sync("root", "root", &agents);
            assert_eq!(
                panel.selected, *selected,
                "step {step}: the cursor survived the update"
            );
            assert_eq!(
                ids(&panel.visible_rows()),
                *window,
                "step {step}: and the window is the one the cursor needs"
            );
        }
        assert_eq!(
            panel.selected, 6,
            "the cursor is on the last row, not row 4"
        );
    }

    /// A list shorter than the band keeps the same bound: the cursor reaches
    /// its last row, and survives a listing update there.
    #[test]
    fn a_cursor_walks_a_list_shorter_than_the_band_to_its_end() {
        let mut panel = SubAgentPanel::default();
        let agents = vec![
            top("root", "answering"),
            child("s0", "root", "answering"),
            child("s1", "root", "answering"),
        ];
        panel.sync("root", "root", &agents);
        panel.focus();
        assert_eq!(panel.rows.len(), 3);
        assert_eq!(panel.height(), 3, "the band is the whole list");

        for step in 1..=2 {
            panel.handle_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Down,
                crossterm::event::KeyModifiers::NONE,
            ));
            panel.sync("root", "root", &agents);
            assert_eq!(panel.selected, step, "the cursor reached row {step}");
        }
        assert_eq!(panel.selected, 2, "the last row");
        assert_eq!(panel.top, 0, "and the window never had to move");
    }

    /// Which visible rows the cursor's mark is on, by agent id: the rows whose
    /// name carries the accent. A window that has moved draws its rows from a
    /// place in the list, so this is what "the mark is on the right row" means.
    fn lit(panel: &SubAgentPanel) -> Vec<String> {
        let visible = panel.visible_rows();
        panel
            .lines(60)
            .iter()
            .enumerate()
            .filter(|(_, line)| {
                line.spans
                    .iter()
                    .any(|span| span.style.fg == Some(RIDE_ORANGE) && span.content.contains('s'))
            })
            .map(|(offset, _)| ids(&[visible[offset].clone()]).remove(0))
            .collect()
    }

    /// The mark that says what the arrows are on is the row the cursor
    /// actually stands on — its place in the whole list, not its place on the
    /// screen. Once the window has moved those stop agreeing, and a mark drawn
    /// from the screen offset lands on the wrong agent.
    #[test]
    fn the_cursor_lights_the_row_it_stands_on_once_the_window_has_moved() {
        let mut panel = SubAgentPanel::default();
        let mut agents: Vec<AgentView> = vec![top("root", "answering")];
        agents.extend((0..6).map(|i| child(&format!("s{i}"), "root", "answering")));
        panel.sync("root", "root", &agents);
        panel.focus();
        for _ in 0..5 {
            panel.handle_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Down,
                crossterm::event::KeyModifiers::NONE,
            ));
        }
        assert_eq!(panel.selected, 5);
        assert_eq!(panel.top, 2, "the window moved under the cursor");

        let lines = panel.lines(60);
        assert_eq!(lines.len(), MAX_ROWS, "the band is full");
        // The window stands on rows 2..7: s1, s2, s3, s4, s5. The cursor is
        // on row 5, which is s4 — the sixth row of the list.
        assert_eq!(
            lit(&panel),
            vec!["s4".to_string()],
            "the mark is on s4 — row 5 of the list, offset 3 in the window"
        );

        // Two marks, two facts, and with the window here they are not even on
        // the same screen: the open conversation is `root`, which row 2 has
        // scrolled past, so every visible row carries a hollow circle while the
        // cursor's own row is lit by its name. That the two can part company is
        // the whole point — a mark drawn from the screen offset could not.
        assert!(
            lines
                .iter()
                .all(|line| !line_text(line).contains('\u{25cf}')),
            "the open row is above this window, so no visible row is filled: {:?}",
            lines.iter().map(line_text).collect::<Vec<_>>()
        );
        assert!(
            panel.open == "root",
            "the open conversation is still root, whether or not it is on screen"
        );
    }

    /// The last row of a window is still the cursor's when it is the last row
    /// of the list: there is no offset past the end for it to fall off.
    #[test]
    fn the_cursor_lights_the_lists_last_row() {
        let mut panel = SubAgentPanel::default();
        let mut agents: Vec<AgentView> = vec![top("root", "answering")];
        agents.extend((0..6).map(|i| child(&format!("s{i}"), "root", "answering")));
        panel.sync("root", "root", &agents);
        panel.focus();
        for _ in 0..6 {
            panel.handle_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Down,
                crossterm::event::KeyModifiers::NONE,
            ));
        }
        assert_eq!(panel.selected, 6);
        assert_eq!(panel.top, 2);

        assert_eq!(
            lit(&panel),
            vec!["s5".to_string()],
            "the mark is on s5 — the last row of the list, offset 4 in the window"
        );
    }

    /// A list shorter than the band shows all of it, with no window to move:
    /// three rows in a band of five stand still and start at the top.
    #[test]
    fn a_list_shorter_than_the_band_shows_all_of_it() {
        let mut panel = SubAgentPanel::default();
        panel.sync(
            "root",
            "root",
            &[
                top("root", "answering"),
                child("s0", "root", "answering"),
                child("s1", "root", "answering"),
            ],
        );
        panel.focus();
        assert_eq!(panel.rows.len(), 3);
        assert_eq!(panel.top, 0);
        assert_eq!(ids(&panel.visible_rows()), ["root", "s0", "s1"]);
        panel.handle_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Down,
            crossterm::event::KeyModifiers::NONE,
        ));
        panel.handle_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Down,
            crossterm::event::KeyModifiers::NONE,
        ));
        assert_eq!(panel.selected, 2, "the cursor reached the last row");
        assert_eq!(panel.top, 0, "and the window never had to move");
    }

    /// A closed panel scrolls nowhere: with no band to draw, the window is at
    /// the top and shows nothing, whatever the rows say.
    #[test]
    fn a_closed_panel_shows_no_window_at_all() {
        let mut panel = SubAgentPanel::default();
        let mut agents: Vec<AgentView> = vec![top("root", "answering")];
        agents.extend((0..7).map(|i| child(&format!("s{i}"), "root", "idle")));
        panel.sync("root", "root", &agents);
        assert_eq!(panel.height(), 0, "nothing under the top is at work");
        assert!(panel.visible_rows().is_empty());
    }

    /// A conversation with no sub-agent of its own takes no room, and another
    /// tree's sub-agents are not this one's.
    #[test]
    fn an_empty_panel_takes_no_rows_and_drops_focus() {
        let mut panel = SubAgentPanel::default();
        panel.sync("root", "root", &[child("other", "elsewhere", "answering")]);
        assert_eq!(panel.height(), 0);
        assert!(panel.visible_rows().is_empty());
        assert!(!panel.is_busy());

        panel.focus();
        assert!(!panel.is_focused(), "an empty panel cannot hold the arrows");
    }

    /// The mirror of the empty case: syncing to an idle sub-agent keeps the
    /// arrows. `rebuild` drops focus only when `height()` is zero; off the root
    /// the anchor rows keep the band open, so the automatic protection does
    /// not fire — and no empty panel can hog the focus.
    #[test]
    fn syncing_to_an_idle_sub_agent_keeps_focus_on_nonempty_rows() {
        let mut panel = SubAgentPanel::default();
        let idle = [top("root", "idle"), child("s1", "root", "idle")];
        panel.sync("root", "s1", &idle);
        panel.focus();
        assert!(panel.is_focused());

        // A rebuild on the same idle tree — the stream's steady state — does
        // not drop the arrows: the band has rows and is not the empty case.
        panel.sync("root", "s1", &idle);
        assert!(panel.is_focused(), "a non-empty rebuild keeps the arrows");
        assert_eq!(panel.height(), 2);
        assert_eq!(ids(&panel.rows), ["root", "s1"]);
        assert_eq!(panel.busy_count(), 0, "anchors are not work");
    }

    /// The top agent alone is a row, not work: with nothing under it there is
    /// nothing to show, and the band stays closed.
    #[test]
    fn the_top_agent_alone_holds_no_band() {
        let mut panel = SubAgentPanel::default();
        panel.sync("root", "root", &[top("root", "answering")]);
        assert_eq!(ids(&panel.rows), ["root"]);
        assert_eq!(
            panel.height(),
            0,
            "the conversation's own run is not a row of work"
        );
        assert!(!panel.is_busy());
    }

    /// The count is what the conversation handed off: the top agent's own run
    /// is the conversation's, and the status bar names it elsewhere.
    #[test]
    fn the_count_is_the_running_rows_below_the_top_alone() {
        let mut panel = SubAgentPanel::default();
        panel.sync(
            "root",
            "root",
            &[
                top("root", "answering"),
                child("a", "root", "answering"),
                child("b", "root", "idle"),
                child("c", "root", "failed"),
            ],
        );
        assert_eq!(panel.busy_count(), 1);
        assert!(panel.is_busy());
    }

    /// A row opens on the reply's circle, drawn by the same lead a body line
    /// uses, so a depth-0 circle lands in the column a reply's `●` does.
    #[test]
    fn a_row_opens_on_the_lead_a_reply_opens_on() {
        let mut panel = SubAgentPanel::default();
        panel.sync(
            "root",
            "root",
            &[
                child("w1", "root", "answering"),
                child("w2", "root", "answering"),
            ],
        );
        panel.selected = 1;
        let line = &panel.lines(60)[0];
        let reply = lead_span(Some(("●", Style::new())), BG);
        assert_eq!(
            line.spans[0].content.as_ref(),
            " ○ ",
            "the lead of a reply, with a hollow circle"
        );
        assert_eq!(line.spans[0].width(), reply.width());
    }

    /// A row opens on the circle, then the icon's one column, then the name:
    /// and a description, when it has one, follows behind an em dash rather
    /// than the bare dot that only repeated the circle.
    #[test]
    fn a_row_draws_its_circle_its_name_and_what_it_is_doing() {
        let mut panel = SubAgentPanel::default();
        // The conversation open is the top agent, so its row is the one with
        // the filled circle.
        panel.sync(
            "root",
            "root",
            &[top("root", "answering"), child("w1", "root", "answering")],
        );
        let lines = panel.lines(60);
        let top_row = line_text(&lines[0]);
        assert_eq!(
            top_row.chars().nth(1),
            Some('●'),
            "the open conversation's circle is filled: {top_row:?}"
        );
        let first = line_text(&lines[1]);
        assert_eq!(
            first.chars().nth(1),
            Some('○'),
            "a row that is not the open conversation's: {first:?}"
        );
        assert!(
            first.starts_with(" ○ "),
            "the reply's lead, then the icon's column: {first:?}"
        );
        assert!(first.contains("w1"), "{first:?}");
        assert!(
            first.contains("w1 — works on w1"),
            "the description follows the name behind an em dash: {first:?}"
        );
        assert!(
            first.starts_with(" ○ "),
            "the same lead, not one column deeper: {first:?}"
        );
        assert_eq!(line_text(&lines[0]).width(), 60);
    }

    /// The listing is flat: an agent at any depth opens its circle in the same
    /// column, and its name starts in the same column too. A grandchild is
    /// told apart from its grandparent by the order of the rows alone.
    #[test]
    fn a_grandchild_stands_in_the_same_columns_as_its_grandparent() {
        let mut panel = SubAgentPanel::default();
        panel.sync(
            "root",
            "root",
            &[
                top("root", "answering"),
                child("w1", "root", "answering"),
                child("g1", "w1", "answering"),
                child("gg1", "g1", "answering"),
            ],
        );
        let lines: Vec<String> = panel.lines(60).iter().map(line_text).collect();
        // Where each name starts, in columns — past the lead and the icon's
        // one column, neither of which a row's depth moves.
        let name_columns: Vec<usize> = ["root", "w1", "g1", "gg1"]
            .iter()
            .zip(&lines)
            .map(|(name, line)| line.find(name).expect("the row carries its name"))
            .collect();
        assert_eq!(
            name_columns,
            vec![name_columns[0]; 4],
            "every name starts in one column: {lines:#?}"
        );
        let circle_columns: Vec<usize> = lines
            .iter()
            .map(|line| line.find(['●', '○']).expect("the row opens on its circle"))
            .collect();
        assert_eq!(
            circle_columns,
            vec![circle_columns[0]; 4],
            "every circle stands in one column: {lines:#?}"
        );
    }

    /// A row with no description says its icon and its name and nothing else:
    /// no state word repeating what the icon shows, no dot standing in for the
    /// one the lead already carries.
    #[test]
    fn a_row_without_a_description_says_only_its_icon_and_its_name() {
        let mut panel = SubAgentPanel::default();
        let mut bare = child("w1", "root", "answering");
        bare.description = None;
        panel.sync("root", "root", &[bare]);
        let row = line_text(&panel.lines(60)[0]);
        assert!(row.contains("w1"), "{row:?}");
        for gone in ["answering", " · ", "· "] {
            assert!(
                !row.contains(gone),
                "{gone:?} should not be on the row: {row:?}"
            );
        }
    }

    /// A row at rest fills the icon's column with a blank rather than a dot:
    /// the circle in the lead is the mark every row opens on, and a second one
    /// beside it only says the same thing twice.
    #[test]
    fn a_row_at_rest_opens_on_its_circle_alone() {
        let mut panel = SubAgentPanel::default();
        let mut resting = child("resting", "root", "idle");
        resting.description = None;
        // A stopped agent is drawn only when something under it is at work:
        // on its own it would hold no row at all.
        panel.sync(
            "root",
            "root",
            &[
                child("busy", "root", "answering"),
                resting,
                child("under-resting", "resting", "answering"),
            ],
        );
        let row = line_text(&panel.lines(60)[1]);
        assert!(
            row.contains("○   resting"),
            "the circle, then a blank icon column, then the name: {row:?}"
        );
        assert_eq!(row.matches('·').count(), 0, "{row:?}");
    }

    /// The whole point of drawing the circle from the reply's own lead: every
    /// panel row's circle stands in the very column a reply's does, measured
    /// against the chat's own rows rather than against a constant.
    ///
    /// The agents measured sit at three different depths of one tree, and the
    /// chat's mark is filled where the panel's are not — so this only passes
    /// if the panel is flat (depth moves nothing) and the lead is shared.
    #[test]
    fn every_rows_circle_stands_in_the_replys_column() {
        use crate::chat::history_list::fixtures;
        let reply = fixtures::history_of(&[
            fixtures::user(1, "hi"),
            fixtures::assistant(2, fixtures::text("yo")),
        ]);
        let mut chat = crate::chat::history_list::HistoryList::default();
        chat.rebuild(
            &crate::chat::history_list::Rows {
                replica: Some(&reply),
                help: None,
            },
            60,
        );
        let reply_line: String = chat
            .render_lines(0, chat.total_lines())
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .find(|line| line.contains('●'))
            .expect("the reply opens on its circle");
        let reply_column = reply_line.find('●').expect("the circle's column");

        let mut panel = SubAgentPanel::default();
        panel.sync(
            "main",
            "main",
            &[
                top("main", "answering"),
                child("w1", "main", "compacting"),
                child("g1", "w1", "answering"),
            ],
        );
        // The cursor stands on the first row, so that one is filled and the
        // two below it are hollow: both marks have to land on the reply's
        // column, which is what makes the lead one thing and not two.
        let lines: Vec<String> = panel.lines(60).iter().map(line_text).collect();
        assert_eq!(lines.len(), 3, "{lines:#?}");
        assert_eq!(
            lines[0].find('●'),
            Some(reply_column),
            "the row under the cursor: {:?} against the reply's {reply_line:?}",
            lines[0]
        );
        for row in &lines[1..] {
            assert_eq!(
                row.find('○'),
                Some(reply_column),
                "a row of another depth: {row:?} against the reply's {reply_line:?}"
            );
        }
    }

    /// The name of the row the arrows stand on carries the accent, the way the
    /// slash menu paints the command it stands on — and it is still the name
    /// in the same column, with the same circle in front of it.
    #[test]
    fn the_cursor_row_colours_its_name_without_moving_a_column() {
        let mut panel = SubAgentPanel::default();
        panel.sync(
            "root",
            "root",
            &[
                top("root", "answering"),
                child("w1", "root", "answering"),
                child("w2", "root", "answering"),
            ],
        );
        panel.focus();
        // The cursor starts on the top agent's row; walk it down to w1.
        assert_eq!(panel.selected, 0);
        panel.handle_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Down,
            crossterm::event::KeyModifiers::NONE,
        ));
        assert_eq!(panel.selected, 1);

        let lines = panel.lines(60);
        let under_cursor = &lines[1];
        let plain = &lines[2];
        let name_colour = |line: &Line<'static>, name: &str| {
            line.spans
                .iter()
                .find(|span| span.content.as_ref() == name)
                .map(|span| span.style.fg)
                .unwrap_or_else(|| panic!("the row names {name}: {line:#?}"))
        };
        assert_eq!(
            name_colour(under_cursor, "w1"),
            Some(RIDE_ORANGE),
            "the cursor row's name is in the accent: {under_cursor:#?}"
        );
        assert_eq!(
            name_colour(plain, "w2"),
            Some(TEXT_FG),
            "the name beside it is not: {plain:#?}"
        );
        assert!(
            under_cursor
                .spans
                .iter()
                .all(|span| span.style.bg.unwrap_or(BG) == BG),
            "no band behind it: {under_cursor:#?}"
        );
        let (accented, off) = (line_text(under_cursor), line_text(plain));
        assert_eq!(
            accented.chars().nth(1),
            off.chars().nth(1),
            "both rows open on the same circle: {accented:?} against {off:?}"
        );
        assert_eq!(
            accented.find("w1"),
            off.find("w2"),
            "the name starts in the same column either way"
        );
    }

    /// The circle follows the conversation, not the arrows: with the cursor
    /// walked down to the second row, the filled circle stays on the row of
    /// the conversation that is actually open.
    #[test]
    fn the_filled_circle_marks_the_open_conversation_not_the_cursor() {
        let mut panel = SubAgentPanel::default();
        panel.sync(
            "main",
            "w1",
            &[
                top("main", "answering"),
                child("w1", "main", "answering"),
                child("w2", "main", "answering"),
            ],
        );
        panel.focus();
        assert_eq!(panel.selected, 0, "the cursor starts on the first row");
        panel.handle_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Down,
            crossterm::event::KeyModifiers::NONE,
        ));
        assert_eq!(panel.selected, 1, "the cursor walked to the second row");

        let circles: Vec<Option<char>> = panel
            .lines(60)
            .iter()
            .map(|line| line_text(line).chars().nth(1))
            .collect();
        assert_eq!(
            circles,
            [Some('○'), Some('●'), Some('○')],
            "the filled circle is on the open conversation's row — the second — \
             not on the cursor's, which is the same one"
        );
    }

    /// Walked one row further, the two disagree outright: the cursor is on the
    /// third row and the filled circle is still on the second.
    #[test]
    fn the_circle_and_the_cursor_part_ways_when_the_arrows_move() {
        let mut panel = SubAgentPanel::default();
        panel.sync(
            "main",
            "w1",
            &[
                top("main", "answering"),
                child("w1", "main", "answering"),
                child("w2", "main", "answering"),
            ],
        );
        panel.focus();
        for _ in 0..2 {
            panel.handle_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Down,
                crossterm::event::KeyModifiers::NONE,
            ));
        }
        assert_eq!(panel.selected, 2, "the cursor is on the third row");

        let lines = panel.lines(60);
        let text: Vec<String> = lines.iter().map(line_text).collect();
        assert_eq!(
            text[1].chars().nth(1),
            Some('●'),
            "the filled circle never left the open conversation's row: {text:#?}"
        );
        // Read the name's own colour: the spinner in the icon column is in the
        // accent too, so asking "is this row orange anywhere" would catch it.
        let name_colour = |index: usize, name: &str| {
            lines[index]
                .spans
                .iter()
                .find(|span| span.content.as_ref() == name)
                .map(|span| span.style.fg)
                .unwrap_or_else(|| panic!("row {index} names {name}: {text:#?}"))
        };
        assert_eq!(
            name_colour(1, "w1"),
            Some(TEXT_FG),
            "the open row's name is not accented — the arrows are not on it: {text:#?}"
        );
        assert_eq!(
            name_colour(2, "w2"),
            Some(RIDE_ORANGE),
            "the cursor's row is, and it is a different row: {text:#?}"
        );
    }

    /// Which conversation is open is not a fact about the focus: the filled
    /// circle keeps the accent with the arrows in the panel and with them
    /// gone. Only the cursor's row is a fact about the focus, so only that one
    /// changes when the arrows leave.
    #[test]
    fn the_open_conversations_circle_stays_accented_when_the_arrows_leave() {
        let mut panel = SubAgentPanel::default();
        panel.sync(
            "main",
            "w1",
            &[
                top("main", "answering"),
                child("w1", "main", "answering"),
                child("w2", "main", "answering"),
            ],
        );
        let circle_colour =
            |panel: &SubAgentPanel, index: usize| panel.lines(60)[index].spans[0].style.fg;
        let name_colour = |panel: &SubAgentPanel, index: usize, name: &str| {
            panel.lines(60)[index]
                .spans
                .iter()
                .find(|span| span.content.as_ref() == name)
                .map(|span| span.style.fg)
        };

        // The arrows are in the panel, on the first row — not the open one.
        panel.focus();
        assert_eq!(
            circle_colour(&panel, 1),
            Some(RIDE_ORANGE),
            "the open conversation's circle is accented"
        );
        assert_eq!(
            name_colour(&panel, 1, "w1"),
            Some(Some(TEXT_FG)),
            "but its name is not: the arrows are not on it"
        );

        // The arrows leave for the composer: the circle keeps its accent.
        panel.blur();
        assert_eq!(
            circle_colour(&panel, 1),
            Some(RIDE_ORANGE),
            "and stays accented with the arrows gone — the open conversation \
             did not change"
        );
        assert_eq!(
            circle_colour(&panel, 2),
            Some(MUTED_FG),
            "a row that is not the open one stays muted"
        );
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

    /// The page keys belong to the conversation behind the panel: focused or
    /// not, PageUp / PageDown come back as the scroll requests the focus layer
    /// turns into pages of the chat, not as keys the panel eats.
    #[test]
    fn page_keys_ask_for_the_conversation_scroll() {
        let mut panel = SubAgentPanel::default();
        panel.sync("main", "main", &tree());

        assert_eq!(
            panel.handle_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::PageUp,
                crossterm::event::KeyModifiers::NONE,
            )),
            Outcome::ScrollUp
        );
        assert_eq!(
            panel.handle_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::PageDown,
                crossterm::event::KeyModifiers::NONE,
            )),
            Outcome::ScrollDown
        );
    }

    /// The timer keeps one column of air off the right edge — the same pad
    /// the status bar's right text holds — so the panel's edge and the bar's
    /// edge read as one line: the row still fills its width, and the clock
    /// never touches the wall.
    #[test]
    fn the_timer_holds_one_column_off_the_right_edge() {
        let mut running = child("runner", "root", "answering");
        running.seen_at = (chrono::Utc::now() - chrono::Duration::seconds(3)).to_rfc3339();
        let mut panel = SubAgentPanel::default();
        panel.sync("root", "root", &[running]);

        let line = &panel.lines(60)[0];
        let text = line_text(line);
        let width: usize = line.spans.iter().map(Span::width).sum();
        assert_eq!(width, 60, "the row still fills the width: {text:?}");
        assert!(
            text.ends_with("3s "),
            "one column after the timer: {text:?}"
        );
    }
}
