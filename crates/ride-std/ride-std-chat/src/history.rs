//! Viewport-scoped lazy history state backed by Guest [`VirtualScroll`] and `Node::append_markdown`.

use std::collections::HashMap;

use serde_json::json;

use crate::model::{ChatPart, ConversationMove, PromptStatus, PromptView};
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::host;
use crate::ride::ratatui::types::LogLevel;
use crate::row_render::{build_prompt_row, part_key};
use crate::ui;
use crate::virtual_list::{MountResult, VirtualDom, VirtualScroll};

const MAX_FILL_ROUNDS: usize = 12;

struct SlotEntry {
    node: Node,
    view: PromptView,
    md_nodes: HashMap<usize, Node>,
}

struct WitVirtualDom<'a> {
    surface: &'a Surface,
    container: &'a Node,
    row_cache: &'a HashMap<usize, Option<PromptView>>,
    open_activity: &'a HashMap<String, bool>,
    missing: Vec<usize>,
}

impl<'a> WitVirtualDom<'a> {
    fn new(
        surface: &'a Surface,
        container: &'a Node,
        row_cache: &'a HashMap<usize, Option<PromptView>>,
        open_activity: &'a HashMap<String, bool>,
    ) -> Self {
        Self {
            surface,
            container,
            row_cache,
            open_activity,
            missing: Vec::new(),
        }
    }
}

