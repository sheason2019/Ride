//! Viewport-scoped lazy history state backed by Guest [`VirtualScroll`] and `Node::append_markdown`.

use std::collections::HashMap;

use serde_json::json;

use crate::model::{CLIENT_TARGET, ChatPart, ConversationMove, PromptStatus, PromptView};
use crate::ride::ratatui::dom::{Node, Surface};
use crate::row_render::{build_prompt_row, part_key};
use crate::ui;
use crate::virtual_list::{VirtualDom, VirtualScroll};

const MAX_FILL_ROUNDS: usize = 6;

struct SlotEntry {
    node: Node,
    view: PromptView,
    md_nodes: HashMap<usize, Node>,
}

struct WitVirtualDom<'a> {
    surface: &'a Surface,
    container: &'a Node,
    row_cache: &'a HashMap<usize, PromptView>,
    open_activity: &'a HashMap<String, bool>,
    missing: Vec<usize>,
}

impl VirtualDom<SlotEntry> for WitVirtualDom<'_> {
    fn mount_item(&mut self, idx: usize) -> Option<SlotEntry> {
        let Some(view) = self.row_cache.get(&idx).cloned() else {
            self.missing.push(idx);
            return None;
        };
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
    row_cache: HashMap<usize, PromptView>,
    pub open_activity: HashMap<String, bool>,
}

impl HistoryState {
    pub fn following_tail(&self) -> bool {
        self.scroll.stick_to_bottom
    }

    async fn sync_and_fill(&mut self, surface: &Surface, container: &Node, agent_id: Option<&str>) {
        let sz = container.client_size();
        for _ in 0..MAX_FILL_ROUNDS {
            let mut dom = WitVirtualDom {
                surface,
                container,
                row_cache: &self.row_cache,
                open_activity: &self.open_activity,
                missing: Vec::new(),
            };
            self.scroll.sync(sz.width, sz.height, &mut dom);
            let mut missing = dom.missing;
            missing.sort_unstable();
            missing.dedup();
            if missing.is_empty() {
                break;
            }
            let Some(id) = agent_id else { break };
            let mut fetched = false;
            for idx in missing {
                if let Some(view) = fetch_prompt_at(id, idx).await {
                    self.row_cache.insert(idx, view);
                    fetched = true;
                }
            }
            if !fetched {
                break;
            }
        }
    }

    pub async fn reset(
        &mut self,
        surface: &Surface,
        container: Option<&Node>,
        agent_id: Option<&str>,
        row_count: usize,
    ) {
        self.row_count = row_count;
        self.row_cache.clear();
        if let Some(box_node) = container {
            {
                let mut dom = WitVirtualDom {
                    surface,
                    container: box_node,
                    row_cache: &self.row_cache,
                    open_activity: &self.open_activity,
                    missing: Vec::new(),
                };
                self.scroll.reset(row_count, true, &mut dom);
            }
            self.sync_and_fill(surface, box_node, agent_id).await;
        } else {
            self.scroll.mounted.clear();
            self.scroll.total = row_count;
            self.scroll.stick_to_bottom = true;
            self.scroll.anchor_index = 0;
            self.scroll.anchor_offset = 0;
        }
    }

    pub async fn sync_viewport(
        &mut self,
        surface: &Surface,
        container: Option<&Node>,
        agent_id: Option<&str>,
    ) {
        let Some(box_node) = container else {
            return;
        };
        self.sync_and_fill(surface, box_node, agent_id).await;
    }

    pub async fn scroll_by(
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
        {
            let mut dom = WitVirtualDom {
                surface,
                container: box_node,
                row_cache: &self.row_cache,
                open_activity: &self.open_activity,
                missing: Vec::new(),
            };
            self.scroll.scroll_by(delta, sz.width, sz.height, &mut dom);
        }
        self.sync_and_fill(surface, box_node, agent_id).await;
    }

    pub async fn scroll_to_bottom(
        &mut self,
        surface: &Surface,
        container: Option<&Node>,
        agent_id: Option<&str>,
    ) {
        let Some(box_node) = container else {
            return;
        };
        let sz = box_node.client_size();
        {
            let mut dom = WitVirtualDom {
                surface,
                container: box_node,
                row_cache: &self.row_cache,
                open_activity: &self.open_activity,
                missing: Vec::new(),
            };
            self.scroll.scroll_to_bottom(sz.width, sz.height, &mut dom);
        }
        self.sync_and_fill(surface, box_node, agent_id).await;
    }

