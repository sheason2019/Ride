//! The Story archive, both ends: server handlers and [`Stories`] client.

use crate::daemon::http::sse::{heard, json_stream};
use crate::daemon::http::{ApiError, ServeError, ServerResponse, Session, SseStream};
use crate::daemon::narrators::NarratorInfo;
use crate::runtime::store::model::stories;
use crate::runtime::{Ride, RideError};
use futures::StreamExt;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoryInfo {
    #[serde(flatten)]
    pub record: stories::Model,
    pub seen_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartNarrator {
    #[serde(default)]
    pub model: Option<String>,
}

const MAX_BODY_BYTES: usize = 1024 * 1024;

async fn every_story(workspace: &Ride) -> Result<Vec<StoryInfo>, RideError> {
    Ok(workspace
        .stories()
        .await?
        .into_iter()
        .map(|record| StoryInfo {
            seen_at: record.created_at.with_timezone(&chrono::Utc),
            record,
        })
        .collect())
}

pub(crate) async fn ws_changes(
    workspace: Arc<Ride>,
) -> Result<BoxStream<'static, String>, ServeError> {
    let changed = heard(workspace.story_changes.subscribe());
    let first = every_story(&workspace).await?;
    let changes = changed.filter_map(move |_| {
        let workspace = workspace.clone();
        async move {
            match every_story(&workspace).await {
                Ok(list) => Some(list),
                Err(err) => {
                    eprintln!("warning: list stories: {err}");
                    None
                }
            }
        }
    });
    Ok(json_stream(
        futures::stream::once(async { first }).chain(changes),
    ))
}

pub(crate) async fn handle_start_narrator(
    workspace: &Ride,
    id: &str,
    body: &[u8],
) -> Result<ServerResponse, ServeError> {
    if body.len() > MAX_BODY_BYTES {
        return Err(ServeError::InvalidRequest("request body too large".into()));
    }
    let body: StartNarrator = ServeError::parse_json(body)?;
    let model = body
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty());
    let record = workspace.start_narrator(id, model).await?;
    Ok(ServerResponse::json(
        200,
        &NarratorInfo::read(workspace, record).await?,
    ))
}

pub(crate) async fn handle_delete_story(
    workspace: &Ride,
    id: &str,
) -> Result<ServerResponse, ServeError> {
    Ok(ServerResponse::json(
        200,
        &workspace.delete_story(id).await?,
    ))
}

#[derive(Debug, Clone)]
pub struct Stories {
    session: Arc<Session>,
}

impl Stories {
    pub(crate) fn new(session: Arc<Session>) -> Self {
        Self { session }
    }

    pub fn changes(&self) -> SseStream<Vec<StoryInfo>> {
        self.session.live(|| "/api/stories/events".to_string())
    }

    pub async fn start_narrator(
        &self,
        story_id: &str,
        model: Option<&str>,
    ) -> Result<NarratorInfo, ApiError> {
        self.session
            .send(
                "POST",
                &format!("/api/stories/{story_id}/narrators"),
                &StartNarrator {
                    model: model.map(str::to_string),
                },
            )
            .await
    }

    pub async fn delete(&self, story_id: &str) -> Result<String, ApiError> {
        self.session
            .send("DELETE", &format!("/api/stories/{story_id}"), &())
            .await
    }

    pub async fn export(&self, story_id: &str) -> Result<Vec<u8>, ApiError> {
        self.session
            .bytes(&format!("/api/stories/{story_id}/export"))
            .await
    }
}
