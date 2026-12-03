//! Where a client keeps what it has read of one daemon: a root the caller names
//! (`/bundle/cache/<host>`, under this bundle's own sandbox), and inside it one
//! directory per owner holding the conversation's snapshot.
//!
//! Nothing here reaches the daemon's filesystem: a client has no `host_fs`, and
//! a path that would climb out of the root is refused rather than resolved.

use crate::wire::Failure;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, RwLock};

/// The conversation, as a client keeps it: a single Loro snapshot file.
const SNAPSHOT: &str = "snapshot.loro";

static ROOT: LazyLock<RwLock<Option<PathBuf>>> = LazyLock::new(|| RwLock::new(None));

/// Points the cache at one daemon's root: `/bundle/cache/<host>`.
pub(crate) fn init(root: &str) -> Result<(), Failure> {
    let root = safe_root(root)?;
    std::fs::create_dir_all(&root)
        .map_err(|err| Failure::new("io", format!("{}: {err}", root.display())))?;
    *ROOT.write().unwrap_or_else(|e| e.into_inner()) = Some(root);
    Ok(())
}

fn root() -> Result<PathBuf, Failure> {
    ROOT.read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| Failure::new("uninitialized", "the client cache has no root yet"))
}

/// The directory an owner's files hang under.
pub(crate) fn owner(owner: &str) -> Result<PathBuf, Failure> {
    plain(owner)?;
    Ok(root()?.join(owner))
}

/// The conversation directory of `owner`.
pub(crate) fn conversation(owner_id: &str) -> Result<PathBuf, Failure> {
    Ok(owner(owner_id)?.join("conversation"))
}

/// The snapshot file of `owner`.
pub(crate) fn snapshot(owner: &str) -> Result<PathBuf, Failure> {
    Ok(conversation(owner)?.join(SNAPSHOT))
}

pub(crate) fn read(path: &Path) -> Option<Vec<u8>> {
    std::fs::read(path).ok()
}

pub(crate) fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    std::fs::write(&temp, bytes)?;
    std::fs::rename(&temp, path)
}

pub(crate) fn remove(owner: &str) {
    if let Ok(dir) = self::owner(owner) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// A cache root: absolute, and not one that climbs out through `..`.
fn safe_root(root: &str) -> Result<PathBuf, Failure> {
    let path = Path::new(root.trim());
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(Failure::new(
            "invalid_request",
            format!("a cache root must be an absolute path, got `{root}`"),
        ));
    }
    Ok(path.to_path_buf())
}

/// Whether `id` is one plain path component: a directory name, nothing else.
fn plain(id: &str) -> Result<(), Failure> {
    let mut parts = Path::new(id).components();
    if matches!(parts.next(), Some(std::path::Component::Normal(_))) && parts.next().is_none() {
        Ok(())
    } else {
        Err(Failure::new(
            "invalid_request",
            format!("`{id}` is not an owner id"),
        ))
    }
}
