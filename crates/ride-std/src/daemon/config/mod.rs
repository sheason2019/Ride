mod path;

pub use path::RidePaths;

pub const DEFAULT_PORT: u16 = 17433;

/// Where a daemon on this machine can be reached, whatever it binds to.
pub fn local_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

pub fn is_loopback(typed: &str) -> bool {
    let Ok(url) = url::Url::parse(typed) else {
        return false;
    };
    matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
    )
}

pub fn daemon_url(typed: &str) -> Result<String, String> {
    let typed = typed.trim().trim_end_matches('/');
    if typed.is_empty() {
        return Err("The URL is empty.".into());
    }
    let url = if typed.contains("://") {
        typed.to_string()
    } else {
        let host = typed
            .split('/')
            .next()
            .unwrap_or_default()
            .split(':')
            .next()
            .unwrap_or_default();
        let scheme = if local_host(host) { "http" } else { "https" };
        format!("{scheme}://{typed}")
    };
    let parsed = url::Url::parse(&url).map_err(|e| format!("Not a URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("The URL must start with http:// or https://".into());
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("The URL has no host.".into());
    }
    Ok(url)
}

/// Whether a host names this machine or the local network, where plain HTTP
/// is the scheme a daemon there serves.
fn local_host(host: &str) -> bool {
    if matches!(host, "localhost" | "::1" | "[::1]") || host.starts_with("127.") {
        return true;
    }
    let octets: Option<Vec<u8>> = host.split('.').map(|part| part.parse().ok()).collect();
    match octets.as_deref() {
        Some([10, ..]) => true,
        Some([192, 168, ..]) => true,
        Some([172, second, ..]) if (16..=31).contains(second) => true,
        _ => false,
    }
}

/// How a daemon runs. Plain data: `Default` is the resident machine daemon;
/// override what differs with struct-update syntax.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WorkspaceOpenInit {
    pub config: DaemonConfig,
    /// The host directory behind this bundle's `/bundle` mount.
    pub bundle_host_dir: std::path::PathBuf,
    pub machine_code: String,
    pub host_os: String,
    pub host_arch: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DaemonConfig {
    /// The workspace's own config, passed through to the workspace this
    /// daemon serves.
    pub config: crate::runtime::RideConfig,
    /// The address to listen on; `0.0.0.0` serves every interface.
    pub bind: std::net::IpAddr,
    /// The port to listen on; 0 asks the OS for one.
    pub port: u16,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            config: crate::runtime::RideConfig::default(),
            bind: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            port: DEFAULT_PORT,
        }
    }
}

/// Reads the workspace's config from the host's `<ride_home>/config.json`.
/// The host owns the file, its `remote_secret`, and every key.
pub async fn load_config() -> Result<crate::runtime::RideConfig, String> {
    let reply = crate::ride::kernel::bus::call(
        crate::CallContext::default(),
        "sys.config.load".into(),
        crate::Frame::empty(),
    )
    .await
    .map_err(|err| err.message)?;
    reply.decode().map_err(|err| err.message)
}

/// Writes `config` back to the host's `config.json`, keeping its secret.
pub async fn save_config(config: &crate::runtime::RideConfig) -> Result<(), String> {
    let frame = crate::Frame::json("sys.config.save", config).map_err(|err| err.message)?;
    crate::ride::kernel::bus::call(
        crate::CallContext::default(),
        "sys.config.save".into(),
        frame,
    )
    .await
    .map(drop)
    .map_err(|err| err.message)
}

/// The file a client exports its settings as: the workspace's config inside
/// a small envelope naming what it is.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SettingsFile {
    pub schema: u32,
    pub kind: String,
    pub exported_at: String,
    pub config: crate::runtime::RideConfig,
}

pub const SETTINGS_SCHEMA: u32 = 1;
pub const SETTINGS_KIND: &str = "settings";

impl SettingsFile {
    pub fn of(config: crate::runtime::RideConfig) -> Self {
        Self {
            schema: SETTINGS_SCHEMA,
            kind: SETTINGS_KIND.into(),
            exported_at: chrono::Utc::now().to_rfc3339(),
            config,
        }
    }

    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|err| err.to_string())
    }

    pub fn parse(raw: &str) -> Result<crate::runtime::RideConfig, String> {
        let file: Self = serde_json::from_str(raw).map_err(|err| err.to_string())?;
        if file.schema != SETTINGS_SCHEMA || file.kind != SETTINGS_KIND {
            return Err("this is not a Ride settings file".into());
        }
        Ok(file.config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_http_url_with_a_host_reaches_a_daemon() {
        assert_eq!(
            daemon_url(" http://10.0.0.2:7878/ ").as_deref(),
            Ok("http://10.0.0.2:7878")
        );
        assert!(daemon_url("https://ride.example").is_ok());
        assert_eq!(
            daemon_url("10.0.0.2:7878").as_deref(),
            Ok("http://10.0.0.2:7878")
        );
        assert_eq!(
            daemon_url("ride.example:443").as_deref(),
            Ok("https://ride.example:443")
        );
        assert!(daemon_url("ftp://host").is_err());
        assert!(daemon_url("").is_err());
    }

    #[test]
    fn a_settings_file_round_trips_and_refuses_a_foreign_file() {
        let mut config = crate::runtime::RideConfig::default();
        config.media.enabled = true;
        let text = SettingsFile::of(config.clone()).to_json().unwrap();
        assert_eq!(SettingsFile::parse(&text).unwrap(), config);
        assert!(
            SettingsFile::parse(r#"{"schema":1,"kind":"other","exported_at":"x","config":{}}"#)
                .is_err()
        );
    }
}
