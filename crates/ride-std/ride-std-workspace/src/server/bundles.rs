//! Portable Agent bundles, both ends of `/api/bundles/import` and
//! `/api/agents/{id}/export`.

use crate::server::response::{ServeError, ServerResponse};
use crate::workspace::Ride;

const MAX_IMPORT_BYTES: usize = 512 * 1024 * 1024;

pub(crate) async fn handle_export_agent(
    ride: &Ride,
    id: &str,
) -> Result<ServerResponse, ServeError> {
    Ok(ServerResponse::bytes(
        200,
        "application/zip",
        crate::workspace::ride::bundle::export_agent(ride, id).await?,
    ))
}

pub(crate) async fn handle_import_bundle(
    ride: &Ride,
    body: Vec<u8>,
) -> Result<ServerResponse, ServeError> {
    if body.len() > MAX_IMPORT_BYTES {
        return Err(ServeError::InvalidRequest("bundle exceeds max size".into()));
    }
    Ok(ServerResponse::json(
        200,
        &crate::workspace::ride::bundle::import_bundle(ride, body).await?,
    ))
}
