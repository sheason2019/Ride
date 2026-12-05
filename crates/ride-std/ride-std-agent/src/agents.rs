//! The agents one ride holds: one flat `agents/<id>/` directory each, its row
//! in `agent.json`, its conversation beside it, and each one's
//! [`AgentRuntime`].

use crate::config::Settings;
use crate::media::Media;
use crate::record::{AgentRecord, AgentView, Status};
use crate::ride::std_persist::types::InboxEntry;
use crate::ride::std_provider::types::ContentBlock;
use crate::store::{AGENT, Store, StoreError};
use crate::turn::{AgentRuntime, Ending};
use crate::turn::{last_answer, wait_for_item};
use crate::types_ext::Extra;
use chrono::{DateTime, Utc};
use std::sync::{Arc, Weak};
use tokio::sync::{Mutex, broadcast};

const CHANGES: usize = 1024;

/// Every agent this instance holds open, and the store their rows live in.
pub struct Agents {
    store: Store,
    media: Media,
    settings: Arc<Settings>,
    changes: broadcast::Sender<String>,
    runtimes: Mutex<std::collections::HashMap<String, Arc<AgentRuntime>>>,
    openings: Mutex<std::collections::HashMap<String, Arc<Mutex<()>>>>,
    me: Weak<Agents>,
}

impl Agents {
    pub fn new(store: Store, settings: Arc<Settings>) -> Arc<Self> {
        let media = Media::new(store.clone());
        Arc::new_cyclic(|me| Self {
            store,
            media,
            settings,
            changes: broadcast::channel(CHANGES).0,
            runtimes: Mutex::new(std::collections::HashMap::new()),
            openings: Mutex::new(std::collections::HashMap::new()),
            me: me.clone(),
        })
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn media(&self) -> &Media {
        &self.media
    }

    pub fn settings(&self) -> &Arc<Settings> {
        &self.settings
    }

    pub fn changes(&self) -> &broadcast::Sender<String> {
        &self.changes
    }

    /// Agent `id`, made on its first use, going on from the conversation it
    /// keeps.
    pub async fn agent(&self, id: &str) -> Result<Arc<AgentRuntime>, StoreError> {
        self.agent_open(id, !crate::lifecycle::is_reopening()).await
    }

    /// Agent `id` for a reader: a stream or a listing reads the conversation,
    /// it does not own the run. During a lifecycle rebuild the busy state stays
    /// exactly as it is — the run belongs to the retiring instance — but on a
    /// fresh boot nobody owns it, so a reader that opens first says what a
    /// writer would: nobody is answering this.
    pub async fn agent_open(
        &self,
        id: &str,
        settle: bool,
    ) -> Result<Arc<AgentRuntime>, StoreError> {
        if let Some(runtime) = self.runtimes.lock().await.get(id) {
            return Ok(runtime.clone());
        }
        // The open runs without the map held, one opener at a time: whoever
        // waits finds it made, and no other agent waits on this one's
        // conversation.
        let _one = self.one_at_a_time(id).await;
        if let Some(runtime) = self.runtimes.lock().await.get(id) {
            return Ok(runtime.clone());
        }
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("agents: opening agent {id} settle={settle}");
        }
        let runtime = AgentRuntime::open(crate::turn::OpenArgs {
            id: id.to_string(),
            store: self.store.clone(),
            media: self.media.clone(),
            settings: self.settings.clone(),
            changes: self.changes.clone(),
            agents: self.me.clone(),
            settle,
        })
        .await?;
        let runtime = Arc::new(runtime);
        self.runtimes
            .lock()
            .await
            .insert(id.to_string(), runtime.clone());
        // An agent that just opened is one the pass that takes conversations
        // in has to watch: what a client wrote before its runtime stood — the
        // daemon restarting over a document, a first message to a cold agent —
        // is waiting in its inbox, and no subscription could have heard a write
        // older than itself.
        let _ = self.changes.send(id.to_string());
        Ok(runtime)
    }

    /// The agent's own turn: held while a runtime of `id` is opened or taken
    /// out, so each is made once though the map of them is not held across the
    /// work.
    async fn one_at_a_time(&self, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let gate = {
            let mut openings = self.openings.lock().await;
            openings.entry(id.to_string()).or_default().clone()
        };
        gate.lock_owned().await
    }

    /// The agents a runtime is already open for, in no order: what a pass over
    /// them reads without opening anything.
    pub async fn opened(&self) -> Vec<Arc<AgentRuntime>> {
        self.runtimes.lock().await.values().cloned().collect()
    }

