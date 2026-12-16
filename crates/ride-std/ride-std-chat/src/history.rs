//! Viewport-scoped lazy history state backed by Guest [`VirtualScroll`] and `Node::append_markdown`.

use std::collections::HashMap;

use serde_json::json;

use crate::model::{
    CLIENT_BUNDLE, CLIENT_MODULE, ChatPart, PromptRole, PromptStatus, PromptView, StepMove,
};
use crate::ride::ratatui::dom::{Node, Surface};
use crate::row_render::{build_prompt_row, part_key};
use crate::ui;
use crate::virtual_list::{VirtualDom, VirtualScroll};

struct SlotEntry {
    node: Node,
    view: PromptView,
    md_nodes: HashMap<usize, Node>,
}

struct WitVirtualDom<'a> {
    surface: &'a Surface,
    container: &'a Node,
    agent_id: Option<&'a str>,
    open_activity: &'a HashMap<String, bool>,
}

impl VirtualDom<SlotEntry> for WitVirtualDom<'_> {
    fn mount_item(&mut self, idx: usize) -> Option<SlotEntry> {
        let view = self.agent_id.and_then(|id| fetch_prompt_at(id, idx))?;
        let (node, md_nodes) = build_prompt_row(self.surface, &view, self.open_activity);
        Some(SlotEntry {
            node,
            view,
            md_nodes,
        })
    }

    fn measure_height(&mut self, item: &SlotEntry, width: u16) -> u16 {
        item.node.measure(width.max(1)).height.max(1)
    }

    fn insert_before(&mut self, item: &SlotEntry, next: Option<&SlotEntry>) {
        match next {
            Some(n) => self.container.insert_before(&item.node, &n.node),
            None => self.container.append_child(&item.node),
        }
    }

    fn remove(&mut self, item: &SlotEntry) {
        self.container.remove_child(&item.node);
    }

    fn set_scroll_y(&mut self, y: i32) {
        self.container.set_scroll_offset(0, y);
    }
}

#[derive(Default)]
pub struct HistoryState {
    pub row_count: usize,
    scroll: VirtualScroll<SlotEntry>,
    pub open_activity: HashMap<String, bool>,
}

impl HistoryState {
    pub fn following_tail(&self) -> bool {
        self.scroll.stick_to_bottom
    }

    pub fn reset(
        &mut self,
        surface: &Surface,
        container: Option<&Node>,
        agent_id: Option<&str>,
        row_count: usize,
    ) {
        self.row_count = row_count;
        if let Some(box_node) = container {
            let sz = box_node.client_size();
            let mut dom = WitVirtualDom {
                surface,
                container: box_node,
                agent_id,
                open_activity: &self.open_activity,
            };
            self.scroll.reset(row_count, true, &mut dom);
            self.scroll.sync(sz.width, sz.height, &mut dom);
        } else {
            self.scroll.mounted.clear();
            self.scroll.total = row_count;
            self.scroll.stick_to_bottom = true;
            self.scroll.anchor_index = 0;
            self.scroll.anchor_offset = 0;
        }
    }

    pub fn sync_viewport(
        &mut self,
        surface: &Surface,
        container: Option<&Node>,
        agent_id: Option<&str>,
    ) {
        let Some(box_node) = container else {
            return;
        };
        let sz = box_node.client_size();
        let mut dom = WitVirtualDom {
            surface,
            container: box_node,
            agent_id,
            open_activity: &self.open_activity,
        };
        self.scroll.sync(sz.width, sz.height, &mut dom);
    }

    pub fn scroll_by(
        &mut self,
        surface: &Surface,
        container: Option<&Node>,
        agent_id: Option<&str>,
        delta: i32,
    ) {
        let Some(box_node) = container else {
            return;
        };
        let sz = box_node.client_size();
        let mut dom = WitVirtualDom {
            surface,
            container: box_node,
            agent_id,
            open_activity: &self.open_activity,
        };
        self.scroll.scroll_by(delta, sz.width, sz.height, &mut dom);
    }

