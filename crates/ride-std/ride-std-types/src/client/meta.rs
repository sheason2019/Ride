//! The client's static metadata and its credential side: which models and
//! commands `ride_std.wasm` offers, the token counts a screen prints, and the
//! challenge/token exchange that gets this client admitted.
//!
//! Every one of these is a `KernelClient` associated function rather than a
//! method: they answer about the process, not about one attachment, and a
//! shell may ask before it has connected.

use std::path::Path;

use std::sync::OnceLock;

use super::{
    ClientMeta, KernelClient, RidePaths, TokenIssuer, active_client, block_on_here, image_type,
    utility_bus,
};
use crate::std_bindings::{SettingsAction, SettingsContext, SettingsOutput};
use ride_kernel::BusError;
use sha2::{Digest, Sha256};

impl KernelClient {
    // ---- Static metadata & Auth Helpers (Executed inside ride_std.wasm) ----

    pub fn meta() -> &'static ClientMeta {
        static META: OnceLock<ClientMeta> = OnceLock::new();
        META.get_or_init(|| {
            let context = match active_client() {
                Some(client) => block_on_here(client.settings(SettingsAction::Meta)),
                None => block_on_here(utility_bus().slice_call(
                    ride_std_core::channels::CLIENT_SETTINGS,
                    &SettingsContext {
                        state: Vec::new(),
                        action: SettingsAction::Meta,
                        output: None,
                    },
                )),
            }
            .expect("client.meta succeeds");
            match context.output {
                Some(SettingsOutput::Meta(meta)) => ClientMeta {
                    efforts: meta.efforts,
                    api_types: meta.api_types,
                    default_api_type: meta.default_api_type,
                    commands: meta.commands,
                },
                _ => ClientMeta {
                    efforts: Vec::new(),
                    api_types: Vec::new(),
                    default_api_type: String::new(),
                    commands: Vec::new(),
                },
            }
        })
    }

    pub fn config_issues(raw_config: &str) -> Result<String, BusError> {
        let action = SettingsAction::ConfigIssues(raw_config.to_string());
        let context = match active_client() {
            Some(client) => block_on_here(client.settings(action))?,
            None => block_on_here(utility_bus().slice_call(
                ride_std_core::channels::CLIENT_SETTINGS,
                &SettingsContext {
                    state: Vec::new(),
                    action,
                    output: None,
                },
            ))?,
        };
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
        let relative = path.trim().replace('\\', "/");
        !relative.is_empty()
            && !relative.starts_with('/')
            && !relative.contains('\0')
            && relative
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains(':'))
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
        let hash = Sha256::digest(bytes);
        let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        let extension = match image_type(bytes) {
            Some("image/png") => "png",
            Some("image/jpeg") => "jpg",
            Some("image/webp") => "webp",
            Some("image/gif") => "gif",
            _ => "bin",
        };
        format!("images/{hex}.{extension}")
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
