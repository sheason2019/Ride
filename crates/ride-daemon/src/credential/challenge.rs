//! Where a client elsewhere is issued an access token: it asks for a nonce,
//! answers it with a proof that it knows the secret, and is handed a token.
//! A nonce answers once and not for long; a run of wrong answers shuts the
//! door for a while.

use super::auth_state::session_cookie;
use super::secret::{Stretch, proves};
use super::{AuthState, CredentialError};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use base64::engine::Engine;
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a token issued for the secret lives.
pub const ISSUED_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// How long a nonce can be answered.
const NONCE_TTL: Duration = Duration::from_secs(60);

/// The most nonces waiting for an answer; asking past it drops the oldest.
const NONCES_HELD: usize = 32;

/// Wrong answers within [`FAILURE_WINDOW`] that shut the door until the
/// oldest of them leaves it.
const FAILURES_ALLOWED: usize = 10;
const FAILURE_WINDOW: Duration = Duration::from_secs(60);

/// The nonces waiting for an answer, and the wrong answers lately given.
#[derive(Default)]
pub(super) struct Challenges {
    nonces: Mutex<HashMap<String, Instant>>,
    failures: Mutex<VecDeque<Instant>>,
}

impl Challenges {
    fn ask(&self) -> String {
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        let nonce = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        let mut nonces = self.nonces.lock().unwrap_or_else(|e| e.into_inner());
        nonces.retain(|_, asked| asked.elapsed() < NONCE_TTL);
        if nonces.len() >= NONCES_HELD
            && let Some(oldest) = nonces.iter().min_by_key(|(_, asked)| **asked)
        {
            let oldest = oldest.0.clone();
            nonces.remove(&oldest);
        }
        nonces.insert(nonce.clone(), Instant::now());
        nonce
    }

    /// Whether `nonce` was asked lately and not answered yet; it is spent
    /// either way.
    fn take(&self, nonce: &str) -> bool {
        let mut nonces = self.nonces.lock().unwrap_or_else(|e| e.into_inner());
        nonces
            .remove(nonce)
            .is_some_and(|asked| asked.elapsed() < NONCE_TTL)
    }

    fn shut(&self) -> bool {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        while failures
            .front()
            .is_some_and(|at| at.elapsed() >= FAILURE_WINDOW)
        {
            failures.pop_front();
        }
        failures.len() >= FAILURES_ALLOWED
    }

    fn fail(&self) {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        failures.push_back(Instant::now());
    }
}

/// A nonce to answer, and how to stretch the secret to answer it.
#[derive(Debug, Serialize, Deserialize)]
pub struct Challenge {
    pub nonce: String,
    pub stretch: Stretch,
}

/// A nonce answered.
#[derive(Debug, Serialize, Deserialize)]
pub struct Answer {
    pub nonce: String,
    pub proof: String,
}

/// The token a right answer is issued.
#[derive(Debug, Serialize, Deserialize)]
pub struct Issued {
    pub token: String,
}

pub(crate) fn router(auth: AuthState) -> Router {
    Router::new()
        .route("/api/auth/challenge", post(challenge))
        .route("/api/auth/token", post(token))
        .with_state(auth)
}

async fn challenge(State(auth): State<AuthState>) -> Response {
    if auth.challenges.shut() {
        return too_many();
    }
    match auth.kept() {
        Some(kept) => Json(Challenge {
            nonce: auth.challenges.ask(),
            stretch: kept.stretch.clone(),
        })
        .into_response(),
        None => no_secret(),
    }
}

async fn token(State(auth): State<AuthState>, Json(answer): Json<Answer>) -> Response {
    if auth.challenges.shut() {
        return too_many();
    }
    let Some(kept) = auth.kept() else {
        return no_secret();
    };
    if !auth.challenges.take(&answer.nonce) || !proves(&kept.key, &answer.nonce, &answer.proof) {
        auth.challenges.fail();
        return (
            StatusCode::UNAUTHORIZED,
            "wrong secret, or the nonce expired",
        )
            .into_response();
    }
    match auth.issuer.issue_access(ISSUED_TTL) {
        Ok(token) => (
            [(header::SET_COOKIE, session_cookie(&token, ISSUED_TTL))],
            Json(Issued { token }),
        )
            .into_response(),
        Err(e) => failed(e),
    }
}

fn no_secret() -> Response {
    (
        StatusCode::FORBIDDEN,
        "this daemon issues no token for a secret: set remote_secret in its config.json",
    )
        .into_response()
}

fn too_many() -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        "too many wrong answers: try again in a minute",
    )
        .into_response()
}

fn failed(e: CredentialError) -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nonce_answers_once() {
        let challenges = Challenges::default();
        let nonce = challenges.ask();
        assert!(challenges.take(&nonce));
        assert!(!challenges.take(&nonce));
        assert!(!challenges.take("never asked"));
    }

    #[test]
    fn a_run_of_wrong_answers_shuts_the_door() {
        let challenges = Challenges::default();
        for _ in 0..FAILURES_ALLOWED - 1 {
            challenges.fail();
        }
        assert!(!challenges.shut());
        challenges.fail();
        assert!(challenges.shut());
    }

    #[test]
    fn the_nonces_held_are_bounded() {
        let challenges = Challenges::default();
        for _ in 0..NONCES_HELD + 5 {
            challenges.ask();
        }
        assert_eq!(challenges.nonces.lock().unwrap().len(), NONCES_HELD);
    }
}
