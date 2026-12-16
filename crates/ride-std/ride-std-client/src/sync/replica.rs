//! Peer-side replica cache & in-memory write-behind document state.

use super::sqlite::{PeerDb, ReplicaMeta};
use super::{
    MovedEvent, PatchData, PersistEvent, PersistStatus, Record, RowMove, SnapshotData, State,
    is_visible_row,
};
use crate::network::sleep;
use crate::protocol::wire::Failure;
use crate::ride::std_agent::events::AgentEvent;
use crate::ride::std_provider::types::{
    ContentBlock, Prompt, PromptDelta, Role, ToolResult, ToolResultBlock, Usage,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

const CLIENT_FLUSH_WINDOW: Duration = Duration::from_secs(3);
const CLIENT_FLUSH_CAP: Duration = Duration::from_secs(30);
const CLIENT_MAX_WAIT: Duration = Duration::from_secs(15);
const MAX_NAMED_MOVES: usize = 1024;

static ROOT: LazyLock<RwLock<Option<PathBuf>>> = LazyLock::new(|| RwLock::new(None));
static REPLICAS: LazyLock<RwLock<HashMap<String, Arc<HeldReplica>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
static SELECTED: LazyLock<RwLock<Option<String>>> = LazyLock::new(|| RwLock::new(None));

pub(crate) fn init_root(root: &str) -> Result<(), Failure> {
    let path = Path::new(root.trim());
    if !path.is_absolute()
        || path
            .components()
            .any(|p| matches!(p, std::path::Component::ParentDir))
    {
        return Err(Failure::new(
            "invalid_request",
            format!("cache root must be an absolute path, got `{root}`"),
        ));
    }
    std::fs::create_dir_all(path)
        .map_err(|err| Failure::new("io", format!("{}: {err}", path.display())))?;
    *ROOT.write().unwrap_or_else(|e| e.into_inner()) = Some(path.to_path_buf());
    REPLICAS.write().unwrap_or_else(|e| e.into_inner()).clear();
    *SELECTED.write().unwrap_or_else(|e| e.into_inner()) = None;
    Ok(())
}

fn db_file_for(agent_id: &str) -> Result<PathBuf, Failure> {
    let mut parts = Path::new(agent_id).components();
    if !matches!(parts.next(), Some(std::path::Component::Normal(_))) || parts.next().is_some() {
        return Err(Failure::new(
            "invalid_request",
            format!("`{agent_id}` is not a valid agent id"),
        ));
    }
    let root = ROOT
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| Failure::new("uninitialized", "client cache has no root yet"))?;
    Ok(root
        .join(agent_id)
        .join("conversation")
        .join("conversation.db"))
}

pub(crate) fn get_held(agent_id: &str) -> Result<Arc<HeldReplica>, Failure> {
    REPLICAS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(agent_id)
        .cloned()
        .ok_or_else(|| Failure::new("unopened", format!("agent `{agent_id}` is not open")))
}

pub(crate) fn ensure_open(agent_id: &str) -> Result<Arc<HeldReplica>, Failure> {
    if let Some(held) = REPLICAS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(agent_id)
        .cloned()
    {
        return Ok(held);
    }
    let path = db_file_for(agent_id)?;
    let held = Arc::new(HeldReplica::open(&path)?);
    let mut map = REPLICAS.write().unwrap_or_else(|e| e.into_inner());
    Ok(map.entry(agent_id.to_string()).or_insert(held).clone())
}

pub(crate) fn select(agent_id: &str) -> Result<(), Failure> {
    *SELECTED.write().unwrap_or_else(|e| e.into_inner()) = Some(agent_id.to_string());
    let held = ensure_open(agent_id)?;
    if version_of(agent_id).is_some() {
        announce_whole(agent_id, &held);
    }
    super::stream::open(agent_id);
    Ok(())
}

pub(crate) fn unselect() {
    *SELECTED.write().unwrap_or_else(|e| e.into_inner()) = None;
    super::stream::close();
}

