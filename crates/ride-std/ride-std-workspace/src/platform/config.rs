/// `<home>/config.json` as the guest sees it, under the `host_fs` mount.
///
/// An unparameterised `init()` learns its home from `RIDE_HOME`, which the
/// kernel injects for a bundle granted `host_fs`. A client grants no such
/// permission and never reads a config.
static CONFIG_HOME: std::sync::RwLock<Option<std::path::PathBuf>> = std::sync::RwLock::new(None);

pub(crate) fn set_config_home(home: std::path::PathBuf) {
    *CONFIG_HOME.write().unwrap_or_else(|e| e.into_inner()) = Some(home);
}

/// The home this instance serves, for a caller that has to look at a path
/// beside `config.json` — an agent's snapshot. `None` before `init` and for a
/// client, which serves no home at all.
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
/// A missing file is the first boot: write an empty config and read it back.
/// A present but broken file is an error — it is the swap's health probe, so
/// an instance that cannot read the config must not mount.
pub async fn load_config() -> Result<crate::workspace::RideConfig, String> {
    let path = config_file()?;
    if !std::path::Path::new(&path).exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        std::fs::write(&path, "{\n  \"providers\": {}\n}\n").map_err(|err| err.to_string())?;
    }
    let raw = std::fs::read_to_string(&path).map_err(|err| err.to_string())?;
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

/// The connection id this instance last booted under, persisted in the
/// private sandbox. The kernel gives every orchestrator a fresh `connect_id`;
/// a changed one means a new process cold-booted and must recover the runs a
/// dead daemon left busy, while an unchanged one means a hot swap over a
/// still-serving predecessor, whose runs must be left alone.
const BOOT_ID_FILE: &str = "/bundle/.boot-id";

/// Whether this `init` is a cold boot: true when the connect id differs from
/// the one the last instance recorded (or nothing was recorded yet). Read-only;
/// the id is committed by [`remember_boot`] only after the open succeeds, so a
/// failed probe does not make the next attempt look like a hot swap.
pub(crate) fn is_cold_boot(connect_id: &str) -> bool {
    let previous = std::fs::read_to_string(std::path::Path::new(BOOT_ID_FILE)).ok();
    previous.as_deref() != Some(connect_id)
}

/// Commit the connect id after a successful open. A later `init` under the same
/// id is a hot swap over this live instance, not a fresh boot.
pub(crate) fn remember_boot(connect_id: &str) {
    let _ = std::fs::write(BOOT_ID_FILE, connect_id);
}
