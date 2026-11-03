//! An agent's history as it is kept: its conversation, one Loro document per
//! agent under the agent's own directory. The conversation is the whole
//! truth — there is no head to point at it, so a rewind ends it at a record
//! and a fork copies what it holds up to one.
//!
//! Every read is taken from the document, oldest first. The document is
//! linear: a record's place is the one before it in the list, and what came
//! after a rewind is gone.

use super::InboxEntry;
use super::conversation::Conversation;
use super::prompt;
use crate::error::RideError;
use crate::store::model::prompts;
use ride_ai::{Role, Usage};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// What an agent's requests were counted, added up: each none where no
/// request reported it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spent {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
}

impl Spent {
    /// Adds in what one request was counted.
    pub fn add(&mut self, usage: Usage) {
        fn add(total: &mut Option<u64>, count: Option<u32>) {
            if let Some(count) = count {
                *total = Some(total.unwrap_or(0) + u64::from(count));
            }
        }
        add(&mut self.input_tokens, usage.input_tokens);
        add(&mut self.output_tokens, usage.output_tokens);
        add(&mut self.cache_read_tokens, usage.cache_read_tokens);
        add(&mut self.cache_write_tokens, usage.cache_write_tokens);
    }
}

/// The history of one agent.
#[derive(Clone)]
pub struct History {
    agent_id: String,
    conversation: Conversation,
}

impl History {
    /// The directory an agent's conversation is kept in, inside its own
    /// directory.
    pub(crate) fn conversation(home: &Path) -> PathBuf {
        home.join("conversation")
    }

    /// Opens agent `agent_id`'s history, kept under `home`, or an empty one
    /// if it has none yet.
    pub(crate) async fn open(home: &Path, agent_id: &str) -> Result<Self, RideError> {
        Ok(Self {
            agent_id: agent_id.to_string(),
            conversation: Conversation::open(Self::conversation(home)).await?,
        })
    }

    /// Writes `snapshot` as the whole conversation kept under `home`: what an
    /// import of a save leaves, its log, cast, self and marks included.
    pub(crate) async fn write_snapshot(home: &Path, snapshot: &[u8]) -> Result<(), RideError> {
        Conversation::write_snapshot(Self::conversation(home), snapshot).await
    }

    /// The whole conversation, oldest first.
    pub(crate) async fn entries(&self) -> Vec<prompts::Model> {
        self.conversation.entries()
    }

    /// The records after `at`, oldest first: what a rewind to it takes out,
    /// the messages among them back to the composer.
    pub(crate) async fn undone(&self, at: Option<Uuid>) -> Result<Vec<prompts::Model>, RideError> {
        let entries = self.entries().await;
        let Some(at) = at else {
            return Ok(entries);
        };
        let end = entries
            .iter()
            .position(|entry| entry.id == at)
            .ok_or_else(|| self.unknown(at))?;
        Ok(entries[end + 1..].to_vec())
    }

    /// The whole conversation as a document, history and all: what a client
    /// that holds none reads.
    pub async fn snapshot(&self) -> Result<Vec<u8>, RideError> {
        self.conversation.snapshot()
    }

    /// What the conversation holds, as a version vector a client keeps.
    pub async fn version(&self) -> Result<String, RideError> {
        Ok(self.conversation.version())
    }

    /// Whether a client holding `from` — the version vector it sent — can be
    /// told what it lacks: every op it names is one this conversation went
    /// through.
    pub fn joins(&self, from: &str) -> bool {
        self.conversation.joins(from)
    }

    /// Whether this conversation stands at or behind the version `from`
    /// names: the client holding it is ahead, and what it holds beyond here
    /// is the way back — no whole document has to travel.
    pub fn stands_behind(&self, from: &str) -> bool {
        self.conversation.stands_behind(from)
    }

    /// Tells `wake` whenever the conversation's document changes, however it
    /// was written. Dropping the subscription stops it.
    pub fn subscribe(&self, wake: impl Fn() + Send + Sync + 'static) -> loro::Subscription {
        self.conversation.subscribe(wake)
    }