pub(crate) fn forget(agent_id: &str) {
    REPLICAS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .remove(agent_id);
    if let Ok(db_path) = db_file_for(agent_id)
        && let Some(conv_dir) = db_path.parent()
    {
        let _ = std::fs::remove_dir_all(conv_dir);
    }
}

pub(crate) async fn flush_all() {
    let all: Vec<Arc<HeldReplica>> = REPLICAS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();
    for doc in all {
        doc.flush().await;
    }
}

pub(crate) fn version_of(agent_id: &str) -> Option<(String, u64)> {
    let held = get_held(agent_id).ok()?;
    let state = held.inner.lock().unwrap_or_else(|e| e.into_inner());
    (state.meta.seq > 0 && !state.meta.epoch.is_empty())
        .then(|| (state.meta.epoch.clone(), state.meta.seq))
}

pub(crate) fn note_ready(agent_id: &str, epoch: String, seq: u64) {
    if let Ok(held) = get_held(agent_id) {
        let mut state = held.inner.lock().unwrap_or_else(|e| e.into_inner());
        if state.meta.epoch != epoch || state.meta.seq < seq {
            state.meta.epoch = epoch;
            state.meta.seq = seq;
            state.dirty_meta = true;
            held.mark_dirty();
        }
    }
}

pub(crate) fn apply_snapshot(agent_id: &str, data: SnapshotData) -> Result<(), Failure> {
    let held = ensure_open(agent_id)?;
    let mv = {
        let mut state = held.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.replace_snapshot(data)
    };
    held.mark_dirty();
    announce_move(agent_id, &held, mv);
    Ok(())
}

pub(crate) fn apply_patch(agent_id: &str, patch: PatchData) -> Result<(), Failure> {
    let held = ensure_open(agent_id)?;
    let mv = {
        let mut state = held.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.apply_patch(patch)
    };
    held.mark_dirty();
    announce_move(agent_id, &held, mv);
    Ok(())
}

pub(crate) fn apply_page(
    agent_id: &str,
    epoch: &str,
    records: Vec<(usize, Record)>,
) -> Result<(), Failure> {
    let held = ensure_open(agent_id)?;
    let mv = {
        let mut state = held.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.apply_page(epoch, records)
    };
    if let Some(mv) = mv {
        held.mark_dirty();
        announce_move(agent_id, &held, mv);
    }
    Ok(())
}

pub(crate) fn apply_event(agent_id: &str, seq: u64, event: &AgentEvent) -> Result<(), Failure> {
    let held = ensure_open(agent_id)?;
    let mv = {
        let mut state = held.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.apply_event(seq, event)
    };
    if let Some(mv) = mv {
        held.mark_dirty();
        announce_move(agent_id, &held, mv);
    }
    Ok(())
}

pub(crate) fn failed(agent_id: &str, failure: Failure) {
    if SELECTED
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_deref()
        == Some(agent_id)
    {
        crate::client::daemon_client::on_persist_event(PersistEvent::SyncFailed(
            super::SyncFailedEvent {
                agent_id: agent_id.to_string(),
                failure,
            },
        ));
    }
}

fn announce_move(agent_id: &str, held: &HeldReplica, mv: RowMove) {
    if SELECTED
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_deref()
        != Some(agent_id)
    {
        return;
    }
    let (len, live_stamp) = held.read_summary();
    let ev = match mv {
        RowMove::Whole => MovedEvent {
            agent_id: agent_id.to_string(),
            whole: true,
            listing: Some(len as u64),
            changed: Vec::new(),
            live_stamp,
        },
        RowMove::Rows { listing, changed } => MovedEvent {
            agent_id: agent_id.to_string(),
            whole: false,
            listing: listing.map(|n| n as u64),
            changed: changed.into_iter().map(|n| n as u64).collect(),
            live_stamp,
        },
    };
    crate::client::daemon_client::on_persist_event(PersistEvent::Moved(ev));
}

fn announce_whole(agent_id: &str, held: &HeldReplica) {
    announce_move(agent_id, held, RowMove::Whole);
}

