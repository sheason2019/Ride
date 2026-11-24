//! The client's static metadata and its credential side: which models and
//! commands `ride_std.wasm` offers, the token counts a screen prints, and the
//! challenge/token exchange that gets this client admitted.
//!
//! Live metadata is answered by an attached client, not by compiling a second
//! copy of the Wasm module. A shell that has not connected yet uses
//! [`KernelClient::default_meta`], which is pure data.

use std::path::Path;

use std::sync::OnceLock;

use super::{ClientMeta, KernelClient, RidePaths, TokenIssuer, block_on_here};
use crate::std_bindings::{SettingsAction, SettingsOutput};
use ride_kernel::BusError;

impl KernelClient {
    // ---- Static metadata & Auth Helpers (Executed inside ride_std.wasm) ----

    /// The pre-connect catalog: no Wasm, no credential, no disk. A screen can
    /// render its menus with this before the user picks a daemon.
    pub fn default_meta() -> &'static ClientMeta {
        static META: OnceLock<ClientMeta> = OnceLock::new();
        META.get_or_init(|| ClientMeta {
            efforts: Vec::new(),
            api_types: Vec::new(),
            default_api_type: String::new(),
            commands: Vec::new(),
        })
    }

    /// Live metadata from this client's own Wasm instance.
    pub fn meta(&self) -> ClientMeta {
        let context =
            block_on_here(self.settings(SettingsAction::Meta)).expect("client.meta succeeds");
        match context.output {
            Some(SettingsOutput::Meta(meta)) => ClientMeta {
                efforts: meta.efforts,
                api_types: meta.api_types,
                default_api_type: meta.default_api_type,
                commands: meta.commands,
            },
            _ => Self::default_meta().clone(),
        }
    }

    pub fn config_issues(&self, raw_config: &str) -> Result<String, BusError> {
        let context =
            block_on_here(self.settings(SettingsAction::ConfigIssues(raw_config.to_string())))?;
        match context.output {
            Some(SettingsOutput::Issues(issues)) => {
                serde_json::to_string(&issues).map_err(|err| BusError::internal(err.to_string()))
            }
            _ => Err(BusError::internal(
                "client.config_issues returned no issues",
            )),
        }
    }

    pub fn is_safe_relative(path: &str) -> bool {
        ride_std_core::media::is_safe_relative(path)
    }

    pub fn token_count(n: u64) -> String {
        let (unit, suffix) = match n {
            1_000_000.. => (1_000_000, "M"),
            1000.. => (1000, "k"),
            _ => return n.to_string(),
        };
        match (n % unit) / (unit / 10) {
            0 => format!("{}{suffix}", n / unit),
            frac => format!("{}.{frac}{suffix}", n / unit),
        }
    }

    pub fn content_path(bytes: &[u8]) -> String {
        ride_std_core::media::content_path(bytes)
    }

    pub async fn probe(url: &str, token: Option<&str>) -> Result<(), BusError> {
        ride_kernel::http_client::probe(url, token).await
    }

    pub async fn login(url: &str, secret: &str) -> Result<String, BusError> {
        ride_kernel::http_client::login(url, secret).await
    }

    pub fn stored_token(home: &Path, url: &str) -> Option<String> {
        ride_kernel::http_client::stored_token(home, url)
    }

    pub fn remember_token(home: &Path, url: &str, token: &str) -> Result<(), BusError> {
        ride_kernel::http_client::remember_token(home, url, token)
    }

    pub fn token_new(home: &Path) -> Result<(), BusError> {
        TokenIssuer::new(&RidePaths::new(home).jwt_key())
            .map(drop)
            .map_err(|err| BusError::new("auth", err.to_string()))
    }

    pub fn token_issue(home: &Path, ttl_secs: u64) -> Result<String, BusError> {
        TokenIssuer::load(&RidePaths::new(home).jwt_key())
            .and_then(|issuer| issuer.issue_access(std::time::Duration::from_secs(ttl_secs)))
            .map_err(|err| BusError::new("auth", err.to_string()))
    }
}