    /// The conversation's changes since `from`, the version vector a client
    /// holds: what one that fell behind catches up with.
    pub async fn updates_since(&self, from: &str) -> Result<Vec<u8>, RideError> {
        self.conversation.updates_since(from)
    }

    /// Writes what a stop would otherwise leave in the conversation's line
    /// buffer: a restart reads what clients were already told.
    pub async fn flush_on_stop(&self) -> Result<(), RideError> {
        self.conversation.flush_on_stop().await
    }

    /// The messages waiting in the conversation's inbox, oldest first: what
    /// clients appended there and this agent has yet to take in.
    pub fn inbox_entries(&self) -> Vec<super::InboxEntry> {
        self.conversation.inbox_entries()
    }

    /// The actions waiting in the conversation's queue, oldest first.
    pub fn queue_entries(&self) -> Vec<super::QueuedAction> {
        self.conversation.queue_entries()
    }

    /// Takes the message `id` out of the conversation's inbox, and keeps what
    /// the document took: nothing left when there was no such message.
    pub async fn inbox_remove(&self, id: &str) -> Result<bool, RideError> {
        self.conversation.inbox_remove(id).await
    }

    /// Appends `entry` to the conversation's inbox, and keeps what the
    /// document took: the message waits for its take-in from here on.
    pub async fn inbox_append(&self, entry: &InboxEntry) -> Result<(), RideError> {
        self.conversation.inbox_append(entry)?;
        self.conversation.persist().await
    }

    /// Takes every entry out of the conversation's inbox: what a rewind
    /// leaves behind, so no pass re-sends a message the editor now holds.
    pub async fn inbox_clear(&self) -> Result<(), RideError> {
        self.conversation.inbox_clear().await
    }

    /// Marks the message `id` taken by the queue, at `at`: the entry stays in
    /// the inbox, waiting only for the take-in whose write removes it.
    pub async fn inbox_mark_taken(
        &self,
        id: &str,
        at: chrono::DateTime<chrono::Utc>,
    ) -> Result<bool, RideError> {
        self.conversation.inbox_mark_taken(id, at).await
    }

    /// Takes the action `id` out of the conversation's queue: the daemon has
    /// taken it in.
    pub async fn queue_take_out(&self, id: &str) -> Result<bool, RideError> {
        self.conversation.queue_take_out(id).await
    }

    /// Puts every taken entry back to be sent: what a rewind and a fork ask
    /// for, whose undo and copy bring the marks back with the entries.
    pub async fn inbox_release_taken(&self) -> Result<(), RideError> {
        self.conversation.inbox_release_taken().await
    }

    /// Puts the taken entries whose ids `held` does not name back to be sent:
    /// what a restart asks for, whose marks wait on a queue that is gone.
    pub async fn inbox_release_orphans(&self, held: &[Uuid]) -> Result<(), RideError> {
        self.conversation.inbox_release_orphans(held).await
    }

    /// Takes the message `id` out of the conversation's inbox, without
    /// waiting: what the queue's take-in of it brings. The take-in cannot
    /// wait on a disk write, so the write is kept the way a streaming
    /// increment is; nothing taken out when there was no such entry.
    pub(crate) fn inbox_taken(&self, id: &str) {
        if let Err(err) = self.conversation.inbox_take_out(id) {
            eprintln!(
                "warning: agent {} could not take an inbox entry out: {err}",
                self.agent_id
            );
        }
    }

    /// Applies an update another process wrote into the conversation, and
    /// keeps it: what a client's append to the inbox brings. Answers the rows
    /// the conversation lost, if it lost any — a client's rewind is a revert,
    /// and its update arrives like any other.
    pub async fn apply_remote(&self, update: &[u8]) -> Result<usize, RideError> {
        self.conversation.apply_remote(update).await
    }

