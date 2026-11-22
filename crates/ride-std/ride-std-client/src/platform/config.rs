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
    pub config: ride_std_core::config::RideConfig,
    /// The address to listen on; `0.0.0.0` serves every interface.
    pub bind: std::net::IpAddr,
    /// The port to listen on; 0 asks the OS for one.
    pub port: u16,
    /// The daemon's home, where `config.json` lives. Carried, not re-derived.
    #[serde(default)]
    pub home: std::path::PathBuf,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            config: ride_std_core::config::RideConfig::default(),
            bind: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            port: crate::platform::paths::DEFAULT_PORT,
            home: std::path::PathBuf::new(),
        }
    }
}

/// The file a client exports its settings as: the workspace's config inside
/// a small envelope naming what it is.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SettingsFile {
    pub schema: u32,
    pub kind: String,
    pub exported_at: String,
    pub config: ride_std_core::config::RideConfig,
}

pub const SETTINGS_SCHEMA: u32 = 1;
pub const SETTINGS_KIND: &str = "settings";

impl SettingsFile {
    pub fn of(config: ride_std_core::config::RideConfig) -> Self {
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

    pub fn parse(raw: &str) -> Result<ride_std_core::config::RideConfig, String> {
        let file: Self = serde_json::from_str(raw).map_err(|err| err.to_string())?;
        if file.schema != SETTINGS_SCHEMA || file.kind != SETTINGS_KIND {
            return Err("this is not a Ride settings file".into());
        }
        Ok(file.config)
    }
}
