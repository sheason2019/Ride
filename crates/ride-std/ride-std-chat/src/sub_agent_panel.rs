//! Conditional sub-agent tree panel below the status bar (`MAX_ROWS = 5`).

use std::collections::HashMap;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_tui_sdk::types::KeyEvent;
use ride_tui_widgets::text::{CONTENT_PAD, clip_display_width, format_elapsed, scroll_top};
use ride_tui_widgets::theme::WidgetTheme;
use unicode_width::UnicodeWidthStr;

use crate::model::{
    AgentInfo, now_utc_ms, parse_rfc3339_ms, spinner_frame, translate_agent_status,
};

pub const MAX_ROWS: usize = 5;
const MARGIN: usize = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubAgentAction {
    Ignored,
    Redraw,
    Blur,
    OpenAgent(String),
    InterruptAgent(String),
    ScrollUp,
    ScrollDown,
}

#[derive(Debug, Default)]
pub struct SubAgentPanel {
    agents: Vec<AgentInfo>,
    root: String,
    open: String,
    rows: Vec<AgentInfo>,
    selected: usize,
    top: usize,
    focused: bool,
}

struct Tree<'a> {
    by_id: HashMap<&'a str, &'a AgentInfo>,
    children: HashMap<&'a str, Vec<&'a AgentInfo>>,
}

impl<'a> Tree<'a> {
    fn of(agents: &'a [AgentInfo]) -> Self {
        let mut by_id = HashMap::with_capacity(agents.len());
        let mut children: HashMap<&'a str, Vec<&'a AgentInfo>> = HashMap::new();
        for agent in agents {
            by_id.insert(agent.id.as_str(), agent);
            if let Some(parent) = agent.parent_id.as_deref()
                && !parent.is_empty()
            {
                children.entry(parent).or_default().push(agent);
            }
        }
        for list in children.values_mut() {
            list.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        }
        Self { by_id, children }
    }
}

fn is_at_work(agent: &AgentInfo) -> bool {
    agent.busy || agent.failed.is_some()
}

fn shows(agent: &AgentInfo, tree: &Tree<'_>) -> bool {
    is_at_work(agent)
        || tree
            .children
            .get(agent.id.as_str())
            .is_some_and(|kids| kids.iter().any(|k| shows(k, tree)))
}

fn root_of<'a>(open: &str, tree: &Tree<'a>) -> String {
    let mut cur = open;
    for _ in 0..=tree.by_id.len() {
        let Some(found) = tree.by_id.get(cur) else {
            break;
        };
        match found.parent_id.as_deref() {
            Some(p) if !p.is_empty() && tree.by_id.contains_key(p) => cur = p,
            _ => break,
        }
    }
    cur.to_string()
}

fn anchor_chain(open: &str, tree: &Tree<'_>) -> Vec<String> {
    let mut chain = Vec::new();
    let mut at = open;
    for _ in 0..=tree.by_id.len() {
        let Some(found) = tree.by_id.get(at) else {
            break;
        };
        chain.push(found.id.clone());
        match found.parent_id.as_deref() {
            Some(p) if !p.is_empty() => at = p,
            _ => break,
        }
    }
    chain
}

fn push_children(parent: &str, anchor: &[String], tree: &Tree<'_>, out: &mut Vec<AgentInfo>) {
    let Some(kids) = tree.children.get(parent) else {
        return;
    };
    for agent in kids {
        if !shows(agent, tree) && !anchor.iter().any(|id| id == &agent.id) {
            continue;
        }
        out.push((*agent).clone());
        push_children(&agent.id, anchor, tree, out);
    }
}

pub fn rows_of(root: &str, open: &str, agents: &[AgentInfo]) -> Vec<AgentInfo> {
    let tree = Tree::of(agents);
    let anchor = anchor_chain(open, &tree);
    let mut out = Vec::new();
    if let Some(top) = tree.by_id.get(root) {
        out.push((*top).clone());
    }
    push_children(root, &anchor, &tree, &mut out);
    out
}