    pub fn scroll_to_bottom(
        &mut self,
        surface: &Surface,
        container: Option<&Node>,
        agent_id: Option<&str>,
    ) {
        let Some(box_node) = container else {
            return;
        };
        let sz = box_node.client_size();
        let mut dom = WitVirtualDom {
            surface,
            container: box_node,
            agent_id,
            open_activity: &self.open_activity,
        };
        self.scroll.scroll_to_bottom(sz.width, sz.height, &mut dom);
    }

    pub fn apply_step(
        &mut self,
        surface: &Surface,
        container: Option<&Node>,
        agent_id: Option<&str>,
        row_count: usize,
        step: &StepMove,
    ) -> bool {
        match step {
            StepMove::Whole => {
                self.reset(surface, container, agent_id, row_count);
                true
            }
            StepMove::Live => {
                let count_changed = self.row_count != row_count;
                self.row_count = row_count;
                if let Some(box_node) = container {
                    let sz = box_node.client_size();
                    let mut dom = WitVirtualDom {
                        surface,
                        container: box_node,
                        agent_id,
                        open_activity: &self.open_activity,
                    };
                    self.scroll.set_total(row_count, &mut dom);
                    if count_changed {
                        self.scroll.sync(sz.width, sz.height, &mut dom);
                    }
                } else {
                    self.scroll.total = row_count;
                }
                count_changed
            }
            StepMove::Moved { data } => {
                let count_changed = self.row_count != row_count;
                self.row_count = row_count;
                let Some(box_node) = container else {
                    self.scroll.total = row_count;
                    return count_changed;
                };
                let sz = box_node.client_size();
                let mut dom = WitVirtualDom {
                    surface,
                    container: box_node,
                    agent_id,
                    open_activity: &self.open_activity,
                };
                self.scroll.set_total(row_count, &mut dom);

                let mut indices: Vec<usize> =
                    data.changed.iter().copied().chain(data.listing).collect();
                indices.sort_unstable();
                indices.dedup();

                let mut mutated = false;
                for idx in indices {
                    if idx >= row_count || !self.scroll.mounted.contains_key(&idx) {
                        continue;
                    }
                    let Some(fresh) = agent_id.and_then(|id| fetch_prompt_at(id, idx)) else {
                        continue;
                    };
                    if let Some(slot) = self.scroll.mounted.get_mut(&idx)
                        && let Some((part_idx, delta)) =
                            streaming_text_delta(&slot.item.view, &fresh)
                        && let Some(md) = slot.item.md_nodes.get(&part_idx)
                    {
                        md.append_markdown(delta);
                        slot.item.view = fresh;
                        slot.height = slot.item.node.measure(sz.width.max(1)).height.max(1);
                        mutated = true;
                        continue;
                    }
                    let (node, md_nodes) = build_prompt_row(surface, &fresh, &self.open_activity);
                    self.scroll.replace_mounted(
                        idx,
                        SlotEntry {
                            node,
                            view: fresh,
                            md_nodes,
                        },
                        sz.width,
                        &mut dom,
                    );
                    mutated = true;
                }
                if count_changed || mutated {
                    self.scroll.sync(sz.width, sz.height, &mut dom);
                }
                count_changed
            }
        }
    }

    pub fn set_activity_open(
        &mut self,
        surface: &Surface,
        container: Option<&Node>,
        agent_id: Option<&str>,
        key: &str,
        collapsed: bool,
    ) -> bool {
        let open = !collapsed;
        self.open_activity.insert(key.to_string(), open);
        let row_id = key.split(':').next().unwrap_or("");
        let Some(box_node) = container else {
            return true;
        };
        let sz = box_node.client_size();
        let affected: Vec<usize> = self
            .scroll
            .mounted
            .iter()
            .filter(|(_, s)| s.item.view.id == row_id)
            .map(|(&idx, _)| idx)
            .collect();
        let mut dom = WitVirtualDom {
            surface,
            container: box_node,
            agent_id,
            open_activity: &self.open_activity,
        };
        for idx in affected {
            if let Some(slot) = self.scroll.mounted.get(&idx) {
                let view = slot.item.view.clone();
                let (node, md_nodes) = build_prompt_row(surface, &view, &self.open_activity);
                self.scroll.replace_mounted(
                    idx,
                    SlotEntry {
                        node,
                        view,
                        md_nodes,
                    },
                    sz.width,
                    &mut dom,
                );
            }
        }
        self.scroll.sync(sz.width, sz.height, &mut dom);
        true
    }

