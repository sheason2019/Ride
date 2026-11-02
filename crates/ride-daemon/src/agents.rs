//! The workspace's agents, both ends: which exist, making and deleting them,
//! the models they may run and reloading those, and the streams of their
//! changes and of the models. The routes and
//! [`Agents`], the client that calls them, sit side by side, so a path is
//! spelled twice in one place. One agent's prompts are [`crate::prompts`]'s,
//! its commands [`crate::commands`]'s.

use crate::DaemonConfig;
use crate::credential::AuthState;
use crate::http::extract::BodyJson;
use crate::http::sse::{heard, sse};
use crate::http::{ApiError, ServeError, Session, SseStream};
use axum::extract::{Path, State};
use axum::response::sse::{Event, Sse};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use futures::{Stream, StreamExt};
use reqwest::Method;
use ride_ai::Usage;
use ride_runtime::store::model::agents;
use ride_runtime::{Ride, RideConfig, RideConfigPatch, RideError, Spent, Status};
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::sync::Arc;

// ---- the shapes both ends exchange ----

/// One agent as a listing shows it: what is written about it, what it is
/// doing, when it last did something, how much of its context it takes, and
/// what its requests were counted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentInfo {
    #[serde(flatten)]
    pub record: agents::Model,
    pub status: Status,
    /// When it last did something, else when it was made: the time a card
    /// reads.
    pub seen_at: chrono::DateTime<chrono::Utc>,
    /// Whether its run waits on a question for the user.
    #[serde(default)]
    pub question: bool,
    /// Whether a run is in flight, and how a stopped one ended: what a
    /// badge reads, instead of the status' own shape.
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub failed: Option<String>,
    #[serde(default)]
    pub interrupted: bool,
    /// What its requests were counted, one block each, and how much of its
    /// context it takes: what a screen lays out, without the formulas.
    #[serde(default)]
    pub usage_parts: Vec<String>,
    #[serde(default)]
    pub context_label: Option<String>,
    /// What it spent, then how much of its context it takes, as one line.
    #[serde(default)]
    pub status_label: String,
}

/// How much of its model's context an agent's history takes, as the provider
/// last counted it; never estimated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ContextUsage {
    pub usage: Usage,
    /// The model's context window, as the config has it, if it does.
    pub window: Option<u32>,
}

/// What a listing row says about a run: its state, how a stopped one ended,
/// what it spent, and when it last did something.
pub(crate) struct RunState {
    pub status: Status,
    pub busy: bool,
    pub failed: Option<String>,
    pub interrupted: bool,
    pub seen_at: chrono::DateTime<chrono::Utc>,
    pub usage_parts: Vec<String>,
    pub context_label: Option<String>,
    pub status_label: String,
}

/// One run's listing row, from the runtime's state and the config's window.
pub(crate) fn run_state(
    status: Status,
    spent: &Spent,
    context: Option<ContextUsage>,
    last_active: Option<chrono::DateTime<chrono::Utc>>,
    created_at: chrono::DateTime<chrono::FixedOffset>,
) -> RunState {
    RunState {
        busy: status.is_busy(),
        failed: match &status {
            Status::Failed(message) => Some(message.clone()),
            _ => None,
        },
        interrupted: matches!(status, Status::Interrupted),
        seen_at: last_active.unwrap_or_else(|| created_at.with_timezone(&chrono::Utc)),
        usage_parts: usage_parts(spent),
        context_label: context_label_of(context),
        status_label: status_label_of(spent, context),
        status,
    }
}

/// The order a listing reads in: the most recently active first, then by
/// name and id.
pub(crate) fn listing_order(
    left: (chrono::DateTime<chrono::Utc>, &str, &str),
    right: (chrono::DateTime<chrono::Utc>, &str, &str),
) -> std::cmp::Ordering {
    right
        .0
        .cmp(&left.0)
        .then_with(|| (left.1, left.2).cmp(&(right.1, right.2)))
}

