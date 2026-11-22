//! The code-bundle door on the client side: one HTTP request with this
//! client's session, answered as the kernel wrote it.
//!
//! The bundle surface is the kernel's own HTTP now, so the client dials it
//! directly: the method and path a caller names are the route on the daemon,
//! the session cookie is this client's own credential, and the answer is the
//! kernel's JSON passed through. Turning that into typed structs here would
//! mean this crate re-declares a shape that belongs to the kernel — and a new
//! field would be a change in two places. So only the four operations the CLI
//! needs are named: list, install, set-enabled, remove.
//!
//! Nothing here parses the reports beyond what an error needs. A caller
//! prints `serde_json::Value`, which is exactly what the daemon said, which
//! is exactly what a user needs when a bundle refuses to start.

use crate::client::KernelClient;
use ride_kernel::BusError;
use ride_kernel::auth::SESSION_COOKIE;
use ride_kernel::bundle::valid_bundle_name;

impl KernelClient {
    /// One request to the daemon this client is attached to.
    ///
    /// The transport is plain HTTP against the daemon's own routes, with the
    /// session cookie as the credential: the bundle surface is kernel-native,
    /// and this is the same door the rest of the daemon serves through.
    pub async fn bundle_request(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<serde_json::Value, BusError> {
        let token = self
            .credential()
            .token()
            .map_err(|err| BusError::new("auth", err.to_string()).with_status(401))?;
        let url = format!("{}{}", self.url().trim_end_matches('/'), path);
        let method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|err| BusError::invalid(err.to_string()))?;
        let mut request = crate::client::http_client()
            .request(method, &url)
            .header("cookie", format!("{SESSION_COOKIE}={token}"));
        if let Some(bytes) = body {
            request = request.body(bytes);
        }
        let response = request.send().await.map_err(|err| {
            BusError::new(
                "transport",
                format!(
                    "{err}; no daemon answered on {} — start one with `ride daemon`, or pass the right --url",
                    self.url()
                ),
            )
        })?;
        let status = response.status().as_u16();
        let text = response
            .text()
            .await
            .map_err(|err| BusError::new("transport", err.to_string()))?;
        let value = serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text));
        // A refusal still carries a body: the daemon says why in it, and the
        // status is what decides whether the caller treats it as a failure.
        if (200..300).contains(&status) {
            Ok(value)
        } else {
            Err(BusError::new(
                "bundle_refused",
                value
                    .get("error")
                    .and_then(|error| error.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| value.to_string()),
            )
            .with_status(status))
        }
    }

    /// Every installed bundle, as the daemon lists them.
    pub async fn bundles(&self) -> Result<serde_json::Value, BusError> {
        self.bundle_request("GET", "/api/bundles", None).await
    }

    /// Install the bundle in `zip`, approving `approve`.
    pub async fn bundles_install(
        &self,
        zip: Vec<u8>,
        approve: &[String],
    ) -> Result<serde_json::Value, BusError> {
        let path = if approve.is_empty() {
            "/api/bundles/install".to_string()
        } else {
            format!("/api/bundles/install?approve={}", approve.join(","))
        };
        self.bundle_request("POST", &path, Some(zip)).await
    }

    /// Switch an installed bundle on or off.
    pub async fn bundles_set_enabled(
        &self,
        name: &str,
        enabled: bool,
    ) -> Result<serde_json::Value, BusError> {
        // The name rides in the URL path: one that carried `?` or `/` would
        // reach the daemon as a different route — a query, a nested path —
        // so the same spelling the host accepts is checked here, before it
        // can mean something the caller did not ask for.
        valid_bundle_name(name).map_err(BusError::invalid)?;
        let action = if enabled { "enable" } else { "disable" };
        self.bundle_request("POST", &format!("/api/bundles/{name}/{action}"), None)
            .await
    }

    /// Remove an installed bundle, keeping its data unless `purge`.
    pub async fn bundles_remove(
        &self,
        name: &str,
        purge: bool,
    ) -> Result<serde_json::Value, BusError> {
        // Same check as `bundles_set_enabled`: `hello?purge=true` must not
        // turn "keep the data" into "purge it" on the way to the daemon.
        valid_bundle_name(name).map_err(BusError::invalid)?;
        let path = if purge {
            format!("/api/bundles/{name}?purge=true")
        } else {
            format!("/api/bundles/{name}")
        };
        self.bundle_request("DELETE", &path, None).await
    }
}
