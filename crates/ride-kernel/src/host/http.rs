//! The Axum gateway's own routes: `/api/auth/*` answered here, and every
//! other authenticated request handed to the connection hub, which upgrades it
//! into a WebSocket or answers 404.
//!
//! Authentication happens before either: the session cookie is checked against
//! the gate, and a mutating request must come from this daemon's origin. What
//! reaches a route — or the hub — has therefore already been admitted.

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::stream::StreamExt;
use std::io::ErrorKind;
use std::net::{SocketAddr, ToSocketAddrs};

use crate::auth::{AuthGate, AuthReply};
use crate::wasm::Orchestrator;

#[derive(Clone)]
struct ServerState {
    orchestrator: Orchestrator,
    stopped: tokio::sync::watch::Receiver<()>,
    auth: AuthGate,
}

/// Binds an Axum TCP/WebSocket server on `bind`: the `/api/auth/*` routes
/// answer directly, and every other authenticated request goes to the
/// connection hub, which upgrades it into a WebSocket or answers 404. Bundle
/// management rides that WebSocket on `kernel::bundles`, so there is no HTTP
/// door for it to knock on any more.
pub async fn serve_orchestrator_http(
    orchestrator: Orchestrator,
    bind: impl ToSocketAddrs,
    auth: AuthGate,
) -> std::io::Result<(SocketAddr, tokio::task::AbortHandle)> {
    let addr = bind
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::new(ErrorKind::InvalidInput, "no bind address resolved"))?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;

    let (alive, stopped) = tokio::sync::watch::channel(());
    let state = ServerState {
        orchestrator,
        stopped: stopped.clone(),
        auth,
    };
    let app = Router::new()
        .route(
            "/api/auth/challenge",
            axum::routing::post(handle_auth_challenge),
        )
        .route("/api/auth/token", axum::routing::post(handle_auth_token))
        .route(
            "/api/bundles/blobs/{sha256}",
            axum::routing::get(handle_bundle_blob),
        )
        .fallback(handle_bus_request)
        .with_state(state);
    let app = app.layer(axum::middleware::from_fn(
        move |req, next: axum::middleware::Next| {
            let mut stopped = stopped.clone();
            async move {
                let resp = tokio::select! {
                    resp = next.run(req) => resp,
                    _ = stopped.changed() => {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                };
                let (parts, body) = resp.into_parts();
                let bytes = body.into_data_stream();
                let stream = async_stream::stream! {
                    tokio::pin!(bytes);
                    loop {
                        tokio::select! {
                            chunk = bytes.next() => match chunk {
                                Some(chunk) => yield chunk,
                                None => break,
                            },
                            _ = stopped.changed() => break,
                        }
                    }
                };
                Response::from_parts(parts, Body::from_stream(stream))
            }
        },
    ));

    let handle = tokio::spawn(async move {
        let _alive = alive;
        use axum::serve::ListenerExt;
        let listener = listener.tap_io(|stream| {
            let _ = stream.set_nodelay(true);
        });
        let _ = axum::serve(listener, app).await;
    })
    .abort_handle();

    Ok((bound, handle))
}

async fn handle_auth_challenge(State(state): State<ServerState>) -> Response {
    auth_reply_response(state.auth.handle_challenge())
}

async fn handle_auth_token(State(state): State<ServerState>, body: axum::body::Bytes) -> Response {
    auth_reply_response(state.auth.handle_token(&body))
}

async fn handle_bundle_blob(
    State(state): State<ServerState>,
    axum::extract::Path(sha256): axum::extract::Path<String>,
    req_headers: HeaderMap,
) -> Response {
    let headers = crate::auth::headers_from_map(&req_headers);
    if let Err((status, reason)) = state.auth.authorize("GET", &headers) {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::UNAUTHORIZED);
        return (status, reason).into_response();
    }
    if !crate::bundle::is_valid_sha256_hex(&sha256) {
        return (StatusCode::BAD_REQUEST, "invalid sha256 digest").into_response();
    }
    let Some(loader) = state.orchestrator.bus().loader() else {
        return (StatusCode::NOT_FOUND, "no bundle loader on this daemon").into_response();
    };
    match loader.client_blob(&sha256) {
        Ok(Some(bytes)) => {
            let content_type = if bytes.starts_with(b"\x1f\x8b") {
                "application/gzip"
            } else if bytes.starts_with(b"PK") {
                "application/zip"
            } else {
                "application/wasm"
            };
            (
                StatusCode::OK,
                [
                    ("content-type", content_type),
                    ("cache-control", "public, max-age=31536000, immutable"),
                ],
                bytes,
            )
                .into_response()
        }
        Ok(None) => (StatusCode::NOT_FOUND, "blob not found").into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err).into_response(),
    }
}

fn auth_reply_response(reply: AuthReply) -> Response {
    let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut headers = HeaderMap::new();
    for (k, v) in reply.headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&v),
        ) {
            headers.insert(name, val);
        }
    }
    (status, headers, reply.body).into_response()
}

async fn handle_bus_request(State(state): State<ServerState>, req: Request<Body>) -> Response {
    let auth = state.auth.clone();
    let orchestrator = state.orchestrator;
    let stopped = state.stopped;
    let mut parts = req.into_parts().0;
    let method = parts.method.as_str().to_string();
    let headers = crate::auth::headers_from_map(&parts.headers);

    if let Err((status, reason)) = auth.authorize(&method, &headers) {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::UNAUTHORIZED);
        return (status, reason).into_response();
    }

    // The upgrade a socket asks for is the hub's to serve: admission,
    // generations, and the goodbye on the way out all live there.
    if let Some(response) = crate::hub::accept(orchestrator, stopped, &headers, &mut parts).await {
        return response;
    }

    (StatusCode::NOT_FOUND, "not found").into_response()
}
