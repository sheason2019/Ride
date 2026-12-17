//! Conditional sub-agent tree panel below the status bar (`MAX_ROWS = 5`) via WIT `ride:ratatui@0.1.2`.

use std::collections::HashMap;

use crate::model::{
    AgentInfo, format_elapsed, now_utc_ms, parse_rfc3339_ms, translate_agent_status,
};
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{Dimension, Justify, KeyEvent, SurfaceTone, Tone};
use crate::ui;

pub const MAX_ROWS: usize = 5;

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
        if h == 0 {
            self.top = 0;
            return;
        }
        if self.selected < self.top {
            self.top = self.selected;
        } else if self.selected >= self.top + h {
            self.top = self.selected + 1 - h;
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

    pub fn sync_slot(&self, surface: &Surface, slot: &Node) {
        slot.clear_children();
        let h = self.height() as usize;
        if h == 0 {
            slot.set_style(&ui::col());
            return;
        }
        let now = now_utc_ms();
        let end = (self.top + h).min(self.rows.len());
        let visible = &self.rows[self.top.min(end)..end];
        let mut slot_s = ui::col();
        slot_s.height = Dimension::Cells(visible.len() as u16);
        slot_s.bg = SurfaceTone::Canvas;
        slot.set_style(&slot_s);

        for (i, agent) in visible.iter().enumerate() {
            let row_idx = self.top + i;
            let row_selected = self.focused && row_idx == self.selected;
            let is_open = agent.id == self.open;
            let mark = if is_open { "●" } else { "○" };
            let mark_tone = if agent.failed.is_some() {
                Tone::Error
            } else if is_open || agent.busy {
                Tone::Accent
            } else {
                Tone::Muted
            };
            let name_tone = if agent.failed.is_some() {
                Tone::Error
            } else {
                Tone::Default
            };
            let prefix = if row_selected { "┃ " } else { "  " };
            let right_node = if agent.busy {
                let elapsed = agent
                    .seen_at
                    .as_deref()
                    .and_then(parse_rfc3339_ms)
                    .map(|s| format!(" {}", format_elapsed((now - s).max(0))))
                    .unwrap_or_default();
                surface.create_spinner(
                    Some(&format!(
                        "{}{elapsed}",
                        translate_agent_status(&agent.state_label)
                    )),
                    Tone::Accent,
                    &ui::col(),
                )
            } else if agent.failed.is_some() {
                ui::text(surface, "失败", Tone::Error)
            } else {
                ui::text(
                    surface,
                    translate_agent_status(&agent.state_label),
                    Tone::Muted,
                )
            };

            let mut row_s = ui::row();
            row_s.justify_content = Justify::SpaceBetween;
            row_s.height = Dimension::Cells(1);
            row_s.padding = ui::pad(1, 0);
            row_s.bg = if row_selected {
                SurfaceTone::RowFocus
            } else {
                SurfaceTone::Canvas
            };
            let row = surface.create_box(&row_s);

            let mut ls = ui::row();
            ls.gap = 1;
            ls.flex_grow = 1.0;
            let left = surface.create_box(&ls);
            left.append_child(&ui::text(
                surface,
                prefix,
                if row_selected {
                    Tone::Accent
                } else {
                    Tone::Muted
                },
            ));
            left.append_child(&ui::text(surface, mark, mark_tone));
            left.append_child(&ui::text_trunc(surface, &agent.name, name_tone));

            row.append_child(&left);
            row.append_child(&right_node);
            slot.append_child(&row);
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
