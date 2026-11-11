//! Narrator saves, both ends: server handlers and [`Narrators`] client.

use crate::daemon::agents::ContextUsage;
use crate::daemon::http::sse::{heard, json_stream};
use crate::daemon::http::{ApiError, ServeError, ServerResponse, Session, SseStream};
use crate::runtime::store::model::characters;
use crate::runtime::store::model::{agents, stories};
use crate::runtime::{Ride, RideError, Status};
use futures::StreamExt;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NarratorInfo {
    #[serde(flatten)]
    pub record: agents::Model,
    pub story: stories::Model,
    #[serde(default)]
    pub characters: Vec<CharacterSummary>,
    pub status: Status,
    pub seen_at: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub failed: Option<String>,
    #[serde(default)]
    pub interrupted: bool,
    #[serde(default)]
    pub usage_parts: Vec<String>,
    #[serde(default)]
    pub context_label: Option<String>,
    #[serde(default)]
    pub status_label: String,
}

impl NarratorInfo {
    pub fn state_label(&self) -> &'static str {
        crate::daemon::agents::state_label(&self.status)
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
        let run = crate::daemon::agents::run_state(
            status,
            &spent,
            context,
            last_active,
            record.created_at,
        );
        Ok(Self {
            busy: run.busy,
            failed: run.failed,
            interrupted: run.interrupted,
            usage_parts: run.usage_parts,
            context_label: run.context_label,
            status_label: run.status_label,
            status: run.status,
            seen_at: run.seen_at,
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

    pub(crate) fn listing_order(&self, other: &Self) -> std::cmp::Ordering {
        crate::daemon::agents::listing_order(
            (self.seen_at, &self.record.name, &self.record.id),
            (other.seen_at, &other.record.name, &other.record.id),
        )
    }

    pub fn description(&self) -> Option<&str> {
        self.story.description.as_deref().filter(|p| !p.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum NarratorChange {
    Snapshot(Vec<NarratorInfo>),
    Changed(Box<NarratorInfo>),
    Removed(String),
}

impl NarratorChange {
    pub fn apply(&self, narrators: &mut Vec<NarratorInfo>) {
        use crate::daemon::agents::{ListChange, apply_list_change};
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

pub(crate) async fn handle_delete_narrator(
    workspace: &Ride,
    id: &str,
) -> Result<ServerResponse, ServeError> {
    Ok(ServerResponse::json(
        200,
        &workspace.delete_narrator(id).await?,
    ))
}

pub(crate) async fn ws_changes(
    workspace: Arc<Ride>,
) -> Result<BoxStream<'static, String>, ServeError> {
    let changed = heard(workspace.changes.subscribe());
    let first = NarratorChange::Snapshot(every_narrator(&workspace).await?);
    let changes = changed.filter_map(move |id| {
        let workspace = workspace.clone();
        async move { change(&workspace, id).await }
    });
    Ok(json_stream(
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
            .send("DELETE", &format!("/api/narrators/{narrator_id}"), &())
            .await
    }

    pub fn changes(&self) -> SseStream<NarratorChange> {
        self.session.live(|| "/api/narrators/events".to_string())
    }
}