impl VirtualDom<SlotEntry> for WitVirtualDom<'_> {
    fn mount_item(&mut self, idx: usize) -> MountResult<SlotEntry> {
        let Some(cached) = self.row_cache.get(&idx) else {
            self.missing.push(idx);
            return MountResult::Missing;
        };
        let Some(view) = cached.as_ref().cloned() else {
            return MountResult::Skipped;
        };
        let (node, md_nodes) = build_prompt_row(self.surface, &view, self.open_activity);
        MountResult::Mounted(SlotEntry {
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

pub struct HistoryState {
    pub row_count: usize,
    scroll: VirtualScroll<SlotEntry>,
    row_cache: HashMap<usize, Option<PromptView>>,
    pub open_activity: HashMap<String, bool>,
}

impl Default for HistoryState {
    fn default() -> Self {
        Self {
            row_count: 0,
            scroll: VirtualScroll {
                bottom_pad: 1,
                ..Default::default()
            },
            row_cache: HashMap::new(),
            open_activity: HashMap::new(),
        }
    }
}

impl HistoryState {
    pub fn invalidate_dom(&mut self) {
        self.scroll.mounted.clear();
        self.scroll.last_vp = (0, 0);
    }

    fn replace_row(
        &mut self,
        surface: &Surface,
        container: &Node,
        width: u16,
        idx: usize,
        view: PromptView,
    ) {
        let (node, md_nodes) = build_prompt_row(surface, &view, &self.open_activity);
        let mut dom = WitVirtualDom::new(surface, container, &self.row_cache, &self.open_activity);
        self.scroll.replace_mounted(
            idx,
            SlotEntry {
                node,
                view,
                md_nodes,
            },
            width,
            &mut dom,
        );
    }

    async fn sync_and_fill(&mut self, surface: &Surface, container: &Node, agent_id: Option<&str>) {
        let sz = container.client_size();
        for _ in 0..MAX_FILL_ROUNDS {
            let mut dom =
                WitVirtualDom::new(surface, container, &self.row_cache, &self.open_activity);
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
                let res = fetch_prompt_at(id, idx).await;
                if let Err(err) = &res {
                    host::log(
                        LogLevel::Warn,
                        &format!("prompt_at({idx}) failed during fill: {err}"),
                    );
                }
                if cache_fetch_result(&mut self.row_cache, idx, res) {
                    fetched = true;
                }
            }
            if !fetched {
                break;
            }
        }
        let mounted_range = self
            .scroll
            .mounted
            .keys()
            .next()
            .zip(self.scroll.mounted.keys().next_back())
            .map(|(&lo, &hi)| (lo, hi));
        prune_row_cache(&mut self.row_cache, mounted_range, self.row_count);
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
            let mut dom =
                WitVirtualDom::new(surface, box_node, &self.row_cache, &self.open_activity);
            self.scroll.reset(row_count, true, &mut dom);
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
        self.scroll.queue_scroll(delta);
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
            let mut dom =
                WitVirtualDom::new(surface, box_node, &self.row_cache, &self.open_activity);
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
                        let mut dom = WitVirtualDom::new(
                            surface,
                            box_node,
                            &self.row_cache,
                            &self.open_activity,
                        );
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
                    let mut dom =
                        WitVirtualDom::new(surface, box_node, &self.row_cache, &self.open_activity);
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
                        if self.scroll.mounted.contains_key(&idx) {
                            match fetch_prompt_at(id, idx).await {
                                Ok(fresh) => {
                                    let maybe_view = fresh.clone();
                                    self.row_cache.insert(idx, fresh);
                                    if let Some(view) = maybe_view {
                                        refreshed.push((idx, view));
                                    }
                                }
                                Err(err) => {
                                    host::log(
                                        LogLevel::Warn,
                                        &format!("prompt_at({idx}) failed during refresh: {err}"),
                                    );
                                }
                            }
                        }
                    }
                }

                let mut mutated = false;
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
                    self.replace_row(surface, box_node, sz.width, idx, fresh);
                    mutated = true;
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
        for idx in affected {
            if let Some(view) = self.scroll.mounted.get(&idx).map(|s| s.item.view.clone()) {
                self.replace_row(surface, box_node, sz.width, idx, view);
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
                    && let Some(view) = self.scroll.mounted.get(&idx).map(|s| s.item.view.clone())
                {
                    let sz = box_node.client_size();
                    self.replace_row(surface, box_node, sz.width, idx, view);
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

fn prune_row_cache(
    cache: &mut HashMap<usize, Option<PromptView>>,
    mounted_range: Option<(usize, usize)>,
    row_count: usize,
) {
    if let Some((min_idx, max_idx)) = mounted_range {
        let lo = min_idx.saturating_sub(64);
        let hi = max_idx.saturating_add(64);
        let tail = row_count.saturating_sub(16);
        cache.retain(|&idx, _| (idx >= lo && idx <= hi) || idx >= tail);
    }
}

fn cache_fetch_result(
    cache: &mut HashMap<usize, Option<PromptView>>,
    idx: usize,
    res: Result<Option<PromptView>, String>,
) -> bool {
    match res {
        Ok(view) => {
            cache.insert(idx, view);
            true
        }
        Err(_) => false,
    }
}

pub(crate) async fn fetch_prompt_at(
    agent_id: &str,
    index: usize,
) -> Result<Option<PromptView>, String> {
    let payload = json!({
        "op": "prompt_at",
        "agent_id": agent_id,
        "index": index,
    });
    ui::rpc_json::<_, Option<PromptView>>(&payload).await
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

    #[test]
    fn failed_fetch_is_not_cached_and_prune_keeps_mounted_window_and_tail() {
        let mut cache: HashMap<usize, Option<PromptView>> = HashMap::new();
        assert!(!cache_fetch_result(&mut cache, 10, Err("timeout".into())));
        assert!(!cache.contains_key(&10));
        assert!(cache_fetch_result(&mut cache, 11, Ok(None)));
        assert_eq!(cache.get(&11), Some(&None));

        cache.insert(0, None);
        cache.insert(100, Some(assistant_streaming("a100", "hi")));
        cache.insert(190, None);
        prune_row_cache(&mut cache, Some((100, 120)), 200);
        assert!(!cache.contains_key(&0));
        assert!(!cache.contains_key(&11));
        assert!(cache.contains_key(&100));
        assert!(cache.contains_key(&190));
    }
}
