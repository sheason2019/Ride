//! Challenge-response secret verification for remote clients.

use super::auth_state::session_cookie;
use super::secret::{Stretch, proves};
use super::{AuthState, CredentialError};
use crate::daemon::http::ServerResponse;
use base64::engine::Engine;
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const ISSUED_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const NONCE_TTL: Duration = Duration::from_secs(60);
const NONCES_HELD: usize = 32;
const FAILURES_ALLOWED: usize = 10;
const FAILURE_WINDOW: Duration = Duration::from_secs(60);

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

#[derive(Debug, Serialize, Deserialize)]
pub struct Challenge {
    pub nonce: String,
    pub stretch: Stretch,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Answer {
    pub nonce: String,
    pub proof: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Issued {
    pub token: String,
}

pub(crate) fn handle_challenge(auth: &AuthState) -> ServerResponse {
    if auth.challenges.shut() {
        return too_many();
    }
    match auth.kept() {
        Some(kept) => ServerResponse::json(
            200,
            &Challenge {
                nonce: auth.challenges.ask(),
                stretch: kept.stretch.clone(),
            },
        ),
        None => no_secret(),
    }
}

pub(crate) fn handle_token(auth: &AuthState, body: &[u8]) -> ServerResponse {
    let Ok(answer) = serde_json::from_slice::<Answer>(body) else {
        return ServerResponse::text(400, "invalid JSON body");
    };
    if auth.challenges.shut() {
        return too_many();
    }
    let Some(kept) = auth.kept() else {
        return no_secret();
    };
    if !auth.challenges.take(&answer.nonce) || !proves(&kept.key, &answer.nonce, &answer.proof) {
        auth.challenges.fail();
        return ServerResponse::text(401, "wrong secret, or the nonce expired");
    }
    match auth.issuer.issue_access(ISSUED_TTL) {
        Ok(token) => ServerResponse::json(
            200,
            &Issued {
                token: token.clone(),
            },
        )
        .with_header("set-cookie", session_cookie(&token, ISSUED_TTL)),
        Err(e) => failed(e),
    }
}

fn no_secret() -> ServerResponse {
    ServerResponse::text(
        403,
        "this daemon issues no token for a secret: set remote_secret in its config.json",
    )
}

fn too_many() -> ServerResponse {
    ServerResponse::text(429, "too many wrong answers: try again in a minute")
}

fn failed(e: CredentialError) -> ServerResponse {
    ServerResponse::text(500, e.to_string())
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
