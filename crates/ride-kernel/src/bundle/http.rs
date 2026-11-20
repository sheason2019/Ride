//! The code bundle door, native: the HTTP routes a client talks to install,
//! list, toggle, and remove code bundles, and the `/api/version` report that
//! says which engine is actually running.
//!
//! This used to be a guest's job: `ride-std` reached back through
//! `ride-module-host`'s five calls and the kernel did the work unseen. The
//! door moved into the kernel because the kernel is where the authority
//! already lived — the loader, the table, and the auth gate are all here —
//! and a guest route meant the daemon answered "install this" only through
//! the very component being replaced. Now the routes are ordinary Axum, the
//! caller is authenticated by the same [`AuthGate`] the rest of the daemon
//! answers to, and a swap no longer has to survive its own install path.
//!
//! Errors are `400` with `{"error": …}`; refusals of the caller itself are
//! the auth gate's own statuses. The JSON answers are the loader's reports
//! passed through: the shapes belong to `bundle::install`, not to HTTP.

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{DefaultBodyLimit, Path, RawQuery, State};
use axum::http::{Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::auth::AuthGate;
use crate::bundle::{MAX_BUNDLE_ARTIFACT_BYTES, ModuleLoader};
use crate::wasm::{DangerousPermission, EngineIdentity, Orchestrator};

/// What the handlers read: the table to ask what is running, and the gate
/// that decides who may ask.
#[derive(Clone)]
struct BundleHttpState {
    orchestrator: Orchestrator,
    auth: AuthGate,
}

/// The six routes, every one of them behind the session check. `/api/auth/*`
/// stays outside: a caller without a session is exactly who those exist for.
pub(crate) fn routes(orchestrator: Orchestrator, auth: AuthGate) -> Router {
    let state = BundleHttpState { orchestrator, auth };
    Router::new()
        .route("/api/version", axum::routing::get(handle_version))
        .route("/api/bundles", axum::routing::get(handle_list))
        .route(
            "/api/bundles/install",
            axum::routing::post(handle_install)
                .layer(DefaultBodyLimit::max(MAX_BUNDLE_ARTIFACT_BYTES)),
        )
        .route(
            "/api/bundles/{name}/enable",
            axum::routing::post(handle_enable),
        )
        .route(
            "/api/bundles/{name}/disable",
            axum::routing::post(handle_disable),
        )
        .route("/api/bundles/{name}", axum::routing::delete(handle_remove))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_auth,
        ))
        .with_state(state)
}

/// The session check every route here answers through. A failure is the
/// gate's own status with its sentence, spelled as JSON like every other
/// answer on this surface.
async fn require_auth(
    State(state): State<BundleHttpState>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let method = req.method().as_str().to_string();
    let headers: Vec<(String, String)> = req
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            Some((name.as_str().to_string(), value.to_str().ok()?.to_string()))
        })
        .collect();
    if let Err((status, reason)) = state.auth.authorize(&method, &headers) {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::UNAUTHORIZED);
        return (status, Json(json!({ "error": reason }))).into_response();
    }
    next.run(req).await
}

/// The one error shape on this surface: the loader said no, and the caller
/// reads why in `error`.
fn refused(message: impl Into<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": message.into() })),
    )
        .into_response()
}

/// What a handler says when the bus has no install surface. A `Bus` built by
/// hand (a test, a client-side orchestrator) has no disk to install onto.
const NO_LOADER: &str = "this bus cannot install bundles: it was built without a loader";

/// Every handler's first step: the loader, whose absence one `refused` names.
fn loader_of(state: &BundleHttpState) -> Option<Arc<ModuleLoader>> {
    state.orchestrator.bus().loader()
}

fn ok_json(value: serde_json::Value) -> Response {
    (StatusCode::OK, Json(value)).into_response()
}

/// What is running, what is on disk, and what each bundle's record says — the
/// report `ride doctor` is built from. The running half comes off the table
/// (a swap changed it under the daemon, and the table knows); the disk half
/// is the file an install unpacks to, present or not; the listing is the
/// loader's own, with `enabled` corrected to what is really mounted.
async fn handle_version(State(state): State<BundleHttpState>) -> Response {
    let Some(loader) = loader_of(&state) else {
        return refused(NO_LOADER);
    };
    let engine = state.orchestrator.bus().running_engine();
    // `installed` hits only when every declared file is in place: a
    // half-written engine is not one the next boot could run, and `ride
    // doctor` should not call it one. The path it names is the primary
    // artifact, exactly as it named the one file when an engine was one file.
    let installed = crate::host::installed_ride_std_dir(loader.context().paths.root()).map(
        |dir| json!({ "path": dir.join(crate::host::primary_wasm_file()).display().to_string() }),
    );
    let bundles = match loader.list() {
        Ok(states) => json!(states),
        // The listing failing is not a failed request: the engine halves of
        // this report still answer, and `ride doctor` reads the error out of
        // `bundles` as its own finding rather than losing the whole check.
        Err(message) => json!({ "error": message }),
    };
    ok_json(json!({
        "engine": engine.as_ref().map(engine_json),
        "installed": installed,
        "bundles": bundles,
    }))
}