enum FlushSignal {
    Dirty,
    Sync(tokio::sync::oneshot::Sender<()>),
}

pub(crate) struct HeldReplica {
    inner: Arc<Mutex<ReplicaState>>,
    flusher: Option<UnboundedSender<FlushSignal>>,
}

impl HeldReplica {
    fn open(path: &Path) -> Result<Self, Failure> {
        let db = PeerDb::open_path(path).map_err(|e| Failure::new("corrupt", e))?;
        let meta = db.read_meta().map_err(|e| Failure::new("corrupt", e))?;
        let inner = Arc::new(Mutex::new(ReplicaState {
            db,
            meta,
            dirty_meta: false,
            dirty_rows: BTreeMap::new(),
            dirty_truncate: None,
            pending_replace_all: false,
        }));
        let flusher = spawn_flusher(Arc::clone(&inner));
        Ok(Self {
            inner,
            flusher: Some(flusher),
        })
    }

    fn mark_dirty(&self) {
        if let Some(tx) = &self.flusher {
            let _ = tx.send(FlushSignal::Dirty);
        }
    }

    async fn flush(&self) {
        if let Some(tx) = &self.flusher {
            let (done, rx) = tokio::sync::oneshot::channel();
            if tx.send(FlushSignal::Sync(done)).is_ok() {
                let _ = rx.await;
            }
        } else {
            let _ = self.inner.lock().unwrap_or_else(|e| e.into_inner()).flush();
        }
    }

    pub(crate) fn doc_id(&self) -> u64 {
        Arc::as_ptr(&self.inner) as usize as u64
    }

    fn read_summary(&self) -> (usize, String) {
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (st.row_count(), st.live_stamp())
    }

    pub(crate) fn row_slice(&self, index: usize) -> (Option<Record>, Vec<Record>, u64) {
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (st.record_at(index), st.results_of(index), st.meta.row_count)
    }

    pub(crate) fn snapshot_meta(
        &self,
    ) -> (
        u64,
        u64,
        Vec<super::InboxEntry>,
        Option<PersistStatus>,
        String,
    ) {
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (
            self.doc_id(),
            st.meta.row_count,
            st.meta.inbox.clone(),
            st.meta.state.clone(),
            st.live_stamp(),
        )
    }
}

fn spawn_flusher(store: Arc<Mutex<ReplicaState>>) -> UnboundedSender<FlushSignal> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        let mut dirty = false;
        let mut written: Option<Instant> = None;
        let mut opened: Option<Instant> = None;
        let mut syncs: Vec<tokio::sync::oneshot::Sender<()>> = Vec::new();
        let mut last_cost = Duration::ZERO;
        loop {
            let window = CLIENT_FLUSH_WINDOW.max((last_cost * 4).min(CLIENT_FLUSH_CAP));
            let due = (dirty && syncs.is_empty()).then(|| {
                let mut at = written.map_or_else(Instant::now, |w| w + window);
                if let Some(first) = opened {
                    at = at.min(first + CLIENT_MAX_WAIT);
                }
                at
            });
            let flush_now = tokio::select! {
                msg = rx.recv() => match msg {
                    Some(first) => {
                        for m in std::iter::once(first)
                            .chain(std::iter::from_fn(|| rx.try_recv().ok()))
                        {
                            match m {
                                FlushSignal::Dirty => dirty = true,
                                FlushSignal::Sync(done) => syncs.push(done),
                            }
                        }
                        if dirty {
                            opened.get_or_insert(Instant::now());
                        }
                        !syncs.is_empty()
                    }
                    None => break,
                },
                _ = async {
                    let wait = due
                        .unwrap_or_else(Instant::now)
                        .saturating_duration_since(Instant::now());
                    sleep(wait).await;
                }, if due.is_some() => true,
            };
            if !flush_now {
                continue;
            }
            if dirty {
                dirty = false;
                let started = Instant::now();
                let res = store.lock().unwrap_or_else(|e| e.into_inner()).flush();
                match res {
                    Ok(()) => {
                        last_cost = started.elapsed();
                        written = Some(Instant::now());
                    }
                    Err(err) => {
                        eprintln!("warning: peer replica write failed: {err}");
                        dirty = true;
                    }
                }
                opened = None;
            }
            for done in syncs.drain(..) {
                let _ = done.send(());
            }
        }
    }));
    tx
}

