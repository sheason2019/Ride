//! The daemon's side of access: the middleware every route but health sits
//! behind.

use super::challenge::Challenges;
use super::secret::Kept;
use super::{CredentialError, TokenIssuer};
use crate::RidePaths;
use axum::extract::State;
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::sync::{Arc, RwLock};

/// The cookie a session travels in. Browsers attach it to images and event
/// streams, which cannot carry an authorization header.
pub const SESSION_COOKIE: &str = "ride_session";

/// The daemon's auth: the key its access tokens are signed and checked with,
/// and what a client elsewhere answers to be issued one.
#[derive(Clone)]
pub struct AuthState {
    pub(super) issuer: Arc<TokenIssuer>,
    remote: Arc<RwLock<Option<Arc<Kept>>>>,
    pub(super) challenges: Arc<Challenges>,
}

impl AuthState {
    /// The signing key under `paths`, minted there on first boot. No token
    /// is issued for a secret until one is [admitted](Self::admit).
    pub fn open(paths: &RidePaths) -> Result<Self, CredentialError> {
        Ok(Self {
            issuer: Arc::new(TokenIssuer::new(&paths.jwt_key())?),
            remote: Arc::default(),
            challenges: Arc::default(),
        })
    }

    /// Issues tokens for `secret` from now on, or for none without one:
    /// what `config.json` says, at start and at each reload.
    pub async fn admit(&self, secret: Option<String>) -> Result<(), CredentialError> {
        let kept = match secret {
            Some(secret) => Some(Arc::new(
                tokio::task::spawn_blocking(move || Kept::of(&secret))
                    .await
                    .map_err(|e| CredentialError::Secret(e.to_string()))??,
            )),
            None => None,
        };
        *self.remote.write().unwrap_or_else(|e| e.into_inner()) = kept;
        Ok(())
    }

    /// The secret tokens are issued for, as held; None while there is none.
    pub(super) fn kept(&self) -> Option<Arc<Kept>> {
        self.remote
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Checks a request's session: a signed access token in the session
    /// cookie, and nothing else. A cookie on `127.0.0.1` is shared by every
    /// port, so a mutating request that names another origin is refused.
    pub fn authorize(&self, req: &axum::extract::Request) -> Result<(), &'static str> {
        let token = session_token(req.headers());
        match token.map(|token| self.issuer.verify_access(token)) {
            Some(Ok(())) => {}
            _ => {
                return Err(
                    "unauthorized: present the session cookie; prove the daemon's secret to be issued one",
                );
            }
        }
        if !safe(req.method()) && !same_origin(req.headers()) {
            return Err("forbidden: a mutating request must come from this daemon's origin");
        }
        Ok(())
    }
}

/// Lets a request through with a valid session cookie, and nothing through
/// without one.
pub async fn auth_middleware(
    State(state): State<AuthState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    match state.authorize(&req) {
        Ok(()) => next.run(req).await,
        Err(reason) => (StatusCode::UNAUTHORIZED, reason).into_response(),
    }
}

/// The session cookie's value: the access token a client presents.
pub fn session_token(headers: &header::HeaderMap) -> Option<&str> {
    headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|cookies| {
            cookies.split(';').find_map(|cookie| {
                let (name, value) = cookie.trim().split_once('=')?;
                (name == SESSION_COOKIE).then_some(value)
            })
        })
}

/// The `Set-Cookie` a session is issued as: script-unreadable, attached only
/// to this daemon's origin, and never sent by a cross-site page.
pub fn session_cookie(token: &str, max_age: std::time::Duration) -> String {
    format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}",
        max_age.as_secs()
    )
}

fn safe(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

/// Whether an `Origin`, when present, names this request's own authority.
/// Native clients send none; browsers always send one for a mutating request.
fn same_origin(headers: &header::HeaderMap) -> bool {
    let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
    else {
        return true;
    };
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let Some(authority) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false;
    };
    authority.trim_end_matches('/') == host
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(
                header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    #[test]
    fn the_session_cookie_is_found_among_others() {
        let map = headers(&[("cookie", "theme=dark; ride_session=a.b.c; other=1")]);
        assert_eq!(session_token(&map), Some("a.b.c"));
        assert_eq!(session_token(&headers(&[("cookie", "theme=dark")])), None);
    }

    #[test]
    fn a_mutating_request_must_come_from_this_origin() {
        let own = headers(&[
            ("host", "127.0.0.1:17433"),
            ("origin", "http://127.0.0.1:17433"),
        ]);
        assert!(same_origin(&own));
        let sibling = headers(&[
            ("host", "127.0.0.1:17433"),
            ("origin", "http://127.0.0.1:3000"),
        ]);
        assert!(!same_origin(&sibling));
        assert!(same_origin(&headers(&[("host", "127.0.0.1:17433")])));
    }
}