    pub fn toggle_latest_visible(
        &mut self,
        surface: &Surface,
        container: Option<&Node>,
        agent_id: Option<&str>,
    ) -> bool {
        let keys_rev: Vec<usize> = self.scroll.mounted.keys().copied().rev().collect();
        for idx in keys_rev {
            let key = {
                let Some(slot) = self.scroll.mounted.get(&idx) else {
                    continue;
                };
                let view = &slot.item.view;
                match view.role {
                    PromptRole::Report => Some(format!("{}:report", view.id)),
                    PromptRole::Assistant => view
                        .parts
                        .iter()
                        .enumerate()
                        .rev()
                        .find_map(|(pi, part)| part_key(&view.id, pi, part)),
                    _ => None,
                }
            };
            if let Some(k) = key {
                let next_open = !self.open_activity.get(&k).copied().unwrap_or(false);
                self.open_activity.insert(k, next_open);
                if let Some(box_node) = container
                    && let Some(slot) = self.scroll.mounted.get(&idx)
                {
                    let sz = box_node.client_size();
                    let view = slot.item.view.clone();
                    let (node, md_nodes) = build_prompt_row(surface, &view, &self.open_activity);
                    let mut dom = WitVirtualDom {
                        surface,
                        container: box_node,
                        agent_id,
                        open_activity: &self.open_activity,
                    };
                    self.scroll.replace_mounted(
                        idx,
                        SlotEntry {
                            node,
                            view,
                            md_nodes,
                        },
                        sz.width,
                        &mut dom,
                    );
                    self.scroll.sync(sz.width, sz.height, &mut dom);
                }
                return true;
            }
        }
        false
    }
}

pub fn streaming_text_delta<'a>(
    prev: &PromptView,
    fresh: &'a PromptView,
) -> Option<(usize, &'a str)> {
    if prev.id != fresh.id
        || prev.role != fresh.role
        || prev.status != PromptStatus::Streaming
        || fresh.status != PromptStatus::Streaming
        || prev.parts.len() != fresh.parts.len()
        || fresh.parts.is_empty()
    {
        return None;
    }
    let last = fresh.parts.len() - 1;
    if prev.parts[..last] != fresh.parts[..last] {
        return None;
    }
    if let (ChatPart::Content(old), ChatPart::Content(new)) =
        (&prev.parts[last], &fresh.parts[last])
        && new.text.len() > old.text.len()
        && let Some(delta) = new.text.strip_prefix(&old.text)
    {
        return Some((last, delta));
    }
    None
}

pub(crate) fn fetch_prompt_at(agent_id: &str, index: usize) -> Option<PromptView> {
    let payload = json!({
        "op": "prompt_at",
        "agent_id": agent_id,
        "index": index,
    });
    ui::rpc_json::<_, Option<PromptView>>(CLIENT_BUNDLE, CLIENT_MODULE, &payload)
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ContentPart;

    fn assistant_streaming(id: &str, text: &str) -> PromptView {
        PromptView {
            id: id.into(),
            role: PromptRole::Assistant,
            status: PromptStatus::Streaming,
            sender: None,
            images: vec![],
            parts: vec![ChatPart::Content(ContentPart { text: text.into() })],
        }
    }

    #[test]
    fn streaming_delta_detects_suffix_growth_and_rejects_structural_change() {
        let r0 = assistant_streaming("a0", "Hello");
        let r0_next = assistant_streaming("a0", "Hello world");
        assert_eq!(streaming_text_delta(&r0, &r0_next), Some((0, " world")));

        let mut changed = r0_next;
        changed.status = PromptStatus::Complete;
        assert_eq!(streaming_text_delta(&r0, &changed), None);
    }
}
