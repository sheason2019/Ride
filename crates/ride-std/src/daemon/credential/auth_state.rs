//! The daemon's side of access: cookie verification and origin CSRF check.

use super::challenge::Challenges;
use super::secret::Kept;
use super::{CredentialError, TokenIssuer};
use crate::daemon::RidePaths;
use std::sync::{Arc, RwLock};

pub const SESSION_COOKIE: &str = "ride_session";

#[derive(Clone)]
pub struct AuthState {
    pub(super) issuer: Arc<TokenIssuer>,
    remote: Arc<RwLock<Option<Arc<Kept>>>>,
    pub(super) challenges: Arc<Challenges>,
}

impl AuthState {
    pub fn open(paths: &RidePaths) -> Result<Self, CredentialError> {
        Ok(Self {
            issuer: Arc::new(TokenIssuer::new(&paths.jwt_key())?),
            remote: Arc::default(),
            challenges: Arc::default(),
        })
    }

    pub async fn admit(&self, secret: Option<String>) -> Result<(), CredentialError> {
        let kept = match secret {
            Some(secret) => Some(Arc::new(Kept::of(&secret)?)),
            None => None,
        };
        *self.remote.write().unwrap_or_else(|e| e.into_inner()) = kept;
        Ok(())
    }

    pub(super) fn kept(&self) -> Option<Arc<Kept>> {
        self.remote
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn authorize(
        &self,
        method: &str,
        headers: &[(String, String)],
    ) -> Result<(), &'static str> {
        let token = session_token(headers);
        match token.map(|token| self.issuer.verify_access(token)) {
            Some(Ok(())) => {}
            _ => {
                return Err(
                    "unauthorized: present the session cookie; prove the daemon's secret to be issued one",
                );
            }
        }
        if !safe(method) && !same_origin(headers) {
            return Err("forbidden: a mutating request must come from this daemon's origin");
        }
        Ok(())
    }
}

pub fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

pub fn session_token(headers: &[(String, String)]) -> Option<&str> {
    header_value(headers, "cookie").and_then(|cookies| {
        cookies.split(';').find_map(|cookie| {
            let (name, value) = cookie.trim().split_once('=')?;
            (name == SESSION_COOKIE).then_some(value)
        })
    })
}

pub fn session_cookie(token: &str, max_age: std::time::Duration) -> String {
    format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}",
        max_age.as_secs()
    )
}

fn safe(method: &str) -> bool {
    matches!(
        method.to_ascii_uppercase().as_str(),
        "GET" | "HEAD" | "OPTIONS"
    )
}

fn same_origin(headers: &[(String, String)]) -> bool {
    let Some(origin) = header_value(headers, "origin") else {
        return true;
    };
    let Some(host) = header_value(headers, "host") else {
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

    fn headers(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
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
