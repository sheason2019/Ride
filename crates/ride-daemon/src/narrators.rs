//! Narrator saves, both ends: which exist, their Story, model and decisions,
//! and the stream of their changes.

use crate::agents::ContextUsage;
use crate::http::sse::{heard, ws};
use crate::http::{ApiError, ServeError, Session, SseStream};
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Path, State};
use axum::response::Response;
use axum::routing::{delete, get};
use axum::{Json, Router};
use futures::StreamExt;
use reqwest::Method;
use ride_runtime::store::model::characters;
use ride_runtime::store::model::{agents, stories};
use ride_runtime::{Ride, RideError, Status};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

// ---- the shapes both ends exchange ----

/// A card as a save's listing shows it: enough to describe it, without the
/// reference attachments a card may hold.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CharacterSummary {
    pub id: String,
    pub name: String,
    pub persona: Option<String>,
    pub avatar: Option<String>,
    pub position: i32,
}

impl From<characters::Model> for CharacterSummary {
    fn from(record: characters::Model) -> Self {
        Self {
            id: record.id,
            name: record.name,
            persona: record.persona,
            avatar: record.avatar,
            position: record.position,
        }
    }
}

/// One Narrator save as a listing shows it: its playthrough, the immutable
/// Story it plays, its cast, and what its Narrator is doing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NarratorInfo {
    #[serde(flatten)]
    pub record: agents::Model,
    /// The Story this playthrough plays.
    pub story: stories::Model,
    #[serde(default)]
    pub characters: Vec<CharacterSummary>,
    pub status: Status,
    /// When the save last did something, else when it was made: the time a
    /// card reads.
    pub seen_at: chrono::DateTime<chrono::Utc>,
    /// Whether the Narrator's run waits on a question for the user.
    #[serde(default)]
    pub question: bool,
    /// Whether a run is in flight, and how a stopped one ended.
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub failed: Option<String>,
    #[serde(default)]
    pub interrupted: bool,
    /// What its requests were counted, one block each, and how much of its
    /// context it takes.
    #[serde(default)]
    pub usage_parts: Vec<String>,
    #[serde(default)]
    pub context_label: Option<String>,
    /// What it spent, then how much of its context it takes, as one line.
    #[serde(default)]
    pub status_label: String,
}

impl NarratorInfo {
    /// What a listing row says it is doing.
    pub fn state_label(&self) -> &'static str {
        crate::agents::state_label(&self.status, self.question)
    }

    pub async fn read(workspace: &Ride, record: agents::Model) -> Result<Self, RideError> {
        let narrator = workspace.narrator(&record.id).await?;
        let story_id = record
            .story_id
            .as_deref()
            .ok_or_else(|| RideError::Corrupt(format!("Narrator {} has no Story", record.id)))?;
        let story = workspace.story_record(story_id).await?;
        let config = workspace.settings.config();
        let model = record.model.as_deref().and_then(|name| config.model(name));
        let window = model.and_then(|(_, model)| model.context_length);
        let status = narrator.status();
        let context = narrator
            .context()
            .map(|usage| ContextUsage { usage, window });
        let spent = narrator.spent().await?;
        let last_active = narrator.last_active().await?;
        let run = crate::agents::run_state(status, &spent, context, last_active, record.created_at);
        Ok(Self {
            busy: run.busy,
            failed: run.failed,
            interrupted: run.interrupted,
            usage_parts: run.usage_parts,
            context_label: run.context_label,
            status_label: run.status_label,
            status: run.status,
            seen_at: run.seen_at,
            question: narrator.has_questions(),
            characters: workspace
                .narrator_characters(&record.id)
                .await?
                .into_iter()
                .map(CharacterSummary::from)
                .collect(),
            story,
            record,
        })
    }

    /// The order a listing reads in: the most recently active first, then by
    /// name and id.
    pub(crate) fn listing_order(&self, other: &Self) -> std::cmp::Ordering {
        crate::agents::listing_order(
            (self.seen_at, &self.record.name, &self.record.id),
            (other.seen_at, &other.record.name, &other.record.id),
        )
    }

    pub fn description(&self) -> Option<&str> {
        self.story.description.as_deref().filter(|p| !p.is_empty())
    }
}

/// One step of the workspace's Narrator save stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum NarratorChange {
    Snapshot(Vec<NarratorInfo>),
    Changed(Box<NarratorInfo>),
    Removed(String),
}

impl NarratorChange {
    pub fn apply(&self, narrators: &mut Vec<NarratorInfo>) {
        use crate::agents::{ListChange, apply_list_change};
        match self {
            Self::Snapshot(all) => apply_list_change(
                narrators,
                ListChange::Snapshot(all.clone()),
                |info| &info.record.id,
                NarratorInfo::listing_order,
            ),
            Self::Changed(info) => apply_list_change(
                narrators,
                ListChange::Changed((**info).clone()),
                |info| &info.record.id,
                NarratorInfo::listing_order,
            ),
            Self::Removed(id) => apply_list_change(
                narrators,
                ListChange::Removed(id.clone()),
                |info| &info.record.id,
                NarratorInfo::listing_order,
            ),
        }
    }
}

// ---- the serving end ----

pub(crate) fn routes() -> Router<Arc<Ride>> {
    Router::new()
        .route("/api/narrators/events", get(changes))
        .route("/api/narrators/{id}", delete(delete_narrator))
}

async fn every_narrator(workspace: &Ride) -> Result<Vec<NarratorInfo>, RideError> {
    let mut narrators = Vec::new();
    for record in workspace.narrators().await? {
        match NarratorInfo::read(workspace, record).await {
            Ok(info) => narrators.push(info),
            Err(RideError::UnknownNarrator { .. }) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(narrators)
}

async fn delete_narrator(
    State(workspace): State<Arc<Ride>>,
    Path(id): Path<String>,
) -> Result<Json<String>, ServeError> {
    Ok(Json(workspace.delete_narrator(&id).await?))
}

async fn changes(
    State(workspace): State<Arc<Ride>>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, ServeError> {
    let changed = heard(workspace.changes.subscribe());
    let first = NarratorChange::Snapshot(every_narrator(&workspace).await?);
    let changes = changed.filter_map(move |id| {
        let workspace = workspace.clone();
        async move { change(&workspace, id).await }
    });
    Ok(ws(
        upgrade,
        futures::stream::once(async { first }).chain(changes),
    ))
}

async fn change(workspace: &Ride, id: String) -> Option<NarratorChange> {
    let read = async {
        let record = workspace.narrator_record(&id).await?;
        NarratorInfo::read(workspace, record).await
    };
    match read.await {
        Ok(info) => Some(NarratorChange::Changed(Box::new(info))),
        Err(RideError::UnknownAgent { .. } | RideError::UnknownNarrator { .. }) => {
            if workspace.agent_record(&id).await.is_err() {
                Some(NarratorChange::Removed(id))
            } else {
                None
            }
        }
        Err(err) => {
            eprintln!("warning: read narrator {id}: {err}");
            None
        }
    }
}

// ---- the dialing end ----

#[derive(Debug, Clone)]
pub struct Narrators {
    session: Arc<Session>,
}

impl Narrators {
    pub(crate) fn new(session: Arc<Session>) -> Self {
        Self { session }
    }

    pub async fn delete(&self, narrator_id: &str) -> Result<String, ApiError> {
        self.session
            .send(
                Method::DELETE,
                &format!("/api/narrators/{narrator_id}"),
                &(),
            )
            .await
    }

    pub fn changes(&self) -> SseStream<NarratorChange> {
        self.session.live(|| "/api/narrators/events".to_string())
    }
}