fn engine_json(engine: &EngineIdentity) -> serde_json::Value {
    json!({
        "source": engine.source,
        "path": engine.path,
    })
}

/// Every installed bundle, with its `state.json` fields.
async fn handle_list(State(state): State<BundleHttpState>) -> Response {
    let Some(loader) = loader_of(&state) else {
        return refused(NO_LOADER);
    };
    match loader.list() {
        Ok(states) => ok_json(json!(states)),
        Err(message) => refused(message),
    }
}

/// Install the bundle in the body's zip bytes. `?approve=` names the
/// dangerous permissions the caller has the user's consent for; anything
/// declared but not approved lands on disk without being mounted, and the
/// report's `pending` list says which.
///
/// A body that is not a zip — the JSON `{"url": …}` form — is refused: the
/// download path does not exist yet, and making that up here would answer
/// success for an install that never happened.
async fn handle_install(
    State(state): State<BundleHttpState>,
    RawQuery(query): RawQuery,
    body: axum::body::Bytes,
) -> Response {
    let approve = match approve_permissions(approve_param(query.as_deref().unwrap_or_default())) {
        Ok(approve) => approve,
        Err(message) => return refused(message),
    };
    let Some(loader) = loader_of(&state) else {
        return refused(NO_LOADER);
    };
    if !body.starts_with(b"PK") {
        // A zip starts with `PK`, and nothing else does, so the sniff is
        // unambiguous without a content-type header.
        let named_url = serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .is_some_and(|value| value.get("url").and_then(|url| url.as_str()).is_some());
        return refused(if named_url {
            "not in this phase: installing from a URL lands with the download path; hand over the bundle's bytes instead"
        } else {
            "an install body is either the bundle's zip or {\"url\": \"…\"}"
        });
    }
    let bus = state.orchestrator.bus();
    match loader.install(&bus, &body, &approve).await {
        Ok(report) => ok_json(json!(report)),
        Err(message) => refused(message),
    }
}

/// Turn an installed bundle on or off. Enabling one whose declared
/// permissions are not all approved refuses rather than running it.
async fn handle_enable(State(state): State<BundleHttpState>, Path(name): Path<String>) -> Response {
    set_enabled(&state, &name, true).await
}

async fn handle_disable(
    State(state): State<BundleHttpState>,
    Path(name): Path<String>,
) -> Response {
    set_enabled(&state, &name, false).await
}

async fn set_enabled(state: &BundleHttpState, name: &str, enabled: bool) -> Response {
    let Some(loader) = loader_of(state) else {
        return refused(NO_LOADER);
    };
    let bus = state.orchestrator.bus();
    match loader.set_enabled(&bus, name, enabled).await {
        Ok(report) => ok_json(json!(report)),
        Err(message) => refused(message),
    }
}

/// Unmount a bundle and delete its code, keeping its data unless `?purge`.
async fn handle_remove(
    State(state): State<BundleHttpState>,
    Path(name): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let Some(loader) = loader_of(&state) else {
        return refused(NO_LOADER);
    };
    let purge = purge_param(query.as_deref().unwrap_or_default());
    let bus = state.orchestrator.bus();
    match loader.remove(&bus, &name, purge).await {
        Ok(()) => ok_json(json!({ "removed": name })),
        Err(message) => refused(message),
    }
}

/// The approved permissions a caller named, by the spelling a manifest uses.
/// An unknown name is refused rather than ignored: a caller that asked to
/// approve `host_disk` and got a silent no would believe it had been approved.
fn approve_permissions(names: Vec<String>) -> Result<Vec<DangerousPermission>, String> {
    let mut approved = Vec::with_capacity(names.len());
    for name in names {
        let permission = match name.as_str() {
            "host_fs" => DangerousPermission::HostFs,
            "host_exec" => DangerousPermission::HostExec,
            "host_env" => DangerousPermission::HostEnv,
            "host_net" => DangerousPermission::HostNet,
            other => {
                return Err(format!(
                    "`{other}` is not a dangerous permission: expected host_fs, host_exec, host_env, or host_net"
                ));
            }
        };
        if !approved.contains(&permission) {
            approved.push(permission);
        }
    }
    Ok(approved)
}

/// The approvals a request carries, from `?approve=host_fs,host_exec`.
fn approve_param(query: &str) -> Vec<String> {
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
fn purge_param(query: &str) -> bool {
    query
        .split('&')
        .any(|pair| matches!(pair, "purge=true" | "purge=1" | "purge" | "purge=yes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_permission_name_is_refused_rather_than_ignored() {
        // A caller that asked to approve `host_disk` and got a silent no would
        // believe it had been approved.
        let err = approve_permissions(vec!["host_disk".into()]).expect_err("unknown");
        assert!(err.contains("host_disk"), "{err}");
        assert_eq!(
            approve_permissions(vec!["host_fs".into(), "host_fs".into()]).expect("known"),
            vec![DangerousPermission::HostFs],
            "a repeated approval is one approval"
        );
        assert!(
            approve_permissions(vec![
                "host_fs".into(),
                "host_exec".into(),
                "host_env".into(),
                "host_net".into()
            ])
            .expect("all four")
            .len()
                == 4
        );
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
}
