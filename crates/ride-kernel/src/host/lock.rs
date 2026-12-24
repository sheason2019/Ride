//! The `flock` that makes one home serve one central: whoever holds
//! `<home>/central.lock` is the central, and everyone else is refused.
//!
//! `flock` is advisory and process-wide, which is exactly the guarantee
//! wanted here: a second `ride central` on the same home exits with "already
//! running" instead of fighting the first over the engine and the port.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

pub fn acquire_exclusive_lock(lock_path: &Path) -> std::io::Result<Result<File, ()>> {
    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)?;
    match file.try_lock() {
        Ok(()) => Ok(Ok(file)),
        Err(TryLockError::WouldBlock) => Ok(Err(())),
        Err(TryLockError::Error(err)) => Err(err),
    }
}

pub fn is_file_locked(lock_path: &Path) -> bool {
    let Ok(file) = File::open(lock_path) else {
        return false;
    };
    matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock))
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Holder {
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

pub fn record_holder(path: &Path, url: Option<&str>) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let holder = Holder {
        pid: std::process::id(),
        url: url.map(str::to_string),
    };
    if let Ok(json) = serde_json::to_vec_pretty(&holder) {
        let _ = std::fs::write(path, json);
    }
}

pub fn read_holder(path: &Path) -> Option<Holder> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn running_central_url(paths: &super::RidePaths) -> Option<String> {
    if is_file_locked(&paths.central_lock()) {
        read_holder(&paths.central_holder())?.url
    } else {
        None
    }
}

pub fn last_central_port(paths: &super::RidePaths) -> Option<u16> {
    let url = read_holder(&paths.central_holder())?.url?;
    url::Url::parse(&url).ok()?.port_or_known_default()
}