    /// At most `limit` records of the conversation, oldest first: those just
    /// before `before`, or the last ones without it.
    pub async fn page(
        &self,
        before: Option<Uuid>,
        limit: u32,
    ) -> Result<Vec<prompts::Model>, RideError> {
        let entries = self.conversation.entries();
        let end = match before {
            Some(record) => entries
                .iter()
                .position(|entry| entry.id == record)
                .ok_or_else(|| self.unknown(record))?,
            None => entries.len(),
        };
        let start = end.saturating_sub(limit as usize);
        Ok(entries[start..end].to_vec())
    }

    /// What the agent goes on from: its conversation from the last compaction
    /// on, or all of it before the first, oldest first.
    pub(crate) async fn context(&self) -> Result<Vec<prompts::Model>, RideError> {
        Ok(context_of(&self.conversation.entries()))
    }

    /// What the agent would go on from with its conversation ending at
    /// `head`.
    pub(crate) async fn context_at(
        &self,
        head: Option<Uuid>,
    ) -> Result<Vec<prompts::Model>, RideError> {
        Ok(context_of(&self.ancestors_at(head).await?))
    }

    /// Every record from the first to `head`, oldest first, across
    /// compactions: what branch membership is read from.
    pub(crate) async fn ancestors_at(
        &self,
        head: Option<Uuid>,
    ) -> Result<Vec<prompts::Model>, RideError> {
        let entries = self.conversation.entries();
        let Some(head) = head else {
            return Ok(Vec::new());
        };
        let end = entries
            .iter()
            .position(|entry| entry.id == head)
            .ok_or_else(|| self.unknown(head))?;
        Ok(entries[..=end].to_vec())
    }

    /// The ids of the whole conversation, oldest first, but for the tool
    /// results: a client shows a tool result inside the card of its call.
    pub async fn ids(&self) -> Result<Vec<Uuid>, RideError> {
        Ok(self
            .conversation
            .entries()
            .into_iter()
            .filter(|record| !is_tool_result(record))
            .map(|record| record.id)
            .collect())
    }

    /// What the requests that wrote the whole conversation were counted,
    /// added up, but for a record still being written. The numbers come out
    /// of each record's own fields, so the conversation is never read whole
    /// for them — a listing of agents asks this on every change.
    pub(crate) async fn spent(&self) -> Result<Spent, RideError> {
        Ok(self.conversation.spent())
    }

    /// The records of `ids`, with the tool results their calls returned:
    /// what a row needs to draw itself. A record is read by its own id, so a
    /// page of a long conversation costs the page rather than the whole of
    /// the conversation it sits in.
    pub async fn records_by_ids(&self, ids: &[Uuid]) -> Result<Vec<prompts::Model>, RideError> {
        let want: HashSet<Uuid> = ids.iter().copied().collect();
        let mut out: Vec<prompts::Model> = Vec::with_capacity(want.len());
        for id in &want {
            if let Some(record) = self.conversation.record(*id) {
                out.push(record);
            }
        }
        // A tool result draws under the call that made it, so the page's
        // calls bring theirs.
        let calls: Vec<Uuid> = want.iter().copied().collect();
        out.extend(self.conversation.tool_results_of(&calls));
        out.sort_by_key(|record| (record.created_at, record.id));
        Ok(out)
    }

    /// The parent of `record`: the record before it in the conversation.
    pub async fn parent_of(&self, record: Uuid) -> Result<Option<Uuid>, RideError> {
        let entries = self.conversation.entries();
        let at = entries
            .iter()
            .position(|entry| entry.id == record)
            .ok_or_else(|| self.unknown(record))?;
        Ok(entries[..at].last().map(|entry| entry.id))
    }

    /// The record `id`, if it is in the conversation.
    pub(crate) async fn record_at(&self, id: Uuid) -> Result<prompts::Model, RideError> {
        self.conversation.record(id).ok_or_else(|| self.unknown(id))
    }

    /// Adds `record` and makes it the conversation's end.
    pub(crate) async fn insert(&self, record: prompts::Model) -> Result<(), RideError> {
        self.conversation.append(&record).await
    }

