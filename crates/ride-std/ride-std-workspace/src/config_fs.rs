/// `<home>/config.json` as the guest sees it, under the `host_fs` mount.
static CONFIG_HOME: std::sync::RwLock<Option<std::path::PathBuf>> = std::sync::RwLock::new(None);

pub(crate) fn set_config_home(home: std::path::PathBuf) {
    *CONFIG_HOME.write().unwrap_or_else(|e| e.into_inner()) = Some(home);
}

/// `<home>/config.json` as the guest sees it, under the `host_fs` mount.
fn config_file() -> Result<std::path::PathBuf, String> {
    let home = CONFIG_HOME
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or("the workspace config home is not set")?;
    Ok(std::path::PathBuf::from(
        crate::ride::kernel::sys::host_fs_path(&home.join("config.json").to_string_lossy()),
    ))
}

/// Reads the workspace's config from `<ride_home>/config.json` over `host_fs`.
/// A missing file is the first boot: write an empty config and read it back.
/// A present but broken file is an error — it is the swap's health probe, so
/// an instance that cannot read the config must not mount.
pub(crate) fn load_config() -> Result<crate::workspace::RideConfig, String> {
    let path = config_file()?;
    if !path.exists() {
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
pub(crate) fn save_config(config: &crate::workspace::RideConfig) -> Result<(), String> {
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
