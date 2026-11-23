//! The kernel's own HTTP client: the business-free doors every shell and
//! native binding needs to reach a daemon — auth, the bundle surface, version —
//! without booting a Wasm module. This is what lets `ride bundle install` seed
//! an engine into a home that has none yet: it talks to the daemon's native
//! HTTP routes directly, so no `ride_std_client.wasm` has to exist first.

use crate::auth::{ClientCredential, SESSION_COOKIE, Stretch, proof};
use crate::bundle::valid_bundle_name;
use crate::wasm::BusError;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

/// One HTTP door to one daemon, with the credential that opens it. Holds no
/// runtime, no Wasm, no conversation — just the URL and a reqwest client whose
/// pool and TLS state are shared process-wide.
pub struct KernelHttpClient {
    url: String,
    credential: ClientCredential,
}

impl KernelHttpClient {
    pub fn new(url: impl Into<String>, credential: ClientCredential) -> Self {
        Self {
            url: url.into(),
            credential,
        }
    }

    fn http() -> &'static reqwest::Client {
        static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
        CLIENT.get_or_init(reqwest::Client::new)
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// One request to a kernel-native HTTP route, with this client's session.
    pub async fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<Value, BusError> {
        let token = self
            .credential
            .token()
            .map_err(|err| BusError::new("auth", err.to_string()).with_status(401))?;
        let url = format!("{}{}", self.url.trim_end_matches('/'), path);
        let method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|err| BusError::invalid(err.to_string()))?;
        let mut req = Self::http()
            .request(method, &url)
            .header("cookie", format!("{SESSION_COOKIE}={token}"));
        if let Some(bytes) = body {
            req = req.body(bytes);
        }
        let response = req.send().await.map_err(|err| {
            BusError::new(
                "transport",
                format!("{err}; no daemon answered on {} — start one with `ride daemon`, or pass the right --url", self.url),
            )
        })?;
        let status = response.status().as_u16();
        let text = response
            .text()
            .await
            .map_err(|err| BusError::new("transport", err.to_string()))?;
        let value = serde_json::from_str(&text).unwrap_or(Value::String(text));
        if (200..300).contains(&status) {
            Ok(value)
        } else {
            Err(BusError::new(
                "http_refused",
                value
                    .get("error")
                    .and_then(|error| error.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| value.to_string()),
            )
            .with_status(status))
        }
    }

    pub async fn version(&self) -> Result<Value, BusError> {
        self.request("GET", "/api/version", None).await
    }

    pub async fn bundles(&self) -> Result<Value, BusError> {
        self.request("GET", "/api/bundles", None).await
    }

    pub async fn bundles_install(
        &self,
        zip: Vec<u8>,
        approve: &[String],
    ) -> Result<Value, BusError> {
        let path = if approve.is_empty() {
            "/api/bundles/install".to_string()
        } else {
            format!("/api/bundles/install?approve={}", approve.join(","))
        };
        self.request("POST", &path, Some(zip)).await
    }

    pub async fn bundles_set_enabled(&self, name: &str, enabled: bool) -> Result<Value, BusError> {
        valid_bundle_name(name).map_err(BusError::invalid)?;
        let action = if enabled { "enable" } else { "disable" };
        self.request("POST", &format!("/api/bundles/{name}/{action}"), None)
            .await
    }

    pub async fn bundles_remove(&self, name: &str, purge: bool) -> Result<Value, BusError> {
        valid_bundle_name(name).map_err(BusError::invalid)?;
        let path = if purge {
            format!("/api/bundles/{name}?purge=true")
        } else {
            format!("/api/bundles/{name}")
        };
        self.request("DELETE", &path, None).await
    }
}

/// Probe a daemon over plain HTTP: used before any client exists, including
/// the cold-start path that has no engine installed yet.
pub async fn probe(url: &str, token: Option<&str>) -> Result<(), BusError> {
    let paths = crate::host::RidePaths::default();
    let mut target = url.trim_end_matches('/').to_string();
    let credential = match token {
        Some(token) => ClientCredential::Token(token.into()),
        None => {
            if crate::host::is_loopback(url)
                && let Ok(resolved) = crate::host::Daemon::embedded_in(&paths).await
            {
                target = resolved;
            }
            ClientCredential::key(&paths).map_err(|err| BusError::new("auth", err.to_string()))?
        }
    };
    KernelHttpClient::new(target, credential)
        .version()
        .await
        .map(drop)
}

/// Ask the daemon for a session token, proving a shared secret.
pub async fn login(url: &str, secret: &str) -> Result<String, BusError> {
    #[derive(Deserialize)]
    struct Challenge {
        nonce: String,
        stretch: Stretch,
    }
    #[derive(Deserialize)]
    struct Issued {
        token: String,
    }
    let base = url.trim_end_matches('/');
    let client = KernelHttpClient::http();
    let challenge: Challenge = client
        .post(format!("{base}/api/auth/challenge"))
        .json(&json!({}))
        .send()
        .await
        .map_err(|err| BusError::new("transport", err.to_string()))?
        .error_for_status()
        .map_err(|err| BusError::new("http", err.to_string()))?
        .json()
        .await
        .map_err(|err| BusError::new("json", err.to_string()))?;
    let key = challenge
        .stretch
        .key(secret)
        .map_err(|err| BusError::new("auth", err.to_string()))?;
    let nonce = challenge.nonce;
    let answer = json!({ "nonce": nonce, "proof": proof(&key, &nonce) });
    let issued: Issued = client
        .post(format!("{base}/api/auth/token"))
        .json(&answer)
        .send()
        .await
        .map_err(|err| BusError::new("transport", err.to_string()))?
        .error_for_status()
        .map_err(|err| BusError::new("http", err.to_string()))?
        .json()
        .await
        .map_err(|err| BusError::new("json", err.to_string()))?;
    Ok(issued.token)
}

/// A remembered token for `url`, if one was stored in `home`.
pub fn stored_token(home: &Path, url: &str) -> Option<String> {
    crate::auth::stored_token(home, url)
}

/// Remember a session token for `url` in `home`.
pub fn remember_token(home: &Path, url: &str, token: &str) -> Result<(), BusError> {
    crate::auth::remember_token(home, url, token)
        .map_err(|err| BusError::new("store", err.to_string()))
}

/// Resolve a daemon URL and build a client for `home`: an explicit URL is
/// normalized, otherwise a running local daemon is discovered, else the
/// default loopback port. The credential is this home's signing key. This is
/// the cold-start shape — no Wasm client has to exist to reach the kernel's
/// native HTTP doors.
pub fn for_home(
    url: Option<String>,
    paths: &crate::host::RidePaths,
) -> Result<KernelHttpClient, BusError> {
    let url = match url {
        Some(typed) => crate::host::daemon_url(&typed)?,
        None => crate::host::Daemon::running_url(paths)
            .unwrap_or_else(|| crate::host::local_url(crate::host::DEFAULT_PORT)),
    };
    let credential =
        ClientCredential::key(paths).map_err(|err| BusError::new("auth", err.to_string()))?;
    Ok(KernelHttpClient::new(url, credential))
}
