//! Where a bundle's guest paths land on the host that runs it.
//!
//! A bundle always sees its private sandbox at `/bundle`, and — when it was
//! granted `host_fs` — the host filesystem at `/host`. Paths a client names
//! are host paths, so the file tools translate them into the `/host` prefix
//! before touching them; a path already inside a mount is left alone.

use std::path::{Path, PathBuf};

/// The virtual prefix the host filesystem is mounted under.
pub const HOST_ROOT: &str = "/host";

/// The virtual prefix a bundle's private sandbox is mounted under.
pub const BUNDLE_ROOT: &str = "/bundle";

/// The host directory behind this bundle's `/bundle` mount, as the host
/// passed it to the `workspace.open` typed export.
static BUNDLE_HOST_DIR: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);

pub(crate) fn set_bundle_host_dir(dir: PathBuf) {
    *BUNDLE_HOST_DIR.write().unwrap_or_else(|e| e.into_inner()) = Some(dir);
}

/// `path` under `/bundle` as the host really holds it.
pub(crate) fn bundle_host_path(path: &Path) -> PathBuf {
    let dir = BUNDLE_HOST_DIR
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    match dir {
        Some(dir) => map_bundle_path(path, &dir),
        None => path.to_path_buf(),
    }
}

/// `path` as the guest sees it: host absolute paths under `/host`, paths
/// already inside `/host` or `/bundle` unchanged, relative paths unchanged.
pub fn host_fs_path(path: &Path) -> PathBuf {
    if path.starts_with(BUNDLE_ROOT) || path.starts_with(HOST_ROOT) {
        return path.to_path_buf();
    }
    if path.is_absolute() {
        #[cfg(not(windows))]
        {
            let relative = path.strip_prefix("/").unwrap_or(path);
            return Path::new(HOST_ROOT).join(relative);
        }
        #[cfg(windows)]
        {
            let mut parts = path.components();
            if let Some(std::path::Component::Prefix(prefix)) = parts.next() {
                let drive = prefix.as_os_str().to_string_lossy();
                let drive = drive.trim_end_matches(['\\', '/', ':']);
                let rest: PathBuf = parts
                    .filter(|part| !matches!(part, std::path::Component::RootDir))
                    .collect();
                return Path::new(HOST_ROOT).join(drive).join(rest);
            }
        }
    }
    path.to_path_buf()
}

/// `path` under `/bundle` as the host really holds it: the bundle sandbox
/// directory, or the path unchanged when it names no bundle mount.
pub fn map_bundle_path(path: &Path, sandbox: &Path) -> PathBuf {
    match path.strip_prefix(BUNDLE_ROOT) {
        Ok(relative) if relative.as_os_str().is_empty() => sandbox.to_path_buf(),
        Ok(relative) => sandbox.join(relative),
        Err(_) => path.to_path_buf(),
    }
}

/// `path` as the host really names it: a guest `/host/...` path loses the
/// virtual prefix, and anything else is left alone.
pub fn unmap_host_path(path: &Path) -> PathBuf {
    let Ok(relative) = path.strip_prefix(HOST_ROOT) else {
        return path.to_path_buf();
    };
    #[cfg(not(windows))]
    {
        return if relative.as_os_str().is_empty() {
            PathBuf::from("/")
        } else {
            Path::new("/").join(relative)
        };
    }
    #[cfg(windows)]
    {
        let mut parts = relative.components();
        let Some(std::path::Component::Normal(drive)) = parts.next() else {
            return PathBuf::from("\\");
        };
        let mut host = PathBuf::from(format!("{}:\\", drive.to_string_lossy()));
        for part in parts {
            host.push(part);
        }
        return host;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_host_path_gains_the_host_mount() {
        assert_eq!(host_fs_path(Path::new("/a/b")), Path::new("/host/a/b"));
        assert_eq!(host_fs_path(Path::new("/")), Path::new("/host"));
        assert_eq!(host_fs_path(Path::new("/host/a")), Path::new("/host/a"));
        assert_eq!(host_fs_path(Path::new("/bundle/a")), Path::new("/bundle/a"));
        assert_eq!(
            host_fs_path(Path::new("relative/a")),
            Path::new("relative/a")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_guest_host_path_loses_the_virtual_prefix() {
        assert_eq!(unmap_host_path(Path::new("/host/a/b")), Path::new("/a/b"));
        assert_eq!(unmap_host_path(Path::new("/host")), Path::new("/"));
        assert_eq!(
            unmap_host_path(Path::new("/bundle/a")),
            Path::new("/bundle/a")
        );
        assert_eq!(
            unmap_host_path(Path::new("relative/a")),
            Path::new("relative/a")
        );
    }

    #[test]
    fn a_bundle_path_maps_back_to_its_sandbox() {
        let sandbox = Path::new("/home/me/.ride/bundles/ride-std/data");
        assert_eq!(
            map_bundle_path(Path::new("/bundle/agents/a/media"), sandbox),
            sandbox.join("agents/a/media")
        );
        assert_eq!(map_bundle_path(Path::new("/bundle"), sandbox), sandbox);
        assert_eq!(
            map_bundle_path(Path::new("/elsewhere"), sandbox),
            Path::new("/elsewhere")
        );
    }
}
