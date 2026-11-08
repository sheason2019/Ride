//! The Story archive, both ends: the published Stories a client lists, the
//! Narrator saves started from one, and deleting a Story with all its saves.

use crate::http::extract::BodyJson;
use crate::http::sse::{heard, ws};
use crate::http::{ApiError, ServeError, Session, SseStream};
use crate::narrators::NarratorInfo;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures::StreamExt;
use reqwest::Method;
use ride_runtime::Ride;
use ride_runtime::RideError;
use ride_runtime::store::model::stories;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

// ---- the shapes both ends exchange ----

/// One Story archive: a published, immutable script.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoryInfo {
    #[serde(flatten)]
    pub record: stories::Model,
    /// When the Story was made: the time a card reads until a save plays it.
    pub seen_at: chrono::DateTime<chrono::Utc>,
}

/// The model a new Narrator save runs on.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartNarrator {
    #[serde(default)]
    pub model: Option<String>,
}

// ---- the serving end ----

const MAX_BODY_BYTES: usize = 1024 * 1024;

pub(crate) fn routes() -> Router<Arc<Ride>> {
    Router::new()
        .route("/api/stories/events", get(changes))
        .route(
            "/api/stories/{id}/narrators",
            post(start_narrator).layer(DefaultBodyLimit::max(MAX_BODY_BYTES)),
        )
        .route("/api/stories/{id}", delete(delete_story))
}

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

async fn changes(
    State(workspace): State<Arc<Ride>>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, ServeError> {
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
    Ok(ws(
        upgrade,
        futures::stream::once(async { first }).chain(changes),
    ))
}

async fn start_narrator(
    State(workspace): State<Arc<Ride>>,
    Path(id): Path<String>,
    BodyJson(body): BodyJson<StartNarrator>,
) -> Result<Json<NarratorInfo>, ServeError> {
    let model = body
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty());
    let record = workspace.start_narrator(&id, model).await?;
    Ok(Json(NarratorInfo::read(&workspace, record).await?))
}

async fn delete_story(
    State(workspace): State<Arc<Ride>>,
    Path(id): Path<String>,
) -> Result<Json<String>, ServeError> {
    Ok(Json(workspace.delete_story(&id).await?))
}

// ---- the dialing end ----

#[derive(Debug, Clone)]
pub struct Stories {
    session: Arc<Session>,
}

impl Stories {
    pub(crate) fn new(session: Arc<Session>) -> Self {
        Self { session }
    }

    /// The published Stories, again whenever one is published or removed.
    pub fn changes(&self) -> SseStream<Vec<StoryInfo>> {
        self.session.live(|| "/api/stories/events".to_string())
    }

    /// Starts a new Narrator save over Story `story_id`.
    pub async fn start_narrator(
        &self,
        story_id: &str,
        model: Option<&str>,
    ) -> Result<NarratorInfo, ApiError> {
        self.session
            .send(
                Method::POST,
                &format!("/api/stories/{story_id}/narrators"),
                &StartNarrator {
                    model: model.map(str::to_string),
                },
            )
            .await
    }

    /// Deletes the Story, every Narrator save it holds, and its script.
    pub async fn delete(&self, story_id: &str) -> Result<String, ApiError> {
        self.session
            .send(Method::DELETE, &format!("/api/stories/{story_id}"), &())
            .await
    }

    /// The Story's full bundle, as zip bytes.
    pub async fn export(&self, story_id: &str) -> Result<Vec<u8>, ApiError> {
        self.session
            .bytes(&format!("/api/stories/{story_id}/export"))
            .await
    }
}