    /// Writes `record`'s prompt, counts and state over the record of its id:
    /// the answer being written.
    pub(crate) async fn rewrite(&self, record: prompts::Model) -> Result<(), RideError> {
        self.conversation.rewrite(&record).await
    }

    /// Writes one increment of the answer being written.
    pub(crate) fn draft_apply(&self, delta: &ride_ai::PromptDelta) -> Result<bool, RideError> {
        self.conversation.draft_apply(delta)
    }

    /// The moments the answer being written thought in.
    pub(crate) fn draft_thinking(
        &self,
        started_at: Option<chrono::DateTime<chrono::Utc>>,
        ended_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<bool, RideError> {
        self.conversation.draft_thinking(started_at, ended_at)
    }

    /// Ends the draft: what it came to is the record itself.
    pub(crate) fn draft_end(&self) -> Result<bool, RideError> {
        self.conversation.draft_end()
    }

    /// The answer being written, as it is now.
    #[cfg(test)]
    pub(crate) fn draft(&self) -> Option<prompts::Model> {
        self.conversation.draft()
    }

    /// Writes the agent's persona into its document.
    pub(crate) async fn set_persona(
        &self,
        state: &crate::ride::self_state::PersonaState,
    ) -> Result<(), RideError> {
        self.conversation.set_persona(state).await
    }

    /// The persona the document holds.
    pub(crate) fn persona(&self) -> Option<crate::ride::self_state::PersonaState> {
        self.conversation.persona()
    }

    /// Writes a memory node into the document.
    pub(crate) async fn put_memory(
        &self,
        node: &crate::ride::self_state::MemoryNode,
    ) -> Result<(), RideError> {
        self.conversation.put_memory(node).await
    }

    /// Forgets a memory node.
    pub(crate) async fn remove_memory(&self, id: &str) -> Result<(), RideError> {
        self.conversation.remove_memory(id).await
    }

    /// The memory tree the document holds, by name.
    pub(crate) fn memory(&self) -> Vec<crate::ride::self_state::MemoryNode> {
        self.conversation.memory()
    }

    /// Adds one log entry to the conversation's document.
    pub(crate) async fn append_log(
        &self,
        entry: &crate::ride::logs::LogEntry,
    ) -> Result<(), RideError> {
        self.conversation.append_log(entry).await
    }

    /// The log entries the document holds, oldest first.
    pub(crate) fn logs(&self) -> Vec<crate::ride::logs::LogEntry> {
        self.conversation.logs()
    }

    /// Writes a character card into the document's cast.
    pub(crate) async fn put_character(
        &self,
        card: &crate::store::model::characters::Model,
    ) -> Result<(), RideError> {
        self.conversation.put_character(card).await
    }

    /// Retires a character card from the document's cast.
    pub(crate) async fn remove_character(&self, id: &str) -> Result<(), RideError> {
        self.conversation.remove_character(id).await
    }

    /// The cast the document holds, in its order.
    pub(crate) fn characters(&self) -> Vec<crate::store::model::characters::Model> {
        self.conversation.characters()
    }

    /// Ends the conversation at `at`, or at nothing: what a rewind leaves.
    pub(crate) async fn truncate(&self, at: Option<Uuid>) -> Result<(), RideError> {
        if let Some(at) = at {
            self.record_at(at).await?;
        }
        self.conversation.truncate(at).await
    }

    /// Starts a conversation under `dir` as this one ended at `at`: a fork.
    pub(crate) async fn fork_at(
        &self,
        dir: impl AsRef<Path>,
        at: Option<Uuid>,
    ) -> Result<(), RideError> {
        if let Some(at) = at {
            self.record_at(at).await?;
        }
        self.conversation.fork_at(dir, at).await?;
        Ok(())
    }

    /// Adds the record `id`, sent by `sender`, after the end, and makes it
    /// the end.
    #[cfg(test)]
    pub(crate) async fn append(
        &self,
        id: Uuid,
        sender: Option<super::SenderInfo>,
        prompt: super::Prompt,
    ) -> Result<prompts::Model, RideError> {
        let record = prompts::Model {
            id,
            parent_id: self.head().await?,
            created_at: chrono::Utc::now(),
            sender,
            prompt,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: Default::default(),
            thinking_started_at: None,
            thinking_ended_at: None,
        };
        self.insert(record.clone()).await?;
        Ok(record)
    }

    /// The record the conversation ends at.
    #[cfg(test)]
    pub(crate) async fn head(&self) -> Result<Option<Uuid>, RideError> {
        Ok(self.conversation.last_id())
    }

    pub(super) fn unknown(&self, record: Uuid) -> RideError {
        RideError::UnknownRecord {
            agent_id: self.agent_id.clone(),
            id: record,
        }
    }
}

/// What an agent goes on from: from the last compaction on, or all of it
/// before the first, oldest first.
fn context_of(entries: &[prompts::Model]) -> Vec<prompts::Model> {
    let start = entries.iter().rposition(prompt::compacts).unwrap_or(0);
    entries[start..].to_vec()
}

fn is_tool_result(record: &prompts::Model) -> bool {
    matches!(
        &record.prompt,
        super::Prompt::Provider(prompt) if prompt.role == Role::ToolResult
    )
}

#[cfg(test)]
mod tests {
    use super::super::AgentRuntime;
    use super::super::prompt::{Compaction, Prompt};
    use super::*;
    use crate::ride::Ride;
    use ride_ai::{ContentBlock, Role};
    use std::sync::Arc;

