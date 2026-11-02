//! Portable Story and Agent bundles, both ends: zip bytes to and from the
//! client, never a daemon file path.

use crate::http::{ApiError, ServeError, Session};
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::HeaderValue;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ride_runtime::{ImportSummary, Ride};
use std::sync::Arc;

const MAX_IMPORT_BYTES: usize = 512 * 1024 * 1024;

pub(crate) fn routes() -> Router<Arc<Ride>> {
    Router::new()
        .route("/api/stories/{id}/export", get(export_story))
        .route("/api/agents/{id}/export", get(export_agent))
        .route(
            "/api/bundles/import",
            post(import_bundle).layer(DefaultBodyLimit::max(MAX_IMPORT_BYTES)),
        )
}

async fn export_story(
    State(workspace): State<Arc<Ride>>,
    Path(id): Path<String>,
) -> Result<Response, ServeError> {
    Ok(zip(workspace.export_story(&id).await?))
}

async fn export_agent(
    State(workspace): State<Arc<Ride>>,
    Path(id): Path<String>,
) -> Result<Response, ServeError> {
    Ok(zip(workspace.export_agent(&id).await?))
}

async fn import_bundle(
    State(workspace): State<Arc<Ride>>,
    body: Bytes,
) -> Result<Json<ImportSummary>, ServeError> {
    Ok(Json(workspace.import_bundle(body.to_vec()).await?))
}

fn zip(bytes: Vec<u8>) -> Response {
    let mut response = Response::new(Body::from(bytes));
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    response.into_response()
}

#[derive(Debug, Clone)]
pub struct Bundles {
    session: Arc<Session>,
}

impl Bundles {
    pub(crate) fn new(session: Arc<Session>) -> Self {
        Self { session }
    }

    pub async fn import(&self, bytes: Vec<u8>) -> Result<ImportSummary, ApiError> {
        self.session.post_bytes("/api/bundles/import", bytes).await
    }
}