impl AgentInfo {
    /// The agent of `record`, with what it is doing now, when it last did
    /// something, and what it takes of the context of the model the config
    /// gives it.
    pub async fn read(workspace: &Ride, record: agents::Model) -> Result<Self, RideError> {
        let agent = workspace.agent(&record.id).await?;
        let config = workspace.settings.config();
        let model = record.model.as_deref().and_then(|name| config.model(name));
        let window = model.and_then(|(_, model)| model.context_length);
        let status = agent.status();
        let context = agent.context().map(|usage| ContextUsage { usage, window });
        let spent = agent.spent().await?;
        let last_active = agent.last_active().await?;
        let run = run_state(status, &spent, context, last_active, record.created_at);
        Ok(Self {
            busy: run.busy,
            failed: run.failed,
            interrupted: run.interrupted,
            usage_parts: run.usage_parts,
            context_label: run.context_label,
            status_label: run.status_label,
            status: run.status,
            seen_at: run.seen_at,
            question: agent.has_questions(),
            record,
        })
    }

    /// The order a listing reads in: the most recently active first, then by
    /// name and id.
    pub fn listing_order(&self, other: &Self) -> std::cmp::Ordering {
        listing_order(
            (self.seen_at, &self.record.name, &self.record.id),
            (other.seen_at, &other.record.name, &other.record.id),
        )
    }

    /// Its short work description, when one was set.
    pub fn description(&self) -> Option<&str> {
        self.record.description.as_deref().filter(|d| !d.is_empty())
    }

    /// What a listing row says it is doing.
    pub fn state_label(&self) -> &'static str {
        state_label(&self.status, self.question)
    }
}

/// What a listing row says a run is doing: a question it waits on, else the
/// status.
pub fn state_label(status: &Status, question: bool) -> &'static str {
    if question {
        return "question";
    }
    match status {
        Status::Idle => "idle",
        Status::Answering => "answering",
        Status::Compacting => "compacting",
        Status::Interrupted => "interrupted",
        Status::Failed(_) => "failed",
    }
}

/// When something happened, in local time: `14:05` today, `03-28 14:05`
/// before.
pub fn time_label(at: chrono::DateTime<chrono::Utc>) -> String {
    use chrono::Local;

    let local = at.with_timezone(&Local);
    if local.date_naive() == Local::now().date_naive() {
        local.format("%H:%M").to_string()
    } else {
        local.format("%m-%d %H:%M").to_string()
    }
}

/// A count of tokens as a reader takes it in: `384`, `31.2k`, `1.5M`.
/// What a run's requests were counted, one block each: a count it never
/// reported is left out, and the hit rate is the share of the prompt read
/// from the cache.
pub(crate) fn usage_parts(spent: &Spent) -> Vec<String> {
    let count = |sign: &str, n: Option<u64>| n.map(|n| format!("{sign}{}", token_count(n)));
    let mut parts: Vec<String> = [
        count("↑", spent.input_tokens),
        count("↓", spent.output_tokens),
        count("R", spent.cache_read_tokens),
    ]
    .into_iter()
    .flatten()
    .collect();
    let prompt: u64 = [
        spent.input_tokens,
        spent.cache_read_tokens,
        spent.cache_write_tokens,
    ]
    .into_iter()
    .flatten()
    .sum();
    if let Some(read) = spent.cache_read_tokens
        && prompt > 0
    {
        parts.push(format!("CH{:.1}%", read as f64 * 100.0 / prompt as f64));
    }
    parts
}

/// How much of its context a run takes, as `used/window`.
pub(crate) fn context_label_of(context: Option<ContextUsage>) -> Option<String> {
    let context = context?;
    let usage = context.usage;
    let used: u64 = [
        usage.input_tokens,
        usage.output_tokens,
        usage.cache_read_tokens,
        usage.cache_write_tokens,
    ]
    .into_iter()
    .flatten()
    .map(u64::from)
    .sum();
    Some(match context.window.filter(|&window| window > 0) {
        Some(window) => format!("{}/{}", token_count(used), token_count(window.into())),
        None => token_count(used),
    })
}

