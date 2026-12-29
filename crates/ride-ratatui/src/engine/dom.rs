//! Double-buffered declarative Terminal DOM (`DomStore` / `SurfaceDom`) with
//! persistent native widget state and reference-counted subtree eviction.

use std::collections::HashMap;

use ratatui::layout::Rect;

use super::style::{Style, TextAlign, TextSpan, TextWrap, Tone};
use super::theme::SurfaceTheme;
use super::widgets::editor::Editor;
use super::widgets::list::{ListItemData, ListState};
use super::widgets::markdown::stream::StreamMarkdownCache;

pub type NodeId = u32;

#[derive(Debug, Clone, PartialEq)]
pub struct InputProps {
    pub value: String,
    pub placeholder: String,
    pub multiline: bool,
    pub max_lines: u16,
    pub submit_on_enter: bool,
    pub password: bool,
    pub intercept_keys: Vec<String>,
    pub cursor_char: Option<usize>,
}

impl Default for InputProps {
    fn default() -> Self {
        Self {
            value: String::new(),
            placeholder: String::new(),
            multiline: false,
            max_lines: 6,
            submit_on_enter: true,
            password: false,
            intercept_keys: Vec::new(),
            cursor_char: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CollapsibleProps {
    pub header: String,
    pub summary: Option<String>,
    pub badge: Option<String>,
    pub badge_tone: Tone,
    pub collapsed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModalProps {
    pub title: String,
    pub subtitle: Option<String>,
    pub width_pct: u16,
    pub height_pct: u16,
    pub dismissible: bool,
}

impl Default for ModalProps {
    fn default() -> Self {
        Self {
            title: String::new(),
            subtitle: None,
            width_pct: 80,
            height_pct: 80,
            dismissible: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum NodeKind {
    Box,
    Text {
        content: String,
        wrap: TextWrap,
        align: TextAlign,
    },
    RichText {
        spans: Vec<TextSpan>,
        wrap: TextWrap,
        align: TextAlign,
    },
    Markdown {
        content: String,
        streaming: bool,
        dimmed: bool,
    },
    Input(InputProps),
    List {
        items: Vec<ListItemData>,
        selected: Option<u32>,
        empty_text: Option<String>,
    },
    Collapsible(CollapsibleProps),
    Modal(ModalProps),
    Spinner {
        label: Option<String>,
        tone: Tone,
    },
    Divider {
        label: Option<String>,
        vertical: bool,
    },
}

#[derive(Debug, Clone)]
pub struct NodeEntry {
    pub kind: NodeKind,
    pub style: Style,
    pub scroll_offset: (i32, i32),
    pub children: Vec<NodeId>,
    pub parent: Option<NodeId>,
    pub handle_count: u32,
}

impl NodeEntry {
    pub fn in_tree(&self) -> bool {
        self.parent.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomUiEvent {
    Key {
        code: String,
        modifiers: u8,
    },
    Paste(String),
    Mouse {
        kind: String,
        button: String,
        x: u16,
        y: u16,
        modifiers: u8,
        target: Option<String>,
    },
    Change {
        id: String,
        value: String,
    },
    Submit {
        id: String,
        value: String,
    },
    Select {
        id: String,
        index: u32,
    },
    ActivateItem {
        id: String,
        index: u32,
    },
    Toggle {
        id: String,
        collapsed: bool,
    },
}

#[derive(Default)]
pub struct WidgetRuntimeState {
    pub editors: HashMap<NodeId, Editor>,
    pub markdown_caches: HashMap<NodeId, StreamMarkdownCache>,
    pub list_states: HashMap<NodeId, ListState>,
}

#[derive(Default)]
pub struct DomSnapshot {
    pub nodes: HashMap<NodeId, NodeEntry>,
    pub root: Option<NodeId>,
    pub focused: Option<NodeId>,
}

/// Manages one surface's staging vs. committed declarative DOM and persistent
/// host widget state.
pub struct SurfaceDom {
    next_id: NodeId,
    pub staging: DomSnapshot,
    pub committed: DomSnapshot,
    pub widgets: WidgetRuntimeState,
    pub viewport: Rect,
    pub theme: SurfaceTheme,
    pub commit_seq: u64,
    pub hover_pos: Option<(u16, u16)>,
    pub host_vnode: bool,
}

impl Default for SurfaceDom {
    fn default() -> Self {
        Self::new()
    }
}

impl SurfaceDom {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            staging: DomSnapshot::default(),
            committed: DomSnapshot::default(),
            widgets: WidgetRuntimeState::default(),
            viewport: Rect::new(0, 0, 80, 24),
            theme: SurfaceTheme::dark(None),
            commit_seq: 0,
            hover_pos: None,
            host_vnode: false,
        }
    }

    pub fn create_node(&mut self, kind: NodeKind, style: Style) -> NodeId {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        if let NodeKind::Input(props) = &kind {
            let mut ed = Editor::new();
            ed.set_text(props.value.clone());
            if let Some(c) = props.cursor_char {
                ed.cursor = c.min(ed.input.chars().count());
            }
            self.widgets.editors.insert(id, ed);
        }
        self.staging.nodes.insert(
            id,
            NodeEntry {
                kind,
                style,
                scroll_offset: (0, 0),
                children: Vec::new(),
                parent: None,
                handle_count: 1,
            },
        );
        id
    }

    pub fn retain_handle(&mut self, id: NodeId) {
        if let Some(n) = self.staging.nodes.get_mut(&id) {
            n.handle_count = n.handle_count.saturating_add(1);
        }
    }

    pub fn release_handle(&mut self, id: NodeId) {
        let should_evict = if let Some(n) = self.staging.nodes.get_mut(&id) {
            n.handle_count = n.handle_count.saturating_sub(1);
            n.handle_count == 0 && !n.in_tree() && self.staging.root != Some(id)
        } else {
            false
        };
        if should_evict {
            self.evict_staging_subtree(id);
        }
    }

    fn evict_staging_subtree(&mut self, id: NodeId) {
        let mut stack = vec![id];
        while let Some(cur) = stack.pop() {
            let Some(entry) = self.staging.nodes.get(&cur) else {
                continue;
            };
            if entry.handle_count > 0 || entry.in_tree() || self.staging.root == Some(cur) {
                continue;
            }
            let children = entry.children.clone();
            self.staging.nodes.remove(&cur);
            if self.staging.focused == Some(cur) {
                self.staging.focused = None;
            }
            for c in children {
                if let Some(child) = self.staging.nodes.get_mut(&c) {
                    child.parent = None;
                    if child.handle_count == 0 {
                        stack.push(c);
                    }
                }
            }
        }
    }

    pub fn set_root(&mut self, root: NodeId) {
        if let Some(prev) = self.staging.root
            && prev != root
            && self
                .staging
                .nodes
                .get(&prev)
                .is_some_and(|n| n.handle_count == 0 && !n.in_tree())
        {
            self.evict_staging_subtree(prev);
        }
        self.staging.root = Some(root);
    }

    pub fn clear_root(&mut self) {
        if let Some(prev) = self.staging.root.take()
            && self
                .staging
                .nodes
                .get(&prev)
                .is_some_and(|n| n.handle_count == 0 && !n.in_tree())
        {
            self.evict_staging_subtree(prev);
        }
    }

    pub fn detach_from_parent(&mut self, child_id: NodeId) {
        let prev_parent = self.staging.nodes.get(&child_id).and_then(|n| n.parent);
        if let Some(pid) = prev_parent
            && let Some(parent) = self.staging.nodes.get_mut(&pid)
        {
            parent.children.retain(|&c| c != child_id);
        }
        if let Some(child) = self.staging.nodes.get_mut(&child_id) {
            child.parent = None;
        }
    }

    pub fn append_child(&mut self, parent_id: NodeId, child_id: NodeId) {
        if parent_id == child_id || !self.staging.nodes.contains_key(&parent_id) {
            return;
        }
        self.detach_from_parent(child_id);
        if let Some(parent) = self.staging.nodes.get_mut(&parent_id) {
            parent.children.push(child_id);
        }
        if let Some(child) = self.staging.nodes.get_mut(&child_id) {
            child.parent = Some(parent_id);
        }
    }

    pub fn insert_before(&mut self, parent_id: NodeId, child_id: NodeId, reference_id: NodeId) {
        if parent_id == child_id || !self.staging.nodes.contains_key(&parent_id) {
            return;
        }
        self.detach_from_parent(child_id);
        if let Some(parent) = self.staging.nodes.get_mut(&parent_id) {
            if let Some(pos) = parent.children.iter().position(|&c| c == reference_id) {
                parent.children.insert(pos, child_id);
            } else {
                parent.children.push(child_id);
            }
        }
        if let Some(child) = self.staging.nodes.get_mut(&child_id) {
            child.parent = Some(parent_id);
        }
    }

    pub fn remove_child(&mut self, parent_id: NodeId, child_id: NodeId) {
        if let Some(parent) = self.staging.nodes.get_mut(&parent_id) {
            parent.children.retain(|&c| c != child_id);
        }
        if let Some(child) = self.staging.nodes.get_mut(&child_id)
            && child.parent == Some(parent_id)
        {
            child.parent = None;
            if child.handle_count == 0 && self.staging.root != Some(child_id) {
                self.evict_staging_subtree(child_id);
            }
        }
    }

    pub fn clear_children(&mut self, parent_id: NodeId) {
        let children = if let Some(parent) = self.staging.nodes.get_mut(&parent_id) {
            std::mem::take(&mut parent.children)
        } else {
            return;
        };
        for child_id in children {
            if let Some(child) = self.staging.nodes.get_mut(&child_id)
                && child.parent == Some(parent_id)
            {
                child.parent = None;
                if child.handle_count == 0 && self.staging.root != Some(child_id) {
                    self.evict_staging_subtree(child_id);
                }
            }
        }
    }

    pub fn set_scroll_offset(&mut self, id: NodeId, x: i32, y: i32) {
        if let Some(entry) = self.staging.nodes.get_mut(&id) {
            entry.scroll_offset = (x, y);
        }
    }

    pub fn append_markdown(&mut self, id: NodeId, delta: &str) {
        if let Some(entry) = self.staging.nodes.get_mut(&id)
            && let NodeKind::Markdown { content, .. } = &mut entry.kind
        {
            content.push_str(delta);
        }
        if let Some(entry) = self.committed.nodes.get_mut(&id)
            && let NodeKind::Markdown { content, .. } = &mut entry.kind
        {
            content.push_str(delta);
            self.commit_seq = self.commit_seq.wrapping_add(1);
        }
    }

    pub fn set_input_value(&mut self, id: NodeId, value: String) {
        let ed = self.widgets.editors.entry(id).or_default();
        ed.set_text_preserving_cursor_if_equal(value.clone());
        if let Some(entry) = self.staging.nodes.get_mut(&id)
            && let NodeKind::Input(props) = &mut entry.kind
        {
            props.value = value;
        }
    }

    pub fn get_input_value(&self, id: NodeId) -> String {
        if let Some(ed) = self.widgets.editors.get(&id) {
            return ed.input.clone();
        }
        match self.staging.nodes.get(&id) {
            Some(NodeEntry {
                kind: NodeKind::Input(props),
                ..
            }) => props.value.clone(),
            _ => String::new(),
        }
    }

    pub fn focus(&mut self, target: NodeId) {
        self.staging.focused = Some(target);
        self.committed.focused = Some(target);
    }

    pub fn blur(&mut self) {
        self.staging.focused = None;
        self.committed.focused = None;
    }

    /// Commits staged DOM edits atomically into `committed` and collects stale widget state.
    pub fn commit(&mut self) {
        self.committed.nodes = self.staging.nodes.clone();
        self.committed.root = self.staging.root;
        self.committed.focused = self.staging.focused;

        self.widgets.editors.retain(|id, _| {
            self.staging.nodes.contains_key(id) || self.committed.nodes.contains_key(id)
        });
        self.widgets.markdown_caches.retain(|id, _| {
            self.staging.nodes.contains_key(id) || self.committed.nodes.contains_key(id)
        });
        self.widgets.list_states.retain(|id, _| {
            self.staging.nodes.contains_key(id) || self.committed.nodes.contains_key(id)
        });

        self.commit_seq = self.commit_seq.wrapping_add(1);
    }

    pub fn is_input_focused(&self) -> bool {
        let Some(fid) = self.committed.focused else {
            return false;
        };
        matches!(
            self.committed.nodes.get(&fid),
            Some(NodeEntry {
                kind: NodeKind::Input(_),
                ..
            })
        )
    }

    pub fn has_non_empty_focused_input(&self) -> bool {
        let Some(fid) = self.committed.focused else {
            return false;
        };
        let Some(NodeEntry {
            kind: NodeKind::Input(props),
            ..
        }) = self.committed.nodes.get(&fid)
        else {
            return false;
        };
        self.widgets
            .editors
            .get(&fid)
            .map(|e| !e.input.is_empty())
            .unwrap_or(!props.value.is_empty())
    }

    pub fn node_semantic_id(&self, id: NodeId) -> String {
        self.committed
            .nodes
            .get(&id)
            .and_then(|n| n.style.id.clone())
            .unwrap_or_else(|| format!("node-{id}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transactional_commit_and_subtree_gc() {
        let mut dom = SurfaceDom::new();
        let root = dom.create_node(NodeKind::Box, Style::col());
        let child = dom.create_node(
            NodeKind::Text {
                content: "hi".into(),
                wrap: TextWrap::Wrap,
                align: TextAlign::Left,
            },
            Style::default(),
        );
        dom.append_child(root, child);
        dom.set_root(root);
        // Before commit, committed tree is still empty.
        assert!(dom.committed.root.is_none());
        dom.commit();
        assert_eq!(dom.committed.root, Some(root));
        assert_eq!(dom.committed.nodes.len(), 2);

        // Removing child while handle_count == 1 keeps it until handle releases, then evicts.
        dom.remove_child(root, child);
        assert!(dom.staging.nodes.contains_key(&child));
        dom.release_handle(child);
        assert!(!dom.staging.nodes.contains_key(&child));
    }
}
