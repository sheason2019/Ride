//! The host's answer on the `sys` interface. `wasm.rs` includes this file as
//! `mod sys_env` (`sys` is taken by the bindgen module of that name) so it
//! lands inside the same module as `HostState`, whose bundle context and
//! connection hub it reads, while the frozen file keeps shrinking.

use super::*;

impl bindings::ride::kernel::sys::Host for HostState {
    /// What this instance can say about the machine it runs on. Everything
    /// here is either the process's own answer (cwd, os, arch) or the
    /// connection the call arrived on; which engine this instance is has
    /// moved to the kernel's `/api/version`, the one door that answers it.
    fn env(&mut self) -> sys::SysEnv {
        let host_env = self.bundle_ctx.allows(DangerousPermission::HostEnv);
        let connect_id = self.connections.connect_id().to_string();
        let cwd = if host_env {
            std::env::current_dir()
                .map(|dir| dir.display().to_string())
                .unwrap_or_default()
        } else {
            "/bundle".into()
        };
        sys::SysEnv {
            cwd,
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            machine_code: if host_env {
                crate::host::host_machine_code()
            } else {
                String::new()
            },
            connect_id,
        }
    }

    fn host_fs_path(&mut self, path: String) -> String {
        host_fs_path_of(&path)
    }

    fn unmap_host_path(&mut self, path: String) -> String {
        unmap_host_path_for(&path, cfg!(windows))
    }
}

/// `path` as the guest sees it: a host absolute path lands under `/host`, a
/// path already inside a mount is left alone, and a relative path is unchanged.
/// Joins use forward slashes so a Windows host never leaks `\` into the guest.
pub(super) fn host_fs_path_of(path: &str) -> String {
    if path == "/host"
        || path.starts_with("/host/")
        || path == "/bundle"
        || path.starts_with("/bundle/")
    {
        return path.to_string();
    }
    let b = path.as_bytes();
    // A Windows drive path (`C:\…` / `C:/…`) is absolute on the host even when
    // the guest targets wasm. Detect it by shape, not by `cfg!(windows)`.
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
    {
        let drive = char::from(b[0]).to_string();
        let rest = path[2..].replace('\\', "/");
        let rest = rest.trim_start_matches('/');
        return if rest.is_empty() {
            format!("/host/{drive}")
        } else {
            format!("/host/{drive}/{rest}")
        };
    }
    if let Some(rest) = path.strip_prefix('/') {
        if rest.is_empty() {
            "/host".to_string()
        } else {
            format!("/host/{rest}")
        }
    } else {
        path.to_string()
    }
}

/// `path` as the host names it: a guest `/host/...` path loses the virtual
/// prefix, and anything else is left alone. `windows` is a parameter so both
/// branches stay testable on any host OS.
fn unmap_host_path_for(path: &str, windows: bool) -> String {
    if path != "/host" && !path.starts_with("/host/") {
        return path.to_string();
    }
    let rel = path
        .strip_prefix("/host")
        .unwrap_or_default()
        .trim_start_matches('/');
    if windows {
        if rel.is_empty() {
            return "\\".to_string();
        }
        let mut parts = rel.split('/').filter(|part| !part.is_empty());
        let drive = parts.next().unwrap_or_default();
        let rest: Vec<&str> = parts.collect();
        if rest.is_empty() {
            format!("{drive}:\\")
        } else {
            format!("{drive}:\\{}", rest.join("\\"))
        }
    } else if rel.is_empty() {
        "/".to_string()
    } else {
        format!("/{rel}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn already_mounted_and_relative_paths_are_unchanged() {
        for path in ["/host", "/host/a/b", "/bundle", "/bundle/a/b", "relative/a"] {
            assert_eq!(host_fs_path_of(path), path);
        }
    }

    #[test]
    fn lookalike_prefixes_are_not_mounts() {
        assert_eq!(host_fs_path_of("/hostname/x"), "/host/hostname/x");
        assert_eq!(host_fs_path_of("/bundled/x"), "/host/bundled/x");
    }

    #[test]
    fn unix_absolute_paths_land_under_host() {
        assert_eq!(host_fs_path_of("/"), "/host");
        assert_eq!(host_fs_path_of("/tmp/a"), "/host/tmp/a");
    }

    #[test]
    fn windows_drive_paths_use_forward_slashes() {
        assert_eq!(host_fs_path_of(r"C:\a\b"), "/host/C/a/b");
        assert_eq!(host_fs_path_of("D:/a/b"), "/host/D/a/b");
        assert_eq!(host_fs_path_of(r"E:\"), "/host/E");
        assert_eq!(host_fs_path_of("C:relative"), "C:relative");
    }

    #[test]
    fn unmap_leaves_non_host_paths_alone() {
        for path in ["/bundle/a", "/hostname/a", "/hostish", "relative/a"] {
            assert_eq!(unmap_host_path_for(path, false), path);
        }
    }

    #[test]
    fn unmap_maps_unix_and_windows_paths() {
        assert_eq!(unmap_host_path_for("/host", false), "/");
        assert_eq!(unmap_host_path_for("/host/tmp/a", false), "/tmp/a");
        assert_eq!(unmap_host_path_for("/host", true), "\\");
        assert_eq!(unmap_host_path_for("/host/C", true), r"C:\");
        assert_eq!(unmap_host_path_for("/host/C/a/b", true), r"C:\a\b");
    }

    #[test]
    fn host_and_unmap_round_trip() {
        let guest = host_fs_path_of(r"C:\a\b");
        assert_eq!(guest, "/host/C/a/b");
        assert_eq!(unmap_host_path_for(&guest, true), r"C:\a\b");
        let guest = host_fs_path_of("/tmp/a");
        assert_eq!(unmap_host_path_for(&guest, false), "/tmp/a");
    }
}
