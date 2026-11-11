//! Portable Story and Agent bundles, both ends.

use crate::daemon::http::{ApiError, ServeError, ServerResponse, Session};
use crate::runtime::{ImportSummary, Ride};
use std::sync::Arc;

const MAX_IMPORT_BYTES: usize = 512 * 1024 * 1024;

pub(crate) async fn handle_export_story(
    workspace: &Ride,
    id: &str,
) -> Result<ServerResponse, ServeError> {
    Ok(ServerResponse::bytes(
        200,
        "application/zip",
        workspace.export_story(id).await?,
    ))
}

pub(crate) async fn handle_export_agent(
    workspace: &Ride,
    id: &str,
) -> Result<ServerResponse, ServeError> {
    Ok(ServerResponse::bytes(
        200,
        "application/zip",
        workspace.export_agent(id).await?,
    ))
}

pub(crate) async fn handle_import_bundle(
    workspace: &Ride,
    body: Vec<u8>,
) -> Result<ServerResponse, ServeError> {
    if body.len() > MAX_IMPORT_BYTES {
        return Err(ServeError::InvalidRequest("bundle exceeds max size".into()));
    }
    Ok(ServerResponse::json(
        200,
        &workspace.import_bundle(body).await?,
    ))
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