pub(crate) struct ReplicaState {
    db: PeerDb,
    pub(crate) meta: ReplicaMeta,
    dirty_meta: bool,
    dirty_rows: BTreeMap<u64, Record>,
    dirty_truncate: Option<u64>,
    pending_replace_all: bool,
}

impl ReplicaState {
    fn flush(&mut self) -> Result<(), String> {
        self.db.commit_delta(
            self.pending_replace_all,
            self.dirty_truncate,
            &self.dirty_rows,
            self.dirty_meta.then_some(&self.meta),
        )?;
        self.pending_replace_all = false;
        self.dirty_truncate = None;
        self.dirty_rows.clear();
        self.dirty_meta = false;
        Ok(())
    }

    pub(crate) fn row_count(&self) -> usize {
        usize::try_from(self.meta.row_count).unwrap_or(0)
    }

    fn visible_in_db(&self, idx: u64) -> bool {
        !self.pending_replace_all && self.dirty_truncate.is_none_or(|t| idx < t)
    }

    pub(crate) fn record_at(&self, at: usize) -> Option<Record> {
        let idx = u64::try_from(at).ok()?;
        if idx >= self.meta.row_count {
            return None;
        }
        if let Some(rec) = self.dirty_rows.get(&idx) {
            return Some(rec.clone());
        }
        self.visible_in_db(idx)
            .then(|| self.db.get_row(idx))
            .flatten()
    }

    fn place_of(&self, id: &str) -> Option<usize> {
        if let Some((&idx, _)) = self.dirty_rows.iter().rev().find(|(_, r)| r.id == id) {
            return usize::try_from(idx).ok();
        }
        if self.pending_replace_all {
            return None;
        }
        self.db
            .index_of(id)
            .filter(|&idx| {
                self.dirty_truncate.is_none_or(|t| idx < t) && !self.dirty_rows.contains_key(&idx)
            })
            .and_then(|idx| usize::try_from(idx).ok())
    }

    fn owner_row(&self, at: usize) -> usize {
        let Ok(at_u64) = u64::try_from(at) else {
            return at;
        };
        if self.record_at(at).is_some_and(|r| is_visible_row(&r)) {
            return at;
        }
        let dirty_vis = self
            .dirty_rows
            .range(..=at_u64)
            .rev()
            .find(|(_, r)| is_visible_row(r))
            .map(|(&idx, _)| idx);
        let db_vis = if !self.pending_replace_all {
            let cap = self
                .dirty_truncate
                .map_or(at_u64, |t| at_u64.min(t.saturating_sub(1)));
            self.db
                .visible_owner(cap)
                .filter(|idx| !self.dirty_rows.contains_key(idx))
        } else {
            None
        };
        dirty_vis
            .into_iter()
            .chain(db_vis)
            .max()
            .and_then(|idx| usize::try_from(idx).ok())
            .unwrap_or(at)
    }

    pub(crate) fn results_of(&self, at: usize) -> Vec<Record> {
        if !self.record_at(at).is_some_and(|r| is_visible_row(&r)) {
            return Vec::new();
        }
        let at_u64 = at as u64;
        if self.dirty_rows.is_empty() && self.visible_in_db(at_u64 + 1) {
            return self.db.attached_results(at_u64);
        }
        let mut out = Vec::new();
        for idx in (at + 1)..self.row_count() {
            let Some(rec) = self.record_at(idx) else {
                break;
            };
            if is_visible_row(&rec) {
                break;
            }
            out.push(rec);
        }
        out
    }

