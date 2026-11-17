//! The daemon's code-bundle surface: what a client asks it to install, switch
//! on and off, or remove, and what it answers.
//!
//! This module is a thin door. Every decision — unpack, approve, mount, keep
//! the data — belongs to the kernel, because the kernel is the only place that
//! can refuse to mount. What happens here is the translation: a guest reaches
//! the host through `ride:kernel/ride-module-host`, whose five calls answer
//! JSON text, so this module's job is to hand the bytes or the name over and
//! pass the answer back with a status code.
//!
//! The one thing it does decide is the status code, because a kernel refusal
//! and a transport failure look the same from the guest side: a `bus-error`
//! carries its own `status`, and that is what goes back to the client.

use crate::ride::kernel::ride_module_host;
use crate::ride::kernel::types::BusError;
use crate::server::response::{ServeError, ServerResponse};
use crate::workspace::Ride;

/// The content type of every answer here: the kernel's reports are JSON text.
const JSON: &str = "application/json";

/// The contents of one install request: either the bundle's own bytes (the
/// `application/zip` form) or a pointer for the kernel to fetch. This phase
/// carries bytes only — a URL is refused by the kernel with a sentence saying
/// so, so the shape is shared rather than duplicated.
pub(crate) enum InstallBody {
    Bytes(Vec<u8>),
    Json(String),
}

impl InstallBody {
    /// Read a request body as bytes or as `{...}`. A zip starts with `PK`, and
    /// nothing else does, so the sniff is unambiguous without a header.
    pub(crate) fn sniff(body: Vec<u8>) -> Self {
        if body.starts_with(b"PK") {
            Self::Bytes(body)
        } else {
            Self::Json(String::from_utf8_lossy(&body).into_owned())
        }
    }
}

fn refused(err: BusError) -> ServeError {
    ServeError::InvalidRequest(format!("{}: {}", err.code, err.message))
}

pub(crate) async fn handle_list_bundles() -> Result<ServerResponse, ServeError> {
    let listed = ride_module_host::list_bundles().map_err(refused)?;
    Ok(ServerResponse::bytes(200, JSON, listed.into_bytes()))
}

pub(crate) async fn handle_install_bundle(
    _workspace: &Ride,
    body: InstallBody,
    approve: &[String],
) -> Result<ServerResponse, ServeError> {
    match body {
        InstallBody::Bytes(zip) => {
            let report = ride_module_host::install_bundle(zip, approve.to_vec())
                .await
                .map_err(refused)?;
            Ok(ServerResponse::bytes(200, JSON, report.into_bytes()))
        }
        InstallBody::Json(raw) => {
            // The JSON form names an artifact to fetch. That path is not in
            // this phase; the kernel says so, and this module does not pretend
            // to understand the body.
            let url = serde_json::from_str::<serde_json::Value>(&raw)
                .ok()
                .and_then(|value| {
                    value
                        .get("url")
                        .and_then(|url| url.as_str())
                        .map(str::to_string)
                })
                .ok_or_else(|| {
                    ServeError::InvalidRequest(
                        "an install body is either the bundle's zip or {\"url\": \"…\"}".into(),
                    )
                })?;
            let report = ride_module_host::install_bundle_from(url, approve.to_vec())
                .await
                .map_err(refused)?;
            Ok(ServerResponse::bytes(200, JSON, report.into_bytes()))
        }
    }
}

pub(crate) async fn handle_set_enabled(
    name: &str,
    enabled: bool,
) -> Result<ServerResponse, ServeError> {
    let report = ride_module_host::set_enabled(name.to_string(), enabled)
        .await
        .map_err(refused)?;
    Ok(ServerResponse::bytes(200, JSON, report.into_bytes()))
}

pub(crate) async fn handle_remove_bundle(
    name: &str,
    purge: bool,
) -> Result<ServerResponse, ServeError> {
    ride_module_host::remove_bundle(name.to_string(), purge)
        .await
        .map_err(refused)?;
    Ok(ServerResponse::json(
        200,
        &serde_json::json!({ "removed": name }),
    ))
}

/// The approvals a request carries, from `?approve=host_fs,host_exec`.
pub(crate) fn approve_param(query: &str) -> Vec<String> {
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix("approve="))
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// What a caller asked to be removed: `?purge=true` deletes the data too.
pub(crate) fn purge_param(query: &str) -> bool {
    query
        .split('&')
        .any(|pair| matches!(pair, "purge=true" | "purge=1" | "purge" | "purge=yes"))
}

/// The query string of a request path, without the `?`.
pub(crate) fn query_of(path: &str) -> &str {
    path.split_once('?').map_or("", |(_, query)| query)
}

/// The path of a request, without its query string.
pub(crate) fn path_of(path: &str) -> &str {
    path.split_once('?').map_or(path, |(path, _)| path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zip_body_is_told_apart_by_its_first_two_bytes() {
        assert!(matches!(
            InstallBody::sniff(b"PK\x03\x04rest".to_vec()),
            InstallBody::Bytes(_)
        ));
        assert!(matches!(
            InstallBody::sniff(br#"{"url":"http://x"}"#.to_vec()),
            InstallBody::Json(_)
        ));
    }

    #[test]
    fn approvals_are_a_comma_list_and_nothing_else() {
        assert_eq!(approve_param(""), Vec::<String>::new());
        assert_eq!(approve_param("approve="), Vec::<String>::new());
        assert_eq!(
            approve_param("approve=host_fs,host_exec"),
            vec!["host_fs".to_string(), "host_exec".to_string()]
        );
        assert_eq!(
            approve_param("x=1&approve=host_net&y=2"),
            vec!["host_net".to_string()]
        );
    }

    #[test]
    fn purge_is_the_only_thing_that_deletes_data() {
        assert!(!purge_param(""));
        assert!(!purge_param("purge=false"));
        assert!(purge_param("purge=true"));
        assert!(purge_param("purge"));
    }

    #[test]
    fn a_path_and_its_query_are_split_at_the_question_mark() {
        assert_eq!(query_of("/api/bundles/x?purge=true"), "purge=true");
        assert_eq!(query_of("/api/bundles/x"), "");
        assert_eq!(path_of("/api/bundles/x?purge=true"), "/api/bundles/x");
    }
}