    /// Agent `id` if a runtime of it already stands: what the persistence
    /// module's events are answered with. An agent nobody opened is not opened
    /// here — its conversation has no run to settle and no queue to hand a turn
    /// to, and waking it would spend a snapshot for nothing.
    pub async fn opened_agent(&self, id: &str) -> Option<Arc<AgentRuntime>> {
        self.runtimes.lock().await.get(id).cloned()
    }

    pub async fn record(&self, id: &str) -> Result<AgentRecord, StoreError> {
        let home = self
            .store
            .agent_home(id)
            .ok_or_else(|| StoreError::UnknownAgent { id: id.to_string() })?;
        crate::store::record_at(&self.store, &home).await
    }

    /// Every agent, in the order they were created.
    pub async fn rows(&self) -> Result<Vec<AgentRecord>, StoreError> {
        self.store.agent_rows().await
    }

    /// The row of the agent named `name`, if there is one.
    pub async fn named(&self, name: &str) -> Result<Option<AgentRecord>, StoreError> {
        Ok(self.rows().await?.into_iter().find(|row| row.name == name))
    }

    /// A new agent, with the name and model a caller asked for. An empty name
    /// is generated, and a generated one that is taken is tried again.
    pub async fn create(&self, ask: CreateAgent<'_>) -> Result<AgentRecord, StoreError> {
        // A model is resolved against the provider table, and a swap's
        // replacement holds none until it asks: the first request fetches them.
        crate::lifecycle::ensure_providers().await;
        let model = ask
            .model
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .map(str::to_string)
            .or_else(|| {
                self.settings
                    .providers()
                    .default_model()
                    .map(str::to_string)
            });
        let name = ask.name.trim();
        if !name.is_empty() {
            return self.insert(name, model.as_deref(), &ask).await;
        }
        for _ in 0..8 {
            let generated = format!("agent-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            match self.insert(&generated, model.as_deref(), &ask).await {
                Ok(record) => return Ok(record),
                Err(StoreError::AgentNameTaken { .. }) => continue,
                Err(err) => return Err(err),
            }
        }
        Err(StoreError::AgentNameTaken {
            name: "agent".into(),
        })
    }

    async fn insert(
        &self,
        name: &str,
        model: Option<&str>,
        ask: &CreateAgent<'_>,
    ) -> Result<AgentRecord, StoreError> {
        self.settings.check_model(model)?;
        let effort = self.settings.check_effort(model, ask.effort)?;
        let _naming = self.store.naming().await;
        if self.named(name).await?.is_some() {
            return Err(StoreError::AgentNameTaken {
                name: name.to_string(),
            });
        }
        let record = crate::store::new_record(
            name,
            model.map(str::to_string),
            effort.map(|effort| crate::config::effort_name(effort).to_string()),
            ask.parent_id.map(str::to_string),
            ask.media_owner.map(str::to_string),
            ask.subagent,
        );
        let home = self.store.agent(&record.id);
        self.store.write(&home.join(AGENT), &record).await?;
        let _ = self.changes.send(record.id.clone());
        Ok(record)
    }

    /// Deletes one agent: its run stopped, its document released, its directory
    /// gone. Which sub-agents went with it is the workspace's to decide — this
    /// answers only the id it was handed.
    pub async fn delete(&self, id: &str) -> Result<(), StoreError> {
        let home = self
            .store
            .agent_home(id)
            .ok_or_else(|| StoreError::UnknownAgent { id: id.to_string() })?;
        // One at a time per agent: a delete and an open of the same agent take
        // turns, so nothing is made again for a directory on its way out.
        let _held = self.one_at_a_time(id).await;
        let removed = {
            let mut runtimes = self.runtimes.lock().await;
            runtimes.remove(id)
        };
        // The document is released with the runtime, before its directory goes:
        // a writer still holding the file the delete removes is how a deleted
        // agent's snapshot grows back. A cold agent's document is closed too, so
        // a copy a stream left open here does not outlive the row.
        match &removed {
            Some(runtime) => {
                runtime.stop(false).await;
                runtime.history().close().await;
            }
            None => crate::persist::close_agent_home(&home).await,
        }
        self.store.remove_dir(&home).await?;
        let _ = self.changes.send(id.to_string());
        drop(_held);
        if let Ok(mut openings) = self.openings.try_lock() {
            openings.remove(id);
        }
        Ok(())
    }