    fn live_stamp(&self) -> String {
        use std::fmt::Write as _;
        let mut stamp = String::new();
        let _ = write!(
            stamp,
            "{}|{}|{}",
            self.meta.inbox.len(),
            self.meta.row_count,
            self.meta.state.as_ref().map_or("", PersistStatus::label)
        );
        stamp
    }

    pub(crate) fn replace_snapshot(&mut self, data: SnapshotData) -> RowMove {
        self.meta.epoch = data.epoch;
        self.meta.seq = data.seq;
        self.meta.row_count = data.row_count;
        self.meta.inbox = data.inbox;
        self.meta.state = data.state;
        self.meta.spent = data.spent;
        self.dirty_meta = true;
        self.dirty_rows.clear();
        self.dirty_truncate = None;
        self.pending_replace_all = true;
        for (idx, rec) in data.records {
            self.dirty_rows.insert(idx as u64, rec);
        }
        RowMove::Whole
    }

    pub(crate) fn apply_patch(&mut self, patch: PatchData) -> RowMove {
        let was_empty = self.meta.seq == 0 && self.meta.row_count == 0;
        let prev_len = self.row_count();
        self.meta.epoch = patch.epoch;
        self.meta.seq = patch.seq;
        self.meta.row_count = patch.len as u64;
        self.meta.inbox = patch.inbox;
        self.meta.state = patch.state;
        self.dirty_meta = true;
        if patch.len < prev_len {
            let cut = patch.len as u64;
            self.dirty_truncate = Some(self.dirty_truncate.map_or(cut, |held| held.min(cut)));
            self.dirty_rows.retain(|&idx, _| idx < cut);
        }
        let mut changed = BTreeSet::new();
        for (at, rec) in patch.records {
            if at < patch.len {
                self.dirty_rows.insert(at as u64, rec);
                if !was_empty {
                    changed.insert(self.owner_row(at));
                    changed.insert(at);
                }
            }
        }
        if was_empty || changed.len() > MAX_NAMED_MOVES {
            RowMove::Whole
        } else {
            RowMove::Rows {
                listing: (self.row_count() != prev_len).then_some(self.row_count()),
                changed: changed.into_iter().collect(),
            }
        }
    }

    pub(crate) fn apply_page(
        &mut self,
        epoch: &str,
        records: Vec<(usize, Record)>,
    ) -> Option<RowMove> {
        if self.meta.epoch.is_empty() || epoch != self.meta.epoch || records.is_empty() {
            return None;
        }
        let mut changed = BTreeSet::new();
        let row_count = self.row_count();
        for (at, rec) in records {
            if at >= row_count {
                continue;
            }
            self.dirty_rows.insert(at as u64, rec);
            changed.insert(self.owner_row(at));
            changed.insert(at);
        }
        if changed.is_empty() {
            return None;
        }
        if changed.len() > MAX_NAMED_MOVES {
            Some(RowMove::Whole)
        } else {
            Some(RowMove::Rows {
                listing: None,
                changed: changed.into_iter().collect(),
            })
        }
    }

    fn append_row(&mut self, entry: Record) -> RowMove {
        let at_u64 = self.meta.row_count;
        let at = usize::try_from(at_u64).unwrap_or(0);
        self.meta.row_count = at_u64 + 1;
        self.dirty_meta = true;
        self.dirty_rows.insert(at_u64, entry);
        let owner = self.owner_row(at);
        let changed = if owner < at {
            vec![owner, at]
        } else {
            vec![at]
        };
        RowMove::Rows {
            listing: Some(self.row_count()),
            changed,
        }
    }

    fn find_writing_row(&self, is_tool: bool, call_id: Option<&str>) -> Option<(u64, Record)> {
        let pred = |r: &Record| {
            r.state == State::Writing
                && if is_tool {
                    matches!(
                        r.prompt.content.first(),
                        Some(ContentBlock::ToolResult(tr)) if Some(tr.tool_use_id.as_str()) == call_id
                    )
                } else {
                    is_visible_row(r)
                }
        };
        if let Some((&idx, rec)) = self.dirty_rows.iter().rev().find(|(_, r)| pred(r)) {
            return Some((idx, rec.clone()));
        }
        if self.pending_replace_all {
            return None;
        }
        let start = self.meta.row_count.saturating_sub(32);
        let end = self
            .dirty_truncate
            .map_or(self.meta.row_count, |t| t.min(self.meta.row_count));
        for idx in (start..end).rev() {
            if self.dirty_rows.contains_key(&idx) {
                continue;
            }
            if let Some(rec) = self.db.get_row(idx)
                && pred(&rec)
            {
                return Some((idx, rec));
            }
        }
        None
    }