    async fn agent(ride: &Ride, name: &str) -> Arc<AgentRuntime> {
        let id = ride.create_agent(name, None, None, None).await.unwrap().id;
        ride.agent(&id).await.unwrap()
    }

    fn text(body: &str) -> Vec<ContentBlock> {
        vec![ContentBlock::Text { text: body.into() }]
    }

    async fn append(agent: &AgentRuntime, prompt: Prompt) -> prompts::Model {
        agent
            .history()
            .append(Uuid::now_v7(), None, prompt)
            .await
            .unwrap()
    }

    async fn push_as(agent: &AgentRuntime, role: Role, body: &str) -> prompts::Model {
        let prompt = Prompt::Provider(ride_ai::Prompt::new(role, text(body)));
        append(agent, prompt).await
    }

    async fn push(agent: &AgentRuntime, body: &str) -> prompts::Model {
        push_as(agent, Role::ToolResult, body).await
    }

    async fn chain(agent: &AgentRuntime) -> Vec<prompts::Model> {
        agent.history().page(None, u32::MAX).await.unwrap()
    }

    /// A workspace whose only model answers from an address nothing serves:
    /// enough for a send to queue and be taken in, whose run then fails.
    async fn ride_with_a_model() -> Arc<Ride> {
        let ride = Ride::bare().await;
        let provider = crate::config::Provider {
            endpoint: ride_ai::ProviderConfig {
                api_type: ride_ai::ApiType::OpenAiChatComplete,
                base_url: "http://127.0.0.1:1".into(),
                api_key: "stub".into(),
                auth_style: ride_ai::AuthStyle::XApiKey,
            },
            models: [("stub-model".to_string(), crate::config::Model::default())].into(),
        };
        let mut config = crate::config::RideConfig::default();
        config.providers.insert("stub".into(), provider);
        ride.settings.reload(config);
        ride
    }

    fn inbox_entry(n: u128, body: &str) -> super::super::InboxEntry {
        super::super::InboxEntry {
            id: Uuid::from_u128(n),
            content: text(body),
            sent_at: chrono::Utc::now(),
            taken: None,
        }
    }