    /// Deletes `id` and every descendant hanging off it (leaves first, `id`
    /// last), returning all deleted ids.
    pub async fn delete_subtree(&self, id: &str) -> Result<Vec<String>, StoreError> {
        let rows = self.rows().await?;
        let mut by_parent: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for row in rows {
            if let Some(parent) = row.parent_id {
                by_parent.entry(parent).or_default().push(row.id);
            }
        }
        let mut taken = Vec::new();
        let mut seen = std::collections::HashSet::from([id.to_string()]);
        let mut frontier = vec![id.to_string()];
        while let Some(parent) = frontier.pop() {
            if let Some(children) = by_parent.get(&parent) {
                for child in children {
                    if seen.insert(child.clone()) {
                        taken.push(child.clone());
                        frontier.push(child.clone());
                    }
                }
            }
        }
        taken.reverse();
        taken.push(id.to_string());
        for member in &taken {
            match self.delete(member).await {
                Err(StoreError::UnknownAgent { .. }) => continue,
                Err(err) => return Err(err),
                Ok(()) => {}
            }
        }
        Ok(taken)
    }

    /// What one agent looks like to a listing: its live runtime's answer when
    /// one stands, its row's own summary otherwise. `open` says whether a cold
    /// agent may be opened to answer — a listing never does, a screen asking
    /// for one agent does.
    ///
    /// An agent that *is* open is never answered from its row: a listing's
    /// screens would draw a running turn as idle, and a sub-agent that is
    /// working would be filtered out of the list it belongs in.
    pub async fn view(&self, id: &str, open: bool) -> Result<AgentView, StoreError> {
        if let Some(runtime) = self.opened_agent(id).await {
            return runtime.view().await;
        }
        if open {
            return self.agent(id).await?.view().await;
        }
        self.cold_view(id).await
    }

    /// The view of an agent nobody holds open: its row's own summary, and the
    /// status it is not running under.
    pub async fn cold_view(&self, id: &str) -> Result<AgentView, StoreError> {
        Ok(cold_view_of(self.record(id).await?))
    }

    /// Every agent, cold or open, in creation order. A cold agent's snapshot is
    /// never opened to answer this, and each row is read once.
    pub async fn views(&self) -> Result<Vec<AgentView>, StoreError> {
        let opened: std::collections::HashMap<String, Arc<AgentRuntime>> = self
            .runtimes
            .lock()
            .await
            .iter()
            .map(|(id, runtime)| (id.clone(), runtime.clone()))
            .collect();
        let rows = self.rows().await?;
        let mut views = Vec::with_capacity(rows.len());
        for row in rows {
            let view = if let Some(runtime) = opened.get(&row.id) {
                runtime.view().await?
            } else {
                cold_view_of(row)
            };
            views.push(view);
        }
        Ok(views)
    }

    /// Stops and releases every runtime, waiting out the turns still running,
    /// and returns the ids whose turns were still in flight and had to be
    /// detached for the successor to resume.
    pub async fn retire(&self) -> Vec<String> {
        let runtimes: Vec<Arc<AgentRuntime>> = self.opened().await;
        for runtime in &runtimes {
            runtime.history().persisted().await;
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(55);
        loop {
            let busy = runtimes.iter().any(|runtime| runtime.is_running());
            if !busy || std::time::Instant::now() >= deadline {
                break;
            }
            crate::network::sleep(std::time::Duration::from_millis(100)).await;
        }
        let detached: Vec<String> = runtimes
            .iter()
            .filter(|runtime| runtime.is_running())
            .map(|runtime| runtime.id().to_string())
            .collect();
        // Detach before stopping so in-flight turns exit as `Detached` instead
        // of settling `Interrupted`.
        crate::cancel::detach_all();
        for runtime in &runtimes {
            runtime.stop(true).await;
        }
        // The documents stay open: a hot swap's successor reads the same
        // conversations, and every client's `agent-events` stream is reading
        // them through the persistence module. Only a delete closes one.
        detached
    }

    /// Posts a turn to `id` and answers the queued item's id.
    ///
    /// `watch_sink` is where the turn's ending goes, when the caller waits for
    /// it. The subscription is taken *before* the turn is queued, in the same
    /// call: a turn that ends at once would otherwise finish before a separate
    /// `watch_finish` could subscribe, and the caller would wait forever.
    pub(crate) async fn post(
        &self,
        id: &str,
        content: Vec<ContentBlock>,
        mut extra: Extra,
        notification: bool,
        watch_sink: Option<&str>,
    ) -> Result<uuid::Uuid, StoreError> {
        let decoded = check_images(&content).map_err(|usage| StoreError::Usage { usage })?;
        let agent = self.agent(id).await?;
        // An image a caller pasted inline is written under the owner's media
        // first, so the document names bytes rather than carrying them: a
        // snapshot every client copies must not hold a screenshot.
        let content = self.media.externalize_decoded(id, content, decoded).await;
        if !notification {
            crate::turn::media::normalize_ingest_extra(
                &mut extra,
                crate::turn::media::now_rfc3339(),
            );
        }
        // Subscribed before the turn is queued, whenever the caller waits for
        // the ending.
        let watching = match watch_sink {
            Some(sink) => Some((agent.watch().await?, sink.to_string())),
            None => None,
        };
        let item_id = if notification {
            agent.notify(content, extra).await?
        } else {
            agent.send(content, extra).await?
        };
        if let Some((updates, sink)) = watching {
            let agent_id = id.to_string();
            let item_id = item_id.clone();
            drop(wit_bindgen::rt::async_support::spawn_local(async move {
                report_finish(&agent_id, &item_id, &sink, updates, agent).await;
            }));
        }
        item_id
            .parse()
            .map_err(|_| StoreError::Bus("the delivery returned no item id".into()))
    }

    pub(crate) async fn interrupt(&self, id: &str) -> Result<(), StoreError> {
        let agent = self.agent(id).await?;
        agent.interrupt().await;
        Ok(())
    }

    pub(crate) async fn compact(&self, id: &str) -> Result<(), StoreError> {
        let agent = self.agent(id).await?;
        agent.compact();
        Ok(())
    }

    pub(crate) async fn withdraw(&self, id: &str) -> Result<Option<InboxEntry>, StoreError> {
        let agent = self.agent(id).await?;
        Ok(agent.withdraw().await)
    }

    /// Waits for the item `item` of agent `id` to settle, then says how the run
    /// ended on `sink`.
    pub(crate) async fn watch_finish(
        &self,
        id: &str,
        item: &str,
        sink: &str,
    ) -> Result<(), StoreError> {
        let agent = self.agent(id).await?;
        let updates = agent.watch().await?;
        let agent_id = id.to_string();
        let item_id = item.to_string();
        let sink = sink.to_string();
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            report_finish(&agent_id, &item_id, &sink, updates, agent).await;
        }));
        Ok(())
    }
}