impl SubAgentPanel {
    pub fn sync(&mut self, open_agent_id: Option<&str>, agents: &[AgentInfo]) {
        let Some(open_id) = open_agent_id else {
            self.clear();
            return;
        };
        let tree = Tree::of(agents);
        let root = root_of(open_id, &tree);
        let rows = rows_of(&root, open_id, agents);
        if self.root == root && self.open == open_id && self.agents == agents && self.rows == rows {
            return;
        }
        self.agents = agents.to_vec();
        self.root = root;
        self.open = open_id.to_string();
        self.rows = rows;
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        self.follow_cursor();
        if self.height() == 0 {
            self.focused = false;
        }
    }

    pub fn clear(&mut self) {
        self.agents.clear();
        self.rows.clear();
        self.root.clear();
        self.open.clear();
        self.selected = 0;
        self.top = 0;
        self.focused = false;
    }

    pub fn height(&self) -> u16 {
        if self.open.is_empty() {
            return 0;
        }
        let has_work = self
            .rows
            .iter()
            .filter(|a| a.id != self.root)
            .any(is_at_work);
        if self.open == self.root && !has_work {
            return 0;
        }
        self.rows.len().min(MAX_ROWS) as u16
    }

    pub fn busy_count(&self) -> usize {
        self.rows
            .iter()
            .filter(|a| a.id != self.root && a.busy)
            .count()
    }

    pub fn is_busy(&self) -> bool {
        self.busy_count() > 0
    }

    pub fn is_focused(&self) -> bool {
        self.focused && self.height() > 0
    }

    pub fn focus(&mut self) {
        self.focused = self.height() > 0;
    }

    pub fn blur(&mut self) {
        self.focused = false;
    }

    fn follow_cursor(&mut self) {
        let h = self.height() as usize;
        if h > 0 {
            self.top = scroll_top(self.top, self.selected, self.rows.len(), h, MARGIN);
        }
    }

    pub fn handle_key(&mut self, key: &KeyEvent) -> SubAgentAction {
        let last = self.rows.len().saturating_sub(1);
        match key.code.as_str() {
            "Esc" => {
                self.focused = false;
                SubAgentAction::Blur
            }
            "Up" => {
                if self.selected == 0 {
                    self.focused = false;
                    return SubAgentAction::Blur;
                }
                self.selected -= 1;
                self.follow_cursor();
                SubAgentAction::Redraw
            }
            "Down" => {
                self.selected = (self.selected + 1).min(last);
                self.follow_cursor();
                SubAgentAction::Redraw
            }
            "PageUp" => SubAgentAction::ScrollUp,
            "PageDown" => SubAgentAction::ScrollDown,
            "Enter" => match self.rows.get(self.selected) {
                Some(agent) => {
                    self.focused = false;
                    SubAgentAction::OpenAgent(agent.id.clone())
                }
                None => SubAgentAction::Ignored,
            },
            "x" if key.modifiers == 0 => match self.rows.get(self.selected) {
                Some(agent) if agent.busy => SubAgentAction::InterruptAgent(agent.id.clone()),
                _ => SubAgentAction::Ignored,
            },
            _ => SubAgentAction::Ignored,
        }
    }

