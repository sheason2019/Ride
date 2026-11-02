mod path;

pub use path::RidePaths;

pub const DEFAULT_PORT: u16 = 17433;

/// Where a daemon on this machine can be reached, whatever it binds to.
pub fn local_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// Whether `typed` names a daemon on this machine, where the local key and
/// daemon lock apply.
pub fn is_loopback(typed: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(typed) else {
        return false;
    };
    matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
    )
}

/// The daemon's address as typed: a bare host takes the scheme the machine
/// it names implies — plain HTTP on this machine and the local network,
/// HTTPS anywhere else — and a URL keeps the scheme it spells.
pub fn daemon_url(typed: &str) -> Result<String, String> {
    let typed = typed.trim().trim_end_matches('/');
    if typed.is_empty() {
        return Err("The URL is empty.".into());
    }
    let url = if typed.contains("://") {
        typed.to_string()
    } else {
        let host = typed
            .split(|c| c == '/')
            .next()
            .unwrap_or_default()
            .split(':')
            .next()
            .unwrap_or_default();
        let scheme = if local_host(host) { "http" } else { "https" };
        format!("{scheme}://{typed}")
    };
    let parsed = reqwest::Url::parse(&url).map_err(|e| format!("Not a URL: {e}"))?;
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
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// The machine home this daemon owns: `~/.ride`. It is also the
    /// workspace root — one daemon serves one workspace.
    pub home: std::path::PathBuf,
    /// The workspace's own config, passed through to the workspace this
    /// daemon serves. The entry point loads it from `config.json`.
    pub config: ride_runtime::RideConfig,
    /// The address to listen on; `0.0.0.0` serves every interface.
    pub bind: std::net::IpAddr,
    /// The port to listen on; 0 asks the OS for one.
    pub port: u16,
    /// The secret a client elsewhere proves it knows to be issued an access
    /// token. Without one, no token is issued that way.
    pub remote_secret: Option<String>,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            home: RidePaths::default().root().to_path_buf(),
            config: ride_runtime::RideConfig::default(),
            bind: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            port: DEFAULT_PORT,
            remote_secret: None,
        }
    }
}

/// `config.json` as the daemon reads it: the workspace's config, and beside
/// it what is the daemon's own.
#[derive(serde::Serialize, serde::Deserialize)]
struct ConfigFile {
    #[serde(flatten)]
    config: ride_runtime::RideConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_secret: Option<String>,
}

/// Parses `config.json`, ignoring a UTF-8 byte-order mark an editor may add.
fn parse_config(raw: &str) -> Result<ConfigFile, serde_json::Error> {
    serde_json::from_str(raw.strip_prefix('\u{feff}').unwrap_or(raw))
}

/// Why the home's `config.json` could not be read, parsed or written.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("invalid {}: {source}", .path.display())]
    Parse {
        path: std::path::PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("serialize default config: {0}")]
    Serialize(#[from] serde_json::Error),
}

/// The file a client exports its settings as: the workspace's config inside
/// a small envelope naming what it is.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SettingsFile {
    pub schema: u32,
    pub kind: String,
    pub exported_at: String,
    pub config: ride_runtime::RideConfig,
}

pub const SETTINGS_SCHEMA: u32 = 1;
pub const SETTINGS_KIND: &str = "settings";

impl SettingsFile {
    pub fn of(config: ride_runtime::RideConfig) -> Self {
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

    pub fn parse(raw: &str) -> Result<ride_runtime::RideConfig, String> {
        let file: Self = serde_json::from_str(raw).map_err(|err| err.to_string())?;
        if file.schema != SETTINGS_SCHEMA || file.kind != SETTINGS_KIND {
            return Err("this is not a Ride settings file".into());
        }
        Ok(file.config)
    }
}

impl DaemonConfig {
    /// Read the home's `config.json` into a daemon config, writing the
    /// defaults when the file is missing. The entry points' job — by the
    /// time [`Daemon::new`](crate::Daemon::new) runs, no config file is
    /// read anymore.
    pub fn load(home: std::path::PathBuf) -> Result<Self, ConfigError> {
        let paths = RidePaths::new(home.clone());
        let path = paths.config();
        let file = match std::fs::read_to_string(&path) {
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
                let default = ride_runtime::RideConfig::default();
                let body = serde_json::to_string_pretty(&default)?;
                std::fs::create_dir_all(&home)?;
                std::fs::write(&path, body)?;
                ConfigFile {
                    config: default,
                    remote_secret: None,
                }
            }
            read => {
                let raw = read?;
                parse_config(&raw).map_err(|source| ConfigError::Parse {
                    path: path.clone(),
                    source,
                })?
            }
        };
        let remote_secret = file.remote_secret.filter(|secret| !secret.is_empty());
        Ok(Self {
            home,
            config: file.config,
            remote_secret,
            ..Default::default()
        })
    }

    /// Write `config` into `home`'s `config.json`, keeping any `remote_secret`
    /// already present in the file.
    pub fn save_config(
        home: &std::path::Path,
        config: &ride_runtime::RideConfig,
    ) -> Result<(), ConfigError> {
        let paths = RidePaths::new(home);
        let path = paths.config();
        let remote_secret = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| parse_config(&raw).ok())
            .and_then(|file| file.remote_secret)
            .filter(|secret| !secret.is_empty());
        let file = ConfigFile {
            config: config.clone(),
            remote_secret,
        };
        let mut body = serde_json::to_string_pretty(&file)?;
        body.push('\n');
        std::fs::create_dir_all(home)?;
        std::fs::write(&path, body)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_byte_order_mark_does_not_hide_the_config() {
        let file = parse_config("\u{feff}{\"providers\":{}}").unwrap();
        assert!(file.config.providers.is_empty());
    }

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
        let mut config = ride_runtime::RideConfig::default();
        config.media.enabled = true;
        let text = SettingsFile::of(config.clone()).to_json().unwrap();
        assert_eq!(SettingsFile::parse(&text).unwrap(), config);
        assert!(
            SettingsFile::parse(r#"{"schema":1,"kind":"other","exported_at":"x","config":{}}"#)
                .is_err()
        );
    }
}