/// Waits for `item` to settle, then says how the run ended on `sink`. The
/// runtime is held for the whole wait: dropping it would unload the very agent
/// whose ending is being watched.
async fn report_finish(
    agent_id: &str,
    item_id: &str,
    sink: &str,
    updates: broadcast::Receiver<crate::turn::AgentRuntimeEvent>,
    agent: Arc<crate::turn::AgentRuntime>,
) {
    let ended = wait_for_item(updates, item_id).await;
    let answer = if matches!(ended, Ok(Ending::Idle)) {
        last_answer(agent.history()).await
    } else {
        None
    };
    let error = match &ended {
        Ok(Ending::Failed(message)) | Err(message) => Some(message.clone()),
        _ => None,
    };
    let status = match &ended {
        Ok(Ending::Idle) => "idle",
        Ok(Ending::Interrupted) => "interrupted",
        Ok(Ending::Failed(_)) | Err(_) => "failed",
    };
    let frame = crate::ride::std_agent::api::TaskFinishEvent {
        agent_id: agent_id.to_string(),
        item_id: item_id.to_string(),
        status: status.to_string(),
        answer,
        error,
    };
    if let Ok(frame) = serde_json::to_vec(&frame) {
        crate::network::callback(sink, &frame).await;
    }
}

/// What a caller asks a create for.
pub struct CreateAgent<'a> {
    pub name: &'a str,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub parent_id: Option<&'a str>,
    pub media_owner: Option<&'a str>,
    pub subagent: bool,
}

fn cold_view_of(meta: AgentRecord) -> AgentView {
    let seen_at = meta
        .last_active_at
        .as_deref()
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_else(|| meta.created_at.with_timezone(&Utc));
    AgentView {
        status: Status::Idle,
        seen_at,
        spent: meta.cached_spent,
        context: None,
        is_open: false,
        meta,
    }
}

/// Validates every inline base64 image once and returns the decoded bytes in
/// block order so `externalize_decoded` never decodes the payload twice.
fn check_images(content: &[ContentBlock]) -> Result<std::collections::VecDeque<Vec<u8>>, String> {
    use base64::Engine;
    let mut decoded = std::collections::VecDeque::new();
    for (i, block) in content.iter().enumerate() {
        let ContentBlock::Image(crate::ride::std_provider::types::ImageSource::Base64(image)) =
            block
        else {
            continue;
        };
        let media_type = image.media_type.trim();
        if media_type.is_empty() || !media_type.contains('/') {
            return Err(format!(
                "block #{i}: media_type must be a non-empty MIME type, got {media_type:?}"
            ));
        }
        if image.data.is_empty() {
            return Err(format!("block #{i}: empty base64 data"));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(image.data.as_bytes())
            .map_err(|e| format!("block #{i}: invalid base64 ({e})"))?;
        decoded.push_back(bytes);
    }
    Ok(decoded)
}
