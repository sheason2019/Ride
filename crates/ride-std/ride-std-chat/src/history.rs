//! Viewport-scoped lazy history state backed directly by WIT `VirtualList` and `Node::append_markdown`.

use std::collections::HashMap;

use serde_json::json;

use crate::model::{
    CLIENT_BUNDLE, CLIENT_MODULE, ChatPart, PromptRole, PromptStatus, PromptView, StepMove,
};
use crate::ride::ratatui::dom::{Node, Surface};
use crate::row_render::{build_prompt_row, part_key};
use crate::ui;

const TAIL_PREFETCH: u32 = 16;

struct SlotEntry {
    view: PromptView,
    md_nodes: HashMap<usize, Node>,
}

#[derive(Default)]
pub struct HistoryState {
    pub row_count: usize,
    slots: HashMap<u32, SlotEntry>,
    visible_range: (u32, u32),
    pub open_activity: HashMap<String, bool>,
    pub following_tail: bool,
}

impl HistoryState {
    pub fn reset(
        &mut self,
        surface: &Surface,
        vlist: Option<&Node>,
        agent_id: Option<&str>,
        row_count: usize,
    ) {
        if let Some(list) = vlist {
            let keys: Vec<u32> = self.slots.keys().copied().collect();
            for idx in keys {
                list.remove_virtual_slot(idx);
            }
        }
        self.slots.clear();
        self.row_count = row_count;
        self.following_tail = true;
        let total = row_count as u32;
        let start = total.saturating_sub(TAIL_PREFETCH);
        self.visible_range = (start, total);
        let Some(list) = vlist else {
            return;
        };
        for idx in start..total {
            if let Some(view) = agent_id.and_then(|id| fetch_prompt_at(id, idx as usize)) {
                let (node, md_nodes) = build_prompt_row(surface, &view, &self.open_activity);
                list.set_virtual_slot(idx, &node);
                self.slots.insert(idx, SlotEntry { view, md_nodes });
            }
        }
        list.scroll_to_bottom();
    }

    pub fn sync_viewport(
        &mut self,
        surface: &Surface,
        vlist: Option<&Node>,
        agent_id: Option<&str>,
        start: u32,
        end: u32,
        total: u32,
    ) {
        self.row_count = total as usize;
        self.visible_range = (start, end);
        self.following_tail = total == 0 || end >= total;

        let stale: Vec<u32> = self
            .slots
            .keys()
            .copied()
            .filter(|&k| k < start || k >= end)
            .collect();
        for idx in stale {
            self.slots.remove(&idx);
            if let Some(list) = vlist {
                list.remove_virtual_slot(idx);
            }
        }

        let Some(list) = vlist else {
            return;
        };
        for idx in start..end {
            if !self.slots.contains_key(&idx)
                && let Some(view) = agent_id.and_then(|id| fetch_prompt_at(id, idx as usize))
            {
                let (node, md_nodes) = build_prompt_row(surface, &view, &self.open_activity);
                list.set_virtual_slot(idx, &node);
                self.slots.insert(idx, SlotEntry { view, md_nodes });
            }
        }
    }

    pub fn apply_step(
        &mut self,
        surface: &Surface,
        vlist: Option<&Node>,
        agent_id: Option<&str>,
        row_count: usize,
        step: &StepMove,
    ) -> bool {
        match step {
            StepMove::Whole => {
                self.reset(surface, vlist, agent_id, row_count);
                true
            }
            StepMove::Live => {
                let count_changed = self.row_count != row_count;
                self.row_count = row_count;
                count_changed
            }
            StepMove::Moved { data } => {
                let count_changed = self.row_count != row_count;
                self.row_count = row_count;

                let oob: Vec<u32> = self
                    .slots
                    .keys()
                    .copied()
                    .filter(|&k| (k as usize) >= row_count)
                    .collect();
                for idx in oob {
                    self.slots.remove(&idx);
                    if let Some(list) = vlist {
                        list.remove_virtual_slot(idx);
                    }
                }

                if let Some(list) = vlist {
                    let mut indices: Vec<u32> = data
                        .changed
                        .iter()
                        .copied()
                        .chain(data.listing)
                        .map(|i| i as u32)
                        .collect();
                    indices.sort_unstable();
                    indices.dedup();

                    let (vis_start, mut vis_end) = self.visible_range;
                    if self.following_tail {
                        vis_end = row_count as u32;
                    }

                    for idx in indices {
                        if (idx as usize) >= row_count || idx < vis_start || idx >= vis_end {
                            continue;
                        }
                        let Some(fresh) = agent_id.and_then(|id| fetch_prompt_at(id, idx as usize))
                        else {
                            continue;
                        };
                        if let Some(entry) = self.slots.get_mut(&idx)
                            && let Some((part_idx, delta)) =
                                streaming_text_delta(&entry.view, &fresh)
                            && let Some(md) = entry.md_nodes.get(&part_idx)
                        {
                            md.append_markdown(delta);
                            entry.view = fresh;
                            continue;
                        }
                        let (node, md_nodes) =
                            build_prompt_row(surface, &fresh, &self.open_activity);
                        list.set_virtual_slot(idx, &node);
                        self.slots.insert(
                            idx,
                            SlotEntry {
                                view: fresh,
                                md_nodes,
                            },
                        );
                    }
                    if count_changed && self.following_tail {
                        list.scroll_to_bottom();
                    }
                }
                count_changed
            }
        }
    }

    pub fn set_activity_open(
        &mut self,
        surface: &Surface,
        vlist: Option<&Node>,
        key: &str,
        collapsed: bool,
    ) -> bool {
        let open = !collapsed;
        self.open_activity.insert(key.to_string(), open);
        let row_id = key.split(':').next().unwrap_or("");
        let Some(list) = vlist else {
            return true;
        };
        let affected: Vec<u32> = self
            .slots
            .iter()
            .filter(|(_, e)| e.view.id == row_id)
            .map(|(&idx, _)| idx)
            .collect();
        for idx in affected {
            if let Some(entry) = self.slots.get_mut(&idx) {
                let (node, md_nodes) = build_prompt_row(surface, &entry.view, &self.open_activity);
                list.set_virtual_slot(idx, &node);
                entry.md_nodes = md_nodes;
            }
        }
        true
    }

    pub fn toggle_latest_visible(&mut self, surface: &Surface, vlist: Option<&Node>) -> bool {
        let mut keys_rev: Vec<u32> = self.slots.keys().copied().collect();
        keys_rev.sort_by_key(|a| std::cmp::Reverse(*a));
        for idx in keys_rev {
            let key = {
                let Some(entry) = self.slots.get(&idx) else {
                    continue;
                };
                let view = &entry.view;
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
                if let (Some(list), Some(entry)) = (vlist, self.slots.get_mut(&idx)) {
                    let (node, md_nodes) =
                        build_prompt_row(surface, &entry.view, &self.open_activity);
                    list.set_virtual_slot(idx, &node);
                    entry.md_nodes = md_nodes;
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