    pub async fn apply_step(
        &mut self,
        surface: &Surface,
        container: Option<&Node>,
        agent_id: Option<&str>,
        row_count: usize,
        step: &ConversationMove,
    ) -> bool {
        match step {
            ConversationMove::Whole => {
                self.reset(surface, container, agent_id, row_count).await;
                true
            }
            ConversationMove::Live => {
                let count_changed = self.row_count != row_count;
                self.row_count = row_count;
                if let Some(box_node) = container {
                    {
                        let mut dom = WitVirtualDom {
                            surface,
                            container: box_node,
                            row_cache: &self.row_cache,
                            open_activity: &self.open_activity,
                            missing: Vec::new(),
                        };
                        self.scroll.set_total(row_count, &mut dom);
                    }
                    if count_changed {
                        self.sync_and_fill(surface, box_node, agent_id).await;
                    }
                } else {
                    self.scroll.total = row_count;
                }
                count_changed
            }
            ConversationMove::Rows(data) => {
                let count_changed = self.row_count != row_count;
                self.row_count = row_count;
                let Some(box_node) = container else {
                    self.scroll.total = row_count;
                    return count_changed;
                };
                let sz = box_node.client_size();
                {
                    let mut dom = WitVirtualDom {
                        surface,
                        container: box_node,
                        row_cache: &self.row_cache,
                        open_activity: &self.open_activity,
                        missing: Vec::new(),
                    };
                    self.scroll.set_total(row_count, &mut dom);
                }

                let mut indices: Vec<usize> = data
                    .changed
                    .iter()
                    .copied()
                    .chain(data.listing)
                    .map(|n| n as usize)
                    .collect();
                indices.sort_unstable();
                indices.dedup();

                let mut refreshed = Vec::new();
                if let Some(id) = agent_id {
                    for idx in indices {
                        if idx >= row_count {
                            continue;
                        }
                        self.row_cache.remove(&idx);
                        if self.scroll.mounted.contains_key(&idx)
                            && let Some(fresh) = fetch_prompt_at(id, idx).await
                        {
                            self.row_cache.insert(idx, fresh.clone());
                            refreshed.push((idx, fresh));
                        }
                    }
                }

                let mut mutated = false;
                {
                    let mut dom = WitVirtualDom {
                        surface,
                        container: box_node,
                        row_cache: &self.row_cache,
                        open_activity: &self.open_activity,
                        missing: Vec::new(),
                    };
                    for (idx, fresh) in refreshed {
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
                        let (node, md_nodes) =
                            build_prompt_row(surface, &fresh, &self.open_activity);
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
                }
                if count_changed || mutated {
                    self.sync_and_fill(surface, box_node, agent_id).await;
                }
                count_changed
            }
        }
    }

    pub async fn set_activity_open(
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
        {
            let mut dom = WitVirtualDom {
                surface,
                container: box_node,
                row_cache: &self.row_cache,
                open_activity: &self.open_activity,
                missing: Vec::new(),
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
        }
        self.sync_and_fill(surface, box_node, agent_id).await;
        true
    }

    pub async fn toggle_latest_visible(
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
                view.parts
                    .iter()
                    .enumerate()
                    .rev()
                    .find_map(|(pi, part)| part_key(&view.id, pi, part))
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
                    {
                        let mut dom = WitVirtualDom {
                            surface,
                            container: box_node,
                            row_cache: &self.row_cache,
                            open_activity: &self.open_activity,
                            missing: Vec::new(),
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
                    }
                    self.sync_and_fill(surface, box_node, agent_id).await;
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

pub(crate) async fn fetch_prompt_at(agent_id: &str, index: usize) -> Option<PromptView> {
    let payload = json!({
        "op": "prompt_at",
        "agent_id": agent_id,
        "index": index,
    });
    ui::rpc_json::<_, Option<PromptView>>(CLIENT_TARGET, &payload)
        .await
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ContentPart, PromptRole};

    fn assistant_streaming(id: &str, text: &str) -> PromptView {
        PromptView {
            id: id.into(),
            role: PromptRole::Assistant,
            status: PromptStatus::Streaming,
            badges: vec![],
            images: vec![],
            parts: vec![ChatPart::Content(ContentPart {
                text: text.into(),
                image_sizes: vec![],
            })],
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