    /// Appends `entry` to the agent's inbox the way a client does: a write on
    /// a copy of its own, imported here as the update it exported.
    async fn append_as_a_client(
        agent: &AgentRuntime,
        entry: &super::super::InboxEntry,
    ) -> Result<(), crate::error::RideError> {
        let view = super::super::ConversationView::open(&agent.history().snapshot().await.unwrap())
            .unwrap();
        let update = view.inbox_append(entry).unwrap();
        agent.history().apply_remote(&update).await.map(|_lost| ())
    }

    /// The take-in of a message queued under the entry's own id is the write
    /// that takes the entry out of the document's inbox: the message is a
    /// record from there on, and no pass of the daemon queues it again.
    #[tokio::test]
    async fn a_take_in_takes_the_document_s_entry_out() {
        let ride = ride_with_a_model().await;
        let alice = agent(&ride, "alice").await;
        alice.set_model("stub-model").await.unwrap();
        let entry = inbox_entry(7, "hello");
        append_as_a_client(&alice, &entry).await.unwrap();
        assert_eq!(alice.history().inbox_entries(), [entry.clone()]);

        // The daemon queues the message under the entry's own id.
        alice
            .send_as(
                super::super::InboxItem::Prompt(text("hello")),
                None,
                entry.id,
            )
            .await
            .unwrap();

        // The take-in takes the entry out. The run it starts fails on the
        // address nothing serves, which is no part of what is checked here.
        let gone = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !alice.history().inbox_entries().is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(gone.is_ok(), "the take-in took the entry out");
    }

    /// A message that cannot queue stays where it is, waiting for the next
    /// pass: the inbox is the truth of what has yet to be taken in.
    #[tokio::test]
    async fn a_message_that_cannot_queue_waits_to_be_sent() {
        // No model anywhere in this workspace: the queue refuses.
        let ride = Ride::bare().await;
        let alice = agent(&ride, "alice").await;
        let entry = inbox_entry(7, "hello");
        append_as_a_client(&alice, &entry).await.unwrap();
        assert_eq!(alice.history().inbox_entries(), [entry.clone()]);

        assert!(
            alice
                .send_as(
                    super::super::InboxItem::Prompt(text("hello")),
                    None,
                    entry.id,
                )
                .await
                .is_err(),
            "no model to run on"
        );
        assert_eq!(alice.history().inbox_entries(), [entry]);
    }

    #[tokio::test]
    async fn an_answers_counts_are_kept_and_count_the_context_it_goes_on_from() {
        let ride = Ride::bare().await;
        let alice = agent(&ride, "alice").await;
        let usage = ride_ai::Usage {
            input_tokens: Some(1200),
            output_tokens: Some(30),
            cache_read_tokens: Some(0),
            cache_write_tokens: None,
        };
        let asked = push_as(&alice, Role::User, "hello").await;
        let answer = prompts::Model {
            id: Uuid::now_v7(),
            parent_id: Some(asked.id),
            created_at: chrono::Utc::now(),
            sender: None,
            prompt: Prompt::Provider(ride_ai::Prompt::new(Role::Assistant, text("hi"))),
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_read_tokens: usage.cache_read_tokens,
            cache_write_tokens: usage.cache_write_tokens,
            state: Default::default(),
            thinking_started_at: None,
            thinking_ended_at: None,
        };
        alice.history().insert(answer.clone()).await.unwrap();
        push(&alice, "after").await;
        assert_eq!(alice.context(), None, "the running agent never saw it");

        alice.rewind(Some(answer.id)).await.unwrap();
        assert_eq!(chain(&alice).await.last().unwrap().usage(), Some(usage));
        assert_eq!(alice.context(), Some(usage));
    }