    pub fn render(&self, buf: &mut Buffer, area: Rect, theme: &WidgetTheme, tick_ms: u64) {
        let h = self.height() as usize;
        if h == 0 || area.height == 0 || area.width < 12 {
            return;
        }
        let w = area.width as usize;
        let now = now_utc_ms();
        let end = (self.top + h).min(self.rows.len());
        let visible = &self.rows[self.top.min(end)..end];
        for (i, agent) in visible.iter().enumerate() {
            let y = area.y + i as u16;
            if y >= area.y + area.height {
                break;
            }
            let row_idx = self.top + i;
            let row_selected = self.focused && row_idx == self.selected;
            let row_bg = if row_selected {
                theme.row_focus_bg
            } else {
                theme.bg
            };
            let is_open = agent.id == self.open;
            let mark = if is_open { "●" } else { "○" };
            let mark_fg = if agent.failed.is_some() {
                theme.error
            } else if is_open || agent.busy {
                theme.accent
            } else {
                theme.muted
            };
            let name_fg = if agent.failed.is_some() {
                theme.error
            } else {
                theme.fg
            };
            let status_txt = if agent.busy {
                let elapsed = agent
                    .seen_at
                    .as_deref()
                    .and_then(parse_rfc3339_ms)
                    .map(|s| format!(" {}", format_elapsed((now - s).max(0))))
                    .unwrap_or_default();
                format!(
                    "{} {}{}",
                    spinner_frame(tick_ms),
                    translate_agent_status(&agent.state_label),
                    elapsed
                )
            } else if agent.failed.is_some() {
                "失败".to_string()
            } else {
                translate_agent_status(&agent.state_label).to_string()
            };

            let prefix = if row_selected { "┃" } else { " " };
            let prefix_fg = if row_selected {
                theme.accent
            } else {
                theme.muted
            };
            let status_w = status_txt.width();
            let left_budget = w.saturating_sub(CONTENT_PAD + 3 + status_w + 2).max(4);
            let name = clip_display_width(&agent.name, left_budget);
            let mut spans = vec![
                Span::styled(prefix, Style::new().fg(prefix_fg).bg(row_bg)),
                Span::styled(
                    " ".repeat(CONTENT_PAD.saturating_sub(1)),
                    Style::new().bg(row_bg),
                ),
                Span::styled(format!("{mark} "), Style::new().fg(mark_fg).bg(row_bg)),
                Span::styled(name, Style::new().fg(name_fg).bg(row_bg)),
            ];
            let used: usize = spans.iter().map(|s| s.content.width()).sum();
            let gap = w.saturating_sub(used + status_w + 1).max(1);
            spans.push(Span::styled(" ".repeat(gap), Style::new().bg(row_bg)));
            let status_fg = if agent.failed.is_some() {
                theme.error
            } else {
                theme.muted
            };
            spans.push(Span::styled(
                status_txt,
                Style::new().fg(status_fg).bg(row_bg),
            ));
            let total: usize = spans.iter().map(|s| s.content.width()).sum();
            if total < w {
                spans.push(Span::styled(" ".repeat(w - total), Style::new().bg(row_bg)));
            }
            buf.set_line(area.x, y, &Line::from(spans), area.width);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: &str, name: &str, parent: Option<&str>, busy: bool) -> AgentInfo {
        AgentInfo {
            id: id.into(),
            name: name.into(),
            parent_id: parent.map(str::to_string),
            busy,
            state_label: if busy { "answering" } else { "idle" }.into(),
            ..Default::default()
        }
    }

    #[test]
    fn hides_when_only_root_idle_and_shows_busy_children_in_stable_order() {
        let mut panel = SubAgentPanel::default();
        let root = agent("root", "主会话", None, false);
        let c1 = agent("c1", "worker-b", Some("root"), true);
        let c2 = agent("c2", "worker-a", Some("root"), true);
        let idle_c = agent("c3", "worker-idle", Some("root"), false);

        panel.sync(Some("root"), std::slice::from_ref(&root));
        assert_eq!(panel.height(), 0);

        panel.sync(
            Some("root"),
            &[root.clone(), c1.clone(), c2.clone(), idle_c],
        );
        assert_eq!(panel.height(), 3);
        assert_eq!(panel.busy_count(), 2);
        // Sorted by (name, id) under root: worker-a before worker-b.
        assert_eq!(panel.rows[1].id, "c2");
        assert_eq!(panel.rows[2].id, "c1");

        panel.focus();
        assert!(panel.is_focused());
        assert_eq!(
            panel.handle_key(&KeyEvent {
                code: "Down".into(),
                modifiers: 0
            }),
            SubAgentAction::Redraw
        );
        assert_eq!(
            panel.handle_key(&KeyEvent {
                code: "Enter".into(),
                modifiers: 0
            }),
            SubAgentAction::OpenAgent("c2".into())
        );
        panel.focus();
        panel.selected = 0;
        assert_eq!(
            panel.handle_key(&KeyEvent {
                code: "Up".into(),
                modifiers: 0
            }),
            SubAgentAction::Blur
        );
        assert!(!panel.is_focused());
    }
}
