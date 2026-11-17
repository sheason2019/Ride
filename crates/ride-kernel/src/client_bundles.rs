//! The code-bundle door on the client side: one request, answered as the
//! kernel wrote it.
//!
//! The install surface's five calls answer JSON the kernel produced. Turning
//! that into typed structs here would mean this crate re-declares a shape that
//! belongs to the kernel — and a new field would be a change in two places.
//! So the client passes the answer through, and only the four operations the
//! CLI needs are named: list, install, set-enabled, remove.
//!
//! Nothing here parses the reports. A caller prints `serde_json::Value`, which
//! is exactly what the daemon said, which is exactly what a user needs when a
//! bundle refuses to start.

use crate::BusError;
use crate::client::KernelClient;
use crate::std_bindings::{SessionAction, SessionOutput, SessionRequest};

impl KernelClient {
    /// One request to the daemon this client is attached to.
    ///
    /// The transport is the guest's own `rpc` channel, not a second HTTP stack:
    /// a caller here gets the daemon's real routing, its authentication, and its
    /// reconnection for free.
    pub async fn bundle_request(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<serde_json::Value, BusError> {
        let ctx = self
            .session(SessionAction::Request(SessionRequest {
                method: method.to_string(),
                path: path.to_string(),
                body,
            }))
            .await?;
        let Some(SessionOutput::Responded(response)) = ctx.output else {
            return Err(BusError::internal(
                "client.session request returned no answer",
            ));
        };
        // A refusal still carries a body: the daemon says why in it, and the
        // status is what decides whether the caller treats it as a failure.
        let text = String::from_utf8_lossy(&response.body).into_owned();
        let value = serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text));
        if (200..300).contains(&response.status) {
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
            .with_status(response.status))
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
        let path = if purge {
            format!("/api/bundles/{name}?purge=true")
        } else {
            format!("/api/bundles/{name}")
        };
        self.bundle_request("DELETE", &path, None).await
    }
}