    #[tokio::test]
    async fn what_was_spent_adds_up_the_whole_chain_but_what_is_being_written() {
        let ride = Ride::bare().await;
        let alice = agent(&ride, "alice").await;
        assert_eq!(alice.history().spent().await.unwrap(), Spent::default());
        let counted = |input, cache_read, state| {
            let id = Uuid::now_v7();
            move |parent_id| prompts::Model {
                id,
                parent_id,
                created_at: chrono::Utc::now(),
                sender: None,
                prompt: Prompt::Provider(ride_ai::Prompt::new(Role::Assistant, text("a"))),
                input_tokens: Some(input),
                output_tokens: None,
                cache_read_tokens: cache_read,
                cache_write_tokens: None,
                state,
                thinking_started_at: None,
                thinking_ended_at: None,
            }
        };
        let asked = push_as(&alice, Role::User, "hi").await;
        let first = counted(100, Some(900), super::super::State::Done)(Some(asked.id));
        alice.history().insert(first.clone()).await.unwrap();
        let cut = counted(10, None, super::super::State::Cut)(Some(first.id));
        alice.history().insert(cut.clone()).await.unwrap();
        let writing = counted(1, Some(1), super::super::State::Writing)(Some(cut.id));
        alice.history().insert(writing).await.unwrap();

        let spent = alice.history().spent().await.unwrap();
        assert_eq!(spent.input_tokens, Some(110));
        assert_eq!(spent.cache_read_tokens, Some(900));
        assert_eq!(spent.output_tokens, None, "none was reported");
    }

    #[tokio::test]
    async fn an_answer_streams_into_the_document_as_it_is_written() {
        use ride_ai::{PromptDelta, Thinking, ToolCall};
        use serde_json::json;

        let ride = Ride::bare().await;
        let alice = agent(&ride, "alice").await;
        let asked = push_as(&alice, Role::User, "ask").await;
        let answer = prompts::Model {
            id: Uuid::now_v7(),
            parent_id: Some(asked.id),
            created_at: chrono::Utc::now(),
            sender: None,
            prompt: Prompt::Provider(ride_ai::Prompt::new(Role::Assistant, vec![])),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: super::super::State::Writing,
            thinking_started_at: None,
            thinking_ended_at: None,
        };
        let history = alice.history();
        // The row joins as being written: what streams in from here on is
        // its content.
        history.insert(answer.clone()).await.unwrap();
        for delta in [
            PromptDelta::Text("hel".into()),
            PromptDelta::Text("lo".into()),
            PromptDelta::Thinking(Thinking {
                text: "why".into(),
                signature: Some("sig".into()),
            }),
            PromptDelta::ToolCallStop(ToolCall {
                id: "c1".into(),
                name: "bash".into(),
                input: json!({}),
            }),
            PromptDelta::Text("again".into()),
        ] {
            assert!(history.draft_apply(&delta).unwrap());
        }
        history
            .draft_thinking(None, Some(chrono::Utc::now()))
            .unwrap();

        let draft = history.draft().expect("still writing");
        assert_eq!(draft.id, answer.id);
        assert_eq!(draft.state, super::super::State::Writing);
        assert_eq!(
            draft.prompt,
            Prompt::Provider(ride_ai::Prompt::new(
                Role::Assistant,
                vec![
                    ContentBlock::Text {
                        text: "hello".into()
                    },
                    ContentBlock::Thinking(Thinking {
                        text: "why".into(),
                        signature: Some("sig".into()),
                    }),
                    ContentBlock::ToolCall(ToolCall {
                        id: "c1".into(),
                        name: "bash".into(),
                        input: json!({}),
                    }),
                    ContentBlock::Text {
                        text: "again".into()
                    },
                ],
            ))
        );
        assert!(draft.thinking_ended_at.is_some());

        // A client reads the same draft out of the document it holds.
        let snapshot = history.snapshot().await.unwrap();
        let view = crate::agent_runtime::ConversationView::open(&snapshot).unwrap();
        assert_eq!(view.draft(), Some(draft));

        assert!(history.draft_end().unwrap());
        assert!(history.draft().is_none());
    }