/// What a run spent, then how much of its context it takes:
/// `↑75k ↓3.4k R0 CH0.0% · 17.4k/1M`.
pub(crate) fn status_label_of(spent: &Spent, context: Option<ContextUsage>) -> String {
    let spent = usage_parts(spent).join(" ");
    match context_label_of(context) {
        Some(context) if spent.is_empty() => context,
        Some(context) => format!("{spent} · {context}"),
        None => spent,
    }
}

pub fn token_count(n: u64) -> String {
    let (unit, suffix) = match n {
        1_000_000.. => (1_000_000, "M"),
        1000.. => (1000, "k"),
        _ => return n.to_string(),
    };
    match (n % unit) / (unit / 10) {
        0 => format!("{}{suffix}", n / unit),
        frac => format!("{}.{frac}{suffix}", n / unit),
    }
}

/// One step of the workspace's agent stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum AgentChange {
    /// Every agent as it is: first. It replaces what a client held.
    Snapshot(Vec<AgentInfo>),
    /// An agent as it is now: new, or changed.
    Changed(Box<AgentInfo>),
    /// The agent by this id was deleted.
    Removed(String),
}

impl AgentChange {
    /// `agents`, in listing order, with this change made to them.
    pub fn apply(&self, agents: &mut Vec<AgentInfo>) {
        match self {
            Self::Snapshot(all) => apply_list_change(
                agents,
                ListChange::Snapshot(all.clone()),
                |info| &info.record.id,
                AgentInfo::listing_order,
            ),
            Self::Changed(info) => apply_list_change(
                agents,
                ListChange::Changed((**info).clone()),
                |info| &info.record.id,
                AgentInfo::listing_order,
            ),
            Self::Removed(id) => apply_list_change(
                agents,
                ListChange::Removed(id.clone()),
                |info| &info.record.id,
                AgentInfo::listing_order,
            ),
        }
    }
}

/// One change to a listing: the whole list, one row, or a removed id.
pub(crate) enum ListChange<T> {
    Snapshot(Vec<T>),
    Changed(T),
    Removed(String),
}

/// Folds one listing change in: a snapshot replaces, a row replaces its id or
/// joins, an id leaves. The list stays in `order` after a snapshot or a row.
pub(crate) fn apply_list_change<T: Clone>(
    list: &mut Vec<T>,
    change: ListChange<T>,
    id: impl Fn(&T) -> &str,
    order: impl Fn(&T, &T) -> std::cmp::Ordering,
) {
    match change {
        ListChange::Snapshot(all) => {
            *list = all;
            list.sort_by(&order);
        }
        ListChange::Changed(info) => {
            let wanted = id(&info).to_string();
            match list.iter_mut().find(|held| id(held) == wanted) {
                Some(slot) => *slot = info,
                None => list.push(info),
            }
            list.sort_by(&order);
        }
        ListChange::Removed(removed) => list.retain(|held| id(held) != removed),
    }
}

/// A model an agent may run, as `config.json` names it. Not the provider:
/// that carries the endpoint's key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    pub name: String,
    pub provider: String,
    /// Whether this is the model an agent runs on when it names none.
    #[serde(default)]
    pub default: bool,
    #[serde(flatten)]
    pub model: ride_runtime::config::Model,
}

impl ModelEntry {
    /// Every model of every provider in `config`.
    pub fn list(config: &RideConfig) -> Vec<Self> {
        let default = config.default_model().unwrap_or_default();
        config
            .providers
            .iter()
            .flat_map(|(provider, entry)| {
                entry.models.iter().map(|(name, model)| Self {
                    name: name.clone(),
                    provider: provider.clone(),
                    default: name == default,
                    model: model.clone(),
                })
            })
            .collect()
    }