    pub(crate) fn apply_event(&mut self, seq: u64, event: &AgentEvent) -> Option<RowMove> {
        let mv = match event {
            AgentEvent::UserPrompt(ev) => self.on_user_prompt(ev),
            AgentEvent::AssistantStarted(ev) => self.append_row(make_rec(
                ev.id.clone(),
                ev.created_at.clone(),
                Prompt {
                    role: Role::Assistant,
                    content: Vec::new(),
                    extra_json: None,
                },
                State::Writing,
                None,
            )),
            AgentEvent::DraftDelta(ev) => self.on_draft_delta(&ev.delta)?,
            AgentEvent::ThinkingMarked(ev) => {
                self.on_thinking_marked(ev.started_at.as_deref(), ev.ended_at.as_deref())?
            }
            AgentEvent::AssistantFinished(ev) => self.on_assistant_finished(ev)?,
            AgentEvent::ToolStarted(ev) => self.on_tool_started(ev),
            AgentEvent::ToolOutput(ev) => self.on_tool_output(&ev.call_id, &ev.chunk)?,
            AgentEvent::ToolFinished(ev) => self.on_tool_finished(ev)?,
            AgentEvent::Compacted(ev) => self.on_compacted(ev),
            AgentEvent::NoticeAppended(ev) => self.on_notice(ev),
            AgentEvent::RecordCut(ev) => self.on_record_cut(ev)?,
            AgentEvent::OwedToolResults(ev) => self.append_row(make_rec(
                ev.id.clone(),
                ev.created_at.clone(),
                Prompt {
                    role: Role::ToolResult,
                    content: ev
                        .results
                        .iter()
                        .cloned()
                        .map(ContentBlock::ToolResult)
                        .collect(),
                    extra_json: None,
                },
                State::Done,
                None,
            )),
            AgentEvent::RecoveryPrompted(ev) => self.append_row(make_rec(
                ev.id.clone(),
                ev.created_at.clone(),
                Prompt {
                    role: Role::User,
                    content: vec![ContentBlock::Text(ev.text.clone())],
                    extra_json: None,
                },
                State::Done,
                None,
            )),
            AgentEvent::StatusChanged(ev) => self.on_status_changed(&ev.status)?,
            AgentEvent::InboxQueued(ev) => {
                self.meta.inbox.push(ev.entry.clone());
                self.dirty_meta = true;
                RowMove::Rows {
                    listing: None,
                    changed: Vec::new(),
                }
            }
            AgentEvent::InboxRemoved(ev) => {
                let pos = self.meta.inbox.iter().position(|e| e.id == ev.id)?;
                self.meta.inbox.remove(pos);
                self.dirty_meta = true;
                RowMove::Rows {
                    listing: None,
                    changed: Vec::new(),
                }
            }
            AgentEvent::AgentCreated(_)
            | AgentEvent::AgentDeleted(_)
            | AgentEvent::TurnDetached(_) => return None,
        };
        if seq > self.meta.seq {
            self.meta.seq = seq;
            self.dirty_meta = true;
        }
        Some(mv)
    }

    fn on_user_prompt(&mut self, ev: &crate::ride::std_agent::events::UserPromptEvent) -> RowMove {
        if let Some(inbox_id) = &ev.inbox_id {
            self.meta.inbox.retain(|e| e.id != *inbox_id);
        }
        self.meta.state = Some(PersistStatus::Answering);
        self.dirty_meta = true;
        self.append_row(make_rec(
            ev.id.clone(),
            ev.created_at.clone(),
            ev.prompt.clone(),
            State::Done,
            None,
        ))
    }