    #[tokio::test]
    async fn the_chain_follows_the_head_back_through_parents() {
        let ride = Ride::bare().await;
        let alice = agent(&ride, "alice").await;
        let first = push(&alice, "one").await;
        let second = push(&alice, "two").await;
        assert_eq!(second.parent_id, Some(first.id));
        assert_eq!(chain(&alice).await, [first.clone(), second]);

        alice.rewind(Some(first.id)).await.unwrap();
        let branch = push(&alice, "branch").await;
        assert_eq!(chain(&alice).await, [first, branch]);

        alice.rewind(None).await.unwrap();
        assert!(chain(&alice).await.is_empty());
    }

    #[tokio::test]
    async fn a_page_is_the_records_just_before_its_cursor() {
        let ride = Ride::bare().await;
        let alice = agent(&ride, "alice").await;
        let mut records = Vec::new();
        for body in ["one", "two", "three", "four"] {
            records.push(push(&alice, body).await);
        }

        let page = |before| alice.history().page(before, 2);
        let last = page(None).await.unwrap();
        assert_eq!(last, records[2..]);
        assert_eq!(page(Some(last[0].id)).await.unwrap(), records[..2]);
        assert!(page(Some(records[0].id)).await.unwrap().is_empty());
        assert!(page(Some(Uuid::nil())).await.is_err());
    }

    #[tokio::test]
    async fn the_context_starts_at_the_last_compaction() {
        let ride = Ride::bare().await;
        let alice = agent(&ride, "alice").await;
        let first = push(&alice, "one").await;
        let context = alice.history().context().await.unwrap();
        assert_eq!(context, std::slice::from_ref(&first));

        let compaction = Prompt::Compaction(Compaction {
            content: text("summary"),
        });
        let summary = append(&alice, compaction).await;
        let after = push(&alice, "two").await;
        let context = alice.history().context().await.unwrap();
        assert_eq!(context, [summary, after]);
        assert_eq!(alice.history().parent_of(first.id).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_summary_rewritten_cut_is_no_place_the_context_starts() {
        let ride = Ride::bare().await;
        let alice = agent(&ride, "alice").await;
        let first = push(&alice, "one").await;
        let compaction = Prompt::Compaction(Compaction {
            content: text("half a sum"),
        });
        let mut cut = append(&alice, compaction).await;
        cut.state = super::super::State::Cut;
        alice.history().rewrite(cut.clone()).await.unwrap();
        let after = push(&alice, "two").await;
        let context = alice.history().context().await.unwrap();
        assert_eq!(context, [first, cut, after]);
    }

    #[tokio::test]
    async fn the_ids_are_the_whole_chain_but_for_tool_results() {
        let ride = Ride::bare().await;
        let alice = agent(&ride, "alice").await;
        assert!(alice.history().ids().await.unwrap().is_empty());
        let asked = push_as(&alice, Role::User, "ask").await;
        push_as(&alice, Role::ToolResult, "result").await;
        let compaction = Prompt::Compaction(Compaction {
            content: text("summary"),
        });
        let summary = append(&alice, compaction).await;
        let answer = push_as(&alice, Role::Assistant, "answer").await;
        assert_eq!(
            alice.history().ids().await.unwrap(),
            [asked.id, summary.id, answer.id]
        );
    }

    #[tokio::test]
    async fn a_fork_shares_the_chain_and_branches_off_it() {
        let ride = Ride::bare().await;
        let a1 = agent(&ride, "a1").await;
        let first = push(&a1, "one").await;
        let second = push(&a1, "two").await;

        let a2 = ride.fork_agent(&a1.id, Some(first.id), "a2").await.unwrap();
        let a2 = ride.agent(&a2.id).await.unwrap();
        assert_eq!(chain(&a2).await, std::slice::from_ref(&first));
        let own = push(&a2, "own").await;
        assert_eq!(chain(&a2).await, [first.clone(), own]);
        assert_eq!(chain(&a1).await, [first, second.clone()]);

        assert!(a2.history().parent_of(second.id).await.is_err());
        assert!(a2.rewind(Some(second.id)).await.is_err());
        assert!(
            ride.fork_agent(&a2.id, Some(second.id), "a3")
                .await
                .is_err()
        );
    }
}
