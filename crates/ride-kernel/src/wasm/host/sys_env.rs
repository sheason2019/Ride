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
        || path == "/assets"
        || path.starts_with("/assets/")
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

/// `path` with symlinks resolved, or the path itself when it cannot be
/// resolved. A preopen root reached through a symlink (Android's
/// `/data/user/0/<pkg>` -> `/data/data/<pkg>`) makes the guest's path
/// traversal cross an absolute symlink, which the WASI sandbox refuses with
/// `PERM`; the canonical spelling traverses only real directories. Windows
/// paths are left alone: `canonicalize` there yields `\\?\` verbatim paths
/// the guest's drive mapping cannot read back.
pub(super) fn canonical_dir(path: &std::path::Path) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        path.to_path_buf()
    }
    #[cfg(not(windows))]
    {
        path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
    }
}

/// Which host directory the guest's `/host` mount is rooted at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HostMountPlan {
    /// The filesystem root: every host path maps under `/host` verbatim.
    SystemRoot,
    /// The ride home alone. The Android app sandbox may refuse to open `/`
    /// as a preopen, so the mount shrinks to the one tree the guest must
    /// reach, and paths are re-rooted at `/` (see [`guest_ride_home`]).
    #[cfg_attr(
        windows,
        allow(dead_code, reason = "only constructed in unix preopen fallback")
    )]
    RideHome,
}

/// The ride home as the guest names it in `RIDE_HOME`. Under the system
/// root it is the canonical host path, which the guest maps through its
/// `/host` mount itself; under the shrunk mount the ride home *is* the
/// mount root, so it is `/` and `host_fs_path` lands config reads at
/// `/host/config.json` inside the mount.
pub(super) fn guest_ride_home(plan: &HostMountPlan, canonical_root: &std::path::Path) -> String {
    match plan {
        HostMountPlan::SystemRoot => canonical_root.display().to_string(),
        HostMountPlan::RideHome => "/".to_string(),
    }
}

/// The guest's `TMPDIR`: under the system root it is the host temp dir
/// mapped through `/host` (so host tool runs share it); under the shrunk
/// mount it is the `tmp` directory inside the ride home.
pub(super) fn guest_tmp_dir(plan: &HostMountPlan, host_tmp: &std::path::Path) -> String {
    match plan {
        HostMountPlan::SystemRoot => host_fs_path_of(&host_tmp.display().to_string()),
        HostMountPlan::RideHome => "/host/tmp".to_string(),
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
    fn shrunk_mount_reroots_the_ride_home_at_the_guest_root() {
        let root = std::path::Path::new("/data/data/app/files/.ride");
        assert_eq!(
            guest_ride_home(&HostMountPlan::RideHome, root),
            "/",
            "the shrunk mount root is the ride home, so config reads land in it"
        );
        assert_eq!(host_fs_path_of("/config.json"), "/host/config.json",);
        assert_eq!(
            guest_tmp_dir(&HostMountPlan::RideHome, std::path::Path::new("/tmp")),
            "/host/tmp",
        );
    }

    #[test]
    fn system_root_mount_keeps_the_canonical_host_path() {
        let root = std::path::Path::new("/data/data/app/files/.ride");
        let guest_home = guest_ride_home(&HostMountPlan::SystemRoot, root);
        assert_eq!(guest_home, "/data/data/app/files/.ride");
        let guest_config = host_fs_path_of(&format!("{guest_home}/config.json"));
        assert_eq!(guest_config, "/host/data/data/app/files/.ride/config.json");
        assert_eq!(
            unmap_host_path_for(&guest_config, false),
            "/data/data/app/files/.ride/config.json",
            "the guest path unmaps back to the canonical host path"
        );
        assert_eq!(
            guest_tmp_dir(
                &HostMountPlan::SystemRoot,
                std::path::Path::new("/data/local/tmp")
            ),
            "/host/data/local/tmp",
        );
    }

    #[cfg(unix)]
    #[test]
    fn canonical_dir_resolves_a_symlinked_app_home() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let real = tmp.path().join("data").join("pkg").join("files");
        std::fs::create_dir_all(real.join(".ride")).expect("real home");
        let link_root = tmp.path().join("user").join("0");
        std::fs::create_dir_all(&link_root).expect("link parent");
        std::os::unix::fs::symlink(tmp.path().join("data"), link_root.join("link"))
            .expect("symlink");
        let via_link = link_root.join("link").join("pkg/files/.ride");
        assert_eq!(
            canonical_dir(&via_link),
            real.join(".ride").canonicalize().expect("canonical real"),
            "the /data/user/0 spelling resolves to the real directory"
        );
        assert_eq!(
            canonical_dir(std::path::Path::new("/nonexistent-ride-dir")),
            std::path::Path::new("/nonexistent-ride-dir"),
            "an unresolvable path is left unchanged"
        );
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