    fn on_draft_delta(&mut self, delta: &PromptDelta) -> Option<RowMove> {
        let (idx, mut rec) = self.find_writing_row(false, None)?;
        apply_delta(&mut rec.prompt.content, delta)?;
        self.dirty_rows.insert(idx, rec);
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(idx as usize)],
        })
    }

    fn on_thinking_marked(
        &mut self,
        started_at: Option<&str>,
        ended_at: Option<&str>,
    ) -> Option<RowMove> {
        let (idx, mut rec) = self.find_writing_row(false, None)?;
        if let Some(at) = started_at {
            rec.thinking_started_at = Some(at.to_string());
        }
        if let Some(at) = ended_at {
            rec.thinking_ended_at = Some(at.to_string());
        }
        self.dirty_rows.insert(idx, rec);
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(idx as usize)],
        })
    }

    fn on_assistant_finished(
        &mut self,
        ev: &crate::ride::std_agent::events::AssistantFinishedEvent,
    ) -> Option<RowMove> {
        let at = self.place_of(&ev.id)?;
        let mut rec = self.record_at(at)?;
        rec.prompt.content = ev.content.clone();
        rec.state = State::Done;
        if let Some(usage) = ev.usage {
            rec.input_tokens = usage.input_tokens;
            rec.output_tokens = usage.output_tokens;
            rec.cache_read_tokens = usage.cache_read_tokens;
            rec.cache_write_tokens = usage.cache_write_tokens;
        }
        if ev.thinking_started_at.is_some() {
            rec.thinking_started_at = ev.thinking_started_at.clone();
        }
        if ev.thinking_ended_at.is_some() {
            rec.thinking_ended_at = ev.thinking_ended_at.clone();
        }
        self.dirty_rows.insert(at as u64, rec);
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(at)],
        })
    }

    fn on_tool_started(
        &mut self,
        ev: &crate::ride::std_agent::events::ToolStartedEvent,
    ) -> RowMove {
        self.append_row(make_rec(
            ev.id.clone(),
            ev.created_at.clone(),
            Prompt {
                role: Role::ToolResult,
                content: vec![ContentBlock::ToolResult(ToolResult {
                    tool_use_id: ev.call_id.clone(),
                    name: ev.name.clone(),
                    content: Vec::new(),
                    is_error: false,
                    started_at: Some(ev.created_at.clone()),
                    ended_at: None,
                })],
                extra_json: None,
            },
            State::Writing,
            None,
        ))
    }

    fn on_tool_output(&mut self, call_id: &str, chunk: &str) -> Option<RowMove> {
        if chunk.is_empty() {
            return None;
        }
        let (idx, mut rec) = self.find_writing_row(true, Some(call_id))?;
        let Some(ContentBlock::ToolResult(tr)) = rec.prompt.content.first_mut() else {
            return None;
        };
        match tr.content.last_mut() {
            Some(ToolResultBlock::Text(text)) => text.push_str(chunk),
            _ => tr.content.push(ToolResultBlock::Text(chunk.to_string())),
        }
        self.dirty_rows.insert(idx, rec);
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(idx as usize)],
        })
    }

    fn on_tool_finished(
        &mut self,
        ev: &crate::ride::std_agent::events::ToolFinishedEvent,
    ) -> Option<RowMove> {
        let at = self.place_of(&ev.id)?;
        let mut rec = self.record_at(at)?;
        let started_at = match rec.prompt.content.first() {
            Some(ContentBlock::ToolResult(kept)) => kept.started_at.clone(),
            _ => Some(rec.created_at.clone()),
        };
        rec.prompt.content = vec![ContentBlock::ToolResult(ToolResult {
            tool_use_id: ev.call_id.clone(),
            name: ev.name.clone(),
            content: ev.content.clone(),
            is_error: ev.is_error,
            started_at,
            ended_at: Some(ev.ended_at.clone()),
        })];
        rec.state = State::Done;
        self.dirty_rows.insert(at as u64, rec);
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(at)],
        })
    }

    fn on_compacted(&mut self, ev: &crate::ride::std_agent::events::CompactedEvent) -> RowMove {
        let mut extra = Map::new();
        extra.insert("kind".into(), Value::String("compaction".into()));
        if let Some(id) = &ev.kept_from {
            extra.insert("kept_from".into(), Value::String(id.clone()));
        }
        self.append_row(make_rec(
            ev.id.clone(),
            ev.created_at.clone(),
            Prompt {
                role: Role::User,
                content: ev.content.clone(),
                extra_json: Some(Value::Object(extra).to_string()),
            },
            State::Done,
            ev.usage,
        ))
    }

    fn on_notice(&mut self, ev: &crate::ride::std_agent::events::NoticeAppendedEvent) -> RowMove {
        let extra = serde_json::json!({ "kind": "notice", "notice": ev.kind });
        let content = ev
            .message
            .clone()
            .into_iter()
            .map(ContentBlock::Text)
            .collect();
        self.append_row(make_rec(
            ev.id.clone(),
            ev.created_at.clone(),
            Prompt {
                role: Role::System,
                content,
                extra_json: Some(extra.to_string()),
            },
            State::Done,
            None,
        ))
    }

    fn on_record_cut(
        &mut self,
        ev: &crate::ride::std_agent::events::RecordCutEvent,
    ) -> Option<RowMove> {
        let at = self.place_of(&ev.id)?;
        let mut rec = self.record_at(at)?;
        if let Some(content) = &ev.content {
            rec.prompt.content = content.clone();
        }
        if rec.thinking_started_at.is_some() && rec.thinking_ended_at.is_none() {
            rec.thinking_ended_at = Some(ev.ended_at.clone());
        }
        rec.state = State::Cut;
        self.dirty_rows.insert(at as u64, rec);
        Some(RowMove::Rows {
            listing: None,
            changed: vec![self.owner_row(at)],
        })
    }

    fn on_status_changed(&mut self, status: &PersistStatus) -> Option<RowMove> {
        let next = match status {
            PersistStatus::Failed(_) => PersistStatus::Interrupted,
            other => other.clone(),
        };
        if self.meta.state.as_ref() == Some(&next) {
            return None;
        }
        self.meta.state = Some(next);
        self.dirty_meta = true;
        Some(RowMove::Rows {
            listing: None,
            changed: Vec::new(),
        })
    }
}