    /// `models` as one line, by name: what a reload reports.
    pub fn summary(models: &[Self]) -> String {
        let mut names: Vec<&str> = models.iter().map(|m| m.name.as_str()).collect();
        names.sort_unstable();
        match names.len() {
            0 => "no models".to_string(),
            1 => format!("1 model: {}", names[0]),
            n => format!("{n} models: {}", names.join(", ")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateAgent {
    pub name: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

// ---- the serving end ----

pub(crate) fn routes() -> Router<Arc<Ride>> {
    Router::new()
        .route("/api/models/events", get(model_lists))
        .route(
            "/api/config",
            get(get_config).put(put_config).patch(patch_config),
        )
        .route("/api/config/reload", post(reload))
        .route("/api/agents", post(create))
        .route("/api/agents/events", get(changes))
        .route("/api/agents/{id}", get(agent_info).delete(delete))
        .route("/api/agents/{id}/self", get(self_state))
}

async fn agent_info(
    State(workspace): State<Arc<Ride>>,
    Path(id): Path<String>,
) -> Result<Json<AgentInfo>, ServeError> {
    let record = workspace.agent(&id).await?.record().await?;
    Ok(Json(AgentInfo::read(&workspace, record).await?))
}

async fn every_agent(workspace: &Ride) -> Result<Vec<AgentInfo>, RideError> {
    // Sub-agents belong to a parent, not the workspace's agent list.
    let records: Vec<_> = workspace
        .agents()
        .await?
        .into_iter()
        .filter(|record| record.parent_id.is_none())
        .collect();
    // One row waits not on another's: the runtimes open side by side, and
    // the list answers when the last of them has.
    let mut agents = Vec::new();
    for read in futures::future::join_all(
        records
            .into_iter()
            .map(|record| AgentInfo::read(workspace, record)),
    )
    .await
    {
        match read {
            Ok(info) => agents.push(info),
            Err(RideError::UnknownAgent { .. }) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(agents)
}

async fn create(
    State(workspace): State<Arc<Ride>>,
    BodyJson(body): BodyJson<CreateAgent>,
) -> Result<Json<AgentInfo>, ServeError> {
    let record = workspace
        .create_agent(
            &body.name,
            body.model.as_deref(),
            body.effort.as_deref(),
            None,
        )
        .await?;
    Ok(Json(AgentInfo::read(&workspace, record).await?))
}

/// The self ordinary agent `id` keeps: persona and long-term memories, as
/// the workspace holds them.
async fn self_state(
    State(workspace): State<Arc<Ride>>,
    Path(id): Path<String>,
) -> Result<Json<ride_runtime::AgentSelf>, ServeError> {
    Ok(Json(workspace.agent_self(&id).await?))
}

/// Deletes an agent and its sub-agents, and answers every id deleted.
async fn delete(
    State(workspace): State<Arc<Ride>>,
    Path(id): Path<String>,
) -> Result<Json<Vec<String>>, ServeError> {
    Ok(Json(workspace.delete_agent(&id).await?))
}

/// The models as they are now, then again after each reload. Subscribed
/// before the models are read, so no reload falls between them.
async fn model_lists(
    State(workspace): State<Arc<Ride>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let reloads = heard(workspace.reloads.subscribe());
    let lists = futures::stream::once(async {})
        .chain(reloads)
        .map(move |()| ModelEntry::list(&workspace.settings.config()));
    sse(lists)
}

/// Reads the workspace's current model and provider configuration.
async fn get_config(State(workspace): State<Arc<Ride>>) -> Json<RideConfig> {
    Json((*workspace.settings.config()).clone())
}

/// Validates and writes `config` to `config.json`, reloads the workspace, and
/// answers the resulting model catalog.
async fn put_config(
    State(workspace): State<Arc<Ride>>,
    BodyJson(config): BodyJson<RideConfig>,
) -> Result<Json<Vec<ModelEntry>>, ServeError> {
    validate_config(&config)?;
    DaemonConfig::save_config(&workspace.root, &config)?;
    workspace.reload(config);
    Ok(Json(ModelEntry::list(&workspace.settings.config())))
}

/// Writes what a screen edited over the config the daemon holds — the
/// sections it names, not the whole file — then reloads the workspace. What
/// it leaves out, such as the inbox sources no screen edits, is kept.
async fn patch_config(
    State(workspace): State<Arc<Ride>>,
    BodyJson(patch): BodyJson<RideConfigPatch>,
) -> Result<Json<Vec<ModelEntry>>, ServeError> {
    let mut config = (*workspace.settings.config()).clone();
    patch.apply(&mut config);
    validate_config(&config)?;
    DaemonConfig::save_config(&workspace.root, &config)?;
    workspace.reload(config);
    Ok(Json(ModelEntry::list(&workspace.settings.config())))
}

fn validate_config(config: &RideConfig) -> Result<(), ServeError> {
    match config.issues().first() {
        Some(issue) => Err(ServeError::InvalidRequest(issue.message())),
        None => Ok(()),
    }
}

/// Reads the home's `config.json` again — the workspace root is the home —
/// and answers the models agents are made on from now on. Its remote secret
/// is the one tokens are issued for from now on. An invalid file leaves the
/// config as it was.
async fn reload(
    State(workspace): State<Arc<Ride>>,
    Extension(auth): Extension<AuthState>,
) -> Result<Json<Vec<ModelEntry>>, ServeError> {
    let loaded = DaemonConfig::load(workspace.root.clone())?;
    auth.admit(loaded.remote_secret).await?;
    workspace.reload(loaded.config);
    Ok(Json(ModelEntry::list(&workspace.settings.config())))
}

/// Every agent as it is now, then each agent again whenever it changes.
/// Subscribed before the agents are read, so nothing falls between them.
async fn changes(
    State(workspace): State<Arc<Ride>>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ServeError> {
    let changed = heard(workspace.changes.subscribe());
    let first = AgentChange::Snapshot(every_agent(&workspace).await?);
    let changes = changed.filter_map(move |id| {
        let workspace = workspace.clone();
        async move { change(&workspace, id).await }
    });
    Ok(sse(futures::stream::once(async { first }).chain(changes)))
}

/// The agent by `id` as it is now, or its removal once it is gone.
async fn change(workspace: &Ride, id: String) -> Option<AgentChange> {
    let read = async {
        let record = workspace.agent(&id).await?.record().await?;
        if record.parent_id.is_some() || record.is_narrator() {
            return Ok(None);
        }
        Ok(Some(AgentInfo::read(workspace, record).await?))
    };
    match read.await {
        Ok(Some(info)) => Some(AgentChange::Changed(Box::new(info))),
        Ok(None) => None,
        Err(RideError::UnknownAgent { .. }) => Some(AgentChange::Removed(id)),
        Err(err) => {
            eprintln!("warning: read agent {id}: {err}");
            None
        }
    }
}

// ---- the dialing end ----

/// The agents a daemon holds. Built by the client and held as one of its
/// fields, so a caller reaches them by name: `client.agents.create(...)`.
#[derive(Debug, Clone)]
pub struct Agents {
    session: Arc<Session>,
}

impl Agents {
    pub(crate) fn new(session: Arc<Session>) -> Self {
        Self { session }
    }

    pub async fn create(
        &self,
        name: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<AgentInfo, ApiError> {
        let body = CreateAgent {
            name: name.to_string(),
            model: model.map(str::to_string),
            effort: effort.map(str::to_string),
        };
        self.session.send(Method::POST, "/api/agents", &body).await
    }

    /// The agent `id` as it is now, including one that belongs to a parent.
    pub async fn get(&self, agent_id: &str) -> Result<AgentInfo, ApiError> {
        self.session
            .send(Method::GET, &format!("/api/agents/{agent_id}"), &())
            .await
    }

    /// The self ordinary agent `id` keeps: persona and memories.
    pub async fn self_state(&self, id: &str) -> Result<ride_runtime::AgentSelf, ApiError> {
        self.session
            .send(Method::GET, &format!("/api/agents/{id}/self"), &())
            .await
    }

    /// Deletes the agent and its sub-agents: every id deleted.
    pub async fn delete(&self, agent_id: &str) -> Result<Vec<String>, ApiError> {
        self.session
            .send(Method::DELETE, &format!("/api/agents/{agent_id}"), &())
            .await
    }

    /// The top-level Agent's full bundle, as zip bytes.
    pub async fn export(&self, agent_id: &str) -> Result<Vec<u8>, ApiError> {
        self.session
            .bytes(&format!("/api/agents/{agent_id}/export"))
            .await
    }

    /// Every agent as it is now, then each agent again whenever it changes.
    /// It reopens from a snapshot whenever it breaks off, and says so.
    pub fn changes(&self) -> SseStream<AgentChange> {
        self.session.live(|| "/api/agents/events".to_string())
    }

    /// The models an agent can be built from, then again after each reload.
    /// It reopens whenever it breaks off, and says so.
    pub fn watch_models(&self) -> SseStream<Vec<ModelEntry>> {
        self.session.live(|| "/api/models/events".to_string())
    }

    /// Reads the daemon's current model and provider configuration.
    pub async fn config(&self) -> Result<RideConfig, ApiError> {
        self.session.send(Method::GET, "/api/config", &()).await
    }

    /// The daemon's config, as the settings file a person can keep.
    pub async fn export_settings(&self) -> Result<String, ApiError> {
        let config = self.config().await?;
        crate::SettingsFile::of(config)
            .to_json()
            .map_err(ApiError::Other)
    }

    /// Writes a settings file over the daemon's whole config, answering the
    /// models agents may be made on from now on.
    pub async fn import_settings(&self, raw: &str) -> Result<Vec<ModelEntry>, ApiError> {
        let config = crate::SettingsFile::parse(raw).map_err(ApiError::Other)?;
        self.replace_config(&config).await
    }

    /// Writes `config` over the daemon's whole config and reloads the
    /// workspace: what an imported settings file replaces.
    pub async fn replace_config(&self, config: &RideConfig) -> Result<Vec<ModelEntry>, ApiError> {
        self.session.send(Method::PUT, "/api/config", config).await
    }

    /// Writes the sections `patch` names over the daemon's config and reloads
    /// the workspace; what the patch leaves out is kept.
    pub async fn save_config(&self, patch: &RideConfigPatch) -> Result<Vec<ModelEntry>, ApiError> {
        self.session.send(Method::PATCH, "/api/config", patch).await
    }

    /// Has the daemon read its `config.json` again: the models agents are
    /// made on from now on. An idle agent is reloaded on them; a busy one at the next reload.
    pub async fn reload(&self) -> Result<Vec<ModelEntry>, ApiError> {
        self.session
            .send(Method::POST, "/api/config/reload", &())
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usage_shows_what_was_reported_and_the_cache_hit_rate() {
        let reported = Spent {
            input_tokens: Some(1_200),
            output_tokens: Some(800),
            cache_read_tokens: Some(30_000),
            cache_write_tokens: None,
        };
        assert_eq!(usage_parts(&reported).join(" "), "↑1.2k ↓800 R30k CH96.2%");
        let unreported = Spent {
            input_tokens: Some(1_200),
            ..Spent::default()
        };
        assert_eq!(usage_parts(&unreported).join(" "), "↑1.2k");
        assert_eq!(usage_parts(&Spent::default()).join(" "), "");
    }

    #[test]
    fn the_context_is_every_count_last_reported_against_the_window() {
        assert_eq!(context_label_of(None), None);
        let usage = Usage {
            input_tokens: Some(2_000),
            output_tokens: Some(1_000),
            cache_read_tokens: Some(47_000),
            cache_write_tokens: None,
        };
        let context = ContextUsage {
            usage,
            window: Some(200_000),
        };
        assert_eq!(context_label_of(Some(context)).as_deref(), Some("50k/200k"));
        assert_eq!(
            status_label_of(&Spent::default(), Some(context)),
            "50k/200k"
        );
        let spent = Spent {
            input_tokens: Some(1_200),
            ..Spent::default()
        };
        assert_eq!(status_label_of(&spent, Some(context)), "↑1.2k · 50k/200k");
        let no_window = ContextUsage {
            usage,
            window: None,
        };
        assert_eq!(context_label_of(Some(no_window)).as_deref(), Some("50k"));
    }

    #[test]
    fn a_token_count_uses_k_and_m() {
        assert_eq!(token_count(384), "384");
        assert_eq!(token_count(1000), "1k");
        assert_eq!(token_count(31_200), "31.2k");
        assert_eq!(token_count(1_000_000), "1M");
        assert_eq!(token_count(1_560_000), "1.5M");
        assert_eq!(token_count(3_200_000), "3.2M");
    }
}
