//! The row cache a live conversation replica reads, and the one call that
//! goes to `ride_std.wasm` for a row nothing cached: what the watch task
//! keeps fresh and what a frame reads.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use crate::client::block_on_here;
use crate::std_bindings::{ChatAction, ChatContext, ChatOutput, PromptQuery};
use crate::view::{ChatPart, PromptStatus, PromptView, ToolStatus};
use ride_kernel::Bus;
use ride_kernel::wasm::wasm_executor;

/// Non-blocking result of reading one projected row from a replica.
#[derive(Debug, Clone, PartialEq)]
pub enum PromptLoad {
    /// Cached row (or `None` if the row was absorbed into a previous turn).
    Ready(Option<PromptView>),
    /// Cache miss: an asynchronous fetch is in flight and will notify
    /// `KernelClient::prompt_ready` when cached.
    Pending,
}

/// The per-agent row caches a live replica reads, shared with the watch task.
pub(crate) type PromptCaches = Arc<Mutex<HashMap<String, Arc<Mutex<PromptCache>>>>>;

/// Rows this client already projected, by their document index: a scroll or
/// a frame reads them from memory, and the stream invalidates only what moved.
#[derive(Default)]
pub(crate) struct PromptCache {
    pub(crate) doc_id: Option<u64>,
    /// Outer: cached or not. Inner: the row, or an absorbed tool result.
    slots: Vec<Option<Option<PromptView>>>,
    /// Rows this cache holds that a running turn can still move.
    live: BTreeSet<usize>,
    /// Rows whose non-blocking fetch is already in flight.
    in_flight: BTreeSet<(u64, usize)>,
}

impl PromptCache {
    pub(crate) fn get(&self, doc_id: u64, index: usize) -> Option<Option<PromptView>> {
        if self.doc_id != Some(doc_id) {
            return None;
        }
        self.slots.get(index).cloned().flatten()
    }

    /// Forgets one row: a row watch said its body moved before the stream
    /// carried the new snapshot.
    pub(crate) fn evict(&mut self, index: usize) {
        if let Some(slot) = self.slots.get_mut(index) {
            *slot = None;
        }
        self.live.remove(&index);
    }

    pub(crate) fn put(&mut self, doc_id: u64, index: usize, view: Option<PromptView>) {
        if self.doc_id != Some(doc_id) {
            self.doc_id = Some(doc_id);
            self.slots.clear();
            self.live.clear();
            self.in_flight.clear();
        }
        if self.slots.len() <= index {
            self.slots.resize(index + 1, None);
        }
        match &view {
            Some(view) if !settled(view) => {
                self.live.insert(index);
            }
            _ => {
                self.live.remove(&index);
            }
        }
        self.slots[index] = Some(view);
    }

    /// Keeps settled history and forgets the rows a stream can still move:
    /// the tail, and any row still writing or with a call running.
    pub(crate) fn invalidate(&mut self, doc_id: u64, row_count: usize) {
        if self.doc_id != Some(doc_id) || self.slots.len() > row_count {
            self.doc_id = Some(doc_id);
            self.slots = vec![None; row_count];
            self.live.clear();
            self.in_flight.clear();
            return;
        }
        // A growing conversation appends at the tail: the old last row may
        // have just absorbed a tool result, and every row after it is new.
        let previous = self.slots.len();
        self.slots.resize(row_count, None);
        let from = if row_count > previous {
            previous.saturating_sub(1)
        } else {
            row_count.saturating_sub(1)
        };
        for slot in &mut self.slots[from.min(row_count)..] {
            *slot = None;
        }
        for index in std::mem::take(&mut self.live) {
            if index < row_count {
                self.slots[index] = None;
            }
        }
    }
}

/// Whether a row is done moving: not being written, and no call of it runs.
pub(crate) fn settled(view: &PromptView) -> bool {
    view.status != PromptStatus::Streaming
        && view
            .parts
            .iter()
            .all(|part| !matches!(part, ChatPart::Tool(tool) if tool.status == ToolStatus::Running))
}

pub(crate) fn fetch_prompt(bus: &Bus, agent_id: &str, index: usize) -> Option<PromptView> {
    block_on_here(fetch_prompt_async(bus, agent_id, index))
}

/// The row at `index` for `agent_id`, from `cache` when it already holds it
/// and from the wasm module once otherwise — the one read path both a live
/// replica and a bare client take.
///
/// `doc_id` names the document the caller is drawing: a replica carries its
/// own, because a swap puts a fresh document in the shared cache while the
/// old one is still on screen. `None` means "whatever document this cache is
/// on", which is what a client asking outside a replica knows.
pub(crate) fn read_prompt(
    bus: &Bus,
    cache: &Arc<Mutex<PromptCache>>,
    doc_id: Option<u64>,
    agent_id: &str,
    index: usize,
) -> Option<PromptView> {
    // One look at the cache, which answers both questions: which document
    // this read is drawing, and whether the row is already there.
    let (document, cached) = {
        let cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        let document = doc_id.or(cache.doc_id);
        (
            document,
            document.and_then(|doc_id| cache.get(doc_id, index)),
        )
    };
    if let Some(cached) = cached {
        return cached;
    }
    let view = fetch_prompt(bus, agent_id, index);
    if let Some(doc_id) = document {
        cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(doc_id, index, view.clone());
    }
    view
}

/// The non-blocking counterpart of `read_prompt`: a cached row comes back at
/// once, and a miss schedules the fetch on the wasm executor and wakes the
/// caller through `ready` once the row is cached.
pub(crate) fn try_read_prompt(
    bus: &Bus,
    cache: &Arc<Mutex<PromptCache>>,
    ready: &tokio::sync::watch::Sender<u64>,
    doc_id: u64,
    agent_id: &str,
    index: usize,
) -> PromptLoad {
    let should_spawn = {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = guard.get(doc_id, index) {
            return PromptLoad::Ready(hit);
        }
        guard.in_flight.insert((doc_id, index))
    };
    if should_spawn {
        let bus = bus.clone();
        let cache = cache.clone();
        let ready = ready.clone();
        let agent_id = agent_id.to_string();
        drop(wasm_executor().spawn(async move {
            let view = fetch_prompt_async(&bus, &agent_id, index).await;
            {
                let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                guard.in_flight.remove(&(doc_id, index));
                // A new document may have taken this cache while the fetch was
                // away: do not let the old answer land in its slots.
                if guard.doc_id == Some(doc_id) || guard.doc_id.is_none() {
                    guard.put(doc_id, index, view);
                }
            }
            ready.send_modify(|n| *n = n.wrapping_add(1));
        }));
    }
    PromptLoad::Pending
}

/// The row at `index`, asked of `ride_std.wasm` asynchronously: what the
/// watch task awaits, and what a blocking caller wraps in `block_on_here`.
pub(crate) async fn fetch_prompt_async(
    bus: &Bus,
    agent_id: &str,
    index: usize,
) -> Option<PromptView> {
    let ctx = ChatContext {
        state: Vec::new(),
        action: ChatAction::PromptAt(PromptQuery {
            agent_id: agent_id.to_string(),
            index: index as u64,
        }),
        output: None,
    };
    let context = bus
        .slice_call::<_, ChatContext>(ride_std_core::channels::CLIENT_CHAT, &ctx)
        .await
        .ok()?;
    match context.output {
        Some(ChatOutput::Prompt(prompt)) => prompt,
        _ => None,
    }
}
