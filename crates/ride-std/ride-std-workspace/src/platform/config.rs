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
    pub config: crate::workspace::RideConfig,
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
            config: crate::workspace::RideConfig::default(),
            bind: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            port: crate::platform::paths::DEFAULT_PORT,
            home: std::path::PathBuf::new(),
        }
    }
}

/// The daemon home whose `config.json` this workspace reads and writes, as
/// the host carried it at `workspace.open`.
static CONFIG_HOME: std::sync::RwLock<Option<std::path::PathBuf>> = std::sync::RwLock::new(None);

pub(crate) fn set_config_home(home: std::path::PathBuf) {
    *CONFIG_HOME.write().unwrap_or_else(|e| e.into_inner()) = Some(home);
}

/// The home this instance serves, for a caller that has to look at a path
/// beside `config.json` — an installed engine, an agent's snapshot. `None`
/// before `workspace.open` and for a client, which serves no home at all.
pub fn config_home() -> Option<std::path::PathBuf> {
    CONFIG_HOME
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// `<home>/config.json` as the guest sees it, under the `host_fs` mount.
fn config_file() -> Result<std::path::PathBuf, String> {
    let home = CONFIG_HOME
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or("the workspace config home is not set")?;
    Ok(crate::platform::fs::host_fs_path(&home.join("config.json")))
}

/// Reads the workspace's config from `<ride_home>/config.json` over `host_fs`.
/// The file is the config itself plus the daemon's `remote_secret`; the secret
/// is the kernel's to admit at startup and is left out of what the workspace reads.
pub async fn load_config() -> Result<crate::workspace::RideConfig, String> {
    let raw = std::fs::read_to_string(config_file()?).map_err(|err| err.to_string())?;
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let mut value: serde_json::Value =
        serde_json::from_str(stripped).map_err(|err| err.to_string())?;
    if let Some(object) = value.as_object_mut() {
        object.remove("remote_secret");
    }
    serde_json::from_value(value).map_err(|err| err.to_string())
}

/// Writes `config` back to `config.json`, keeping the daemon's `remote_secret`.
pub async fn save_config(config: &crate::workspace::RideConfig) -> Result<(), String> {
    let path = config_file()?;
    let remote_secret = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| {
            let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
            serde_json::from_str::<serde_json::Value>(stripped).ok()
        })
        .and_then(|mut value| {
            value
                .as_object_mut()
                .and_then(|object| object.remove("remote_secret"))
        })
        .and_then(|secret| secret.as_str().map(str::to_string))
        .filter(|secret| !secret.is_empty());
    let mut value = serde_json::to_value(config).map_err(|err| err.to_string())?;
    if let (Some(object), Some(secret)) = (value.as_object_mut(), remote_secret) {
        object.insert("remote_secret".into(), serde_json::Value::String(secret));
    }
    let mut body = serde_json::to_string_pretty(&value).map_err(|err| err.to_string())?;
    body.push('\n');
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    std::fs::write(&path, body).map_err(|err| err.to_string())
}

/// The file a client exports its settings as: the workspace's config inside
/// a small envelope naming what it is.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SettingsFile {
    pub schema: u32,
    pub kind: String,
    pub exported_at: String,
    pub config: crate::workspace::RideConfig,
}

pub const SETTINGS_SCHEMA: u32 = 1;
pub const SETTINGS_KIND: &str = "settings";

impl SettingsFile {
    pub fn of(config: crate::workspace::RideConfig) -> Self {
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

    pub fn parse(raw: &str) -> Result<crate::workspace::RideConfig, String> {
        let file: Self = serde_json::from_str(raw).map_err(|err| err.to_string())?;
        if file.schema != SETTINGS_SCHEMA || file.kind != SETTINGS_KIND {
            return Err("this is not a Ride settings file".into());
        }
        Ok(file.config)
    }
}

/// Where the host paths this instance was opened with are kept, so a hot
/// swap's replacement instance reads them back instead of guessing them
/// from its own mount.
const HOST_PATHS_FILE: &str = "/bundle/.host-paths.json";

/// The host-side paths a `workspace.open` carried in: persisted at first
/// open, reloaded on every later `init()`.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct HostPaths {
    pub home: std::path::PathBuf,
    pub bundle_host_dir: std::path::PathBuf,
}

pub(crate) fn save_host_paths(paths: &HostPaths) -> Result<(), String> {
    let body = serde_json::to_string(paths).map_err(|err| err.to_string())?;
    std::fs::write(HOST_PATHS_FILE, body).map_err(|err| err.to_string())
}

pub(crate) fn load_host_paths() -> Result<HostPaths, String> {
    let raw = std::fs::read_to_string(HOST_PATHS_FILE)
        .map_err(|err| format!("read {HOST_PATHS_FILE}: {err}"))?;
    serde_json::from_str(&raw).map_err(|err| format!("parse {HOST_PATHS_FILE}: {err}"))
}