fn make_rec(
    id: String,
    created_at: String,
    prompt: Prompt,
    state: State,
    usage: Option<Usage>,
) -> Record {
    Record {
        id,
        parent_id: None,
        created_at,
        prompt,
        input_tokens: usage.and_then(|u| u.input_tokens),
        output_tokens: usage.and_then(|u| u.output_tokens),
        cache_read_tokens: usage.and_then(|u| u.cache_read_tokens),
        cache_write_tokens: usage.and_then(|u| u.cache_write_tokens),
        state,
        thinking_started_at: None,
        thinking_ended_at: None,
    }
}

fn apply_delta(blocks: &mut Vec<ContentBlock>, delta: &PromptDelta) -> Option<()> {
    match delta {
        PromptDelta::Text(more) => match blocks.last_mut() {
            Some(ContentBlock::Text(t)) => t.push_str(more),
            _ => blocks.push(ContentBlock::Text(more.clone())),
        },
        PromptDelta::Thinking(more) => match blocks.last_mut() {
            Some(ContentBlock::Thinking(held)) => {
                held.text.push_str(&more.text);
                if more.signature.is_some() {
                    held.signature = more.signature.clone();
                }
            }
            _ => blocks.push(ContentBlock::Thinking(more.clone())),
        },
        PromptDelta::ToolCallStop(call) => blocks.push(ContentBlock::ToolCall(call.clone())),
        PromptDelta::ToolCallStart(_) | PromptDelta::Usage(_) | PromptDelta::Finish(_) => {
            return None;
        }
    }
    Some(())
}
