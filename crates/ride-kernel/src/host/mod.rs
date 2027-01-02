//! The host side of the kernel: native OS paths, process spawning, and
//! exclusive central lock.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub(crate) mod lock;
mod process;
mod stdio;

pub use process::{HostProcessEvent, HostSpawnRequest, spawn_process};
pub use stdio::StderrRedirect;

pub fn host_machine_code() -> String {
    static CACHED: OnceLock<String> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            #[cfg(target_os = "macos")]
            let raw = std::process::Command::new("ioreg")
                .args(["-rd1", "-c", "IOPlatformExpertDevice"])
                .output()
                .ok()
                .and_then(|o| {
                    let text = String::from_utf8_lossy(&o.stdout);
                    let line = text.lines().find(|l| l.contains("IOPlatformUUID"))?;
                    Some(line.split_once('=')?.1.replace(['"', ' '], ""))
                });
            #[cfg(target_os = "windows")]
            let raw = std::process::Command::new("reg")
                .args([
                    "query",
                    r"HKLM\SOFTWARE\Microsoft\Cryptography",
                    "/v",
                    "MachineGuid",
                ])
                .output()
                .ok()
                .and_then(|o| {
                    let text = String::from_utf8_lossy(&o.stdout);
                    let line = text.lines().find(|l| l.contains("MachineGuid"))?;
                    line.split_whitespace().last().map(str::to_string)
                });
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let raw = ["/etc/machine-id", "/var/lib/dbus/machine-id"]
                .iter()
                .find_map(|p| std::fs::read_to_string(p).ok())
                .or_else(|| {
                    std::fs::read_to_string(RidePaths::default().root().join("machine-id")).ok()
                });

            let Some(trimmed) = raw
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && !s.chars().all(|c| c == '0' || c == '-'))
            else {
                return String::new();
            };
            fold_machine_id(&trimmed)
        })
        .clone()
}

pub fn host_machine_name() -> Option<String> {
    static CACHED: OnceLock<Option<String>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            #[cfg(unix)]
            {
                let mut buf = [0u8; 256];
                // SAFETY: `buf` is a writable stack buffer of length `buf.len()`.
                let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
                if rc == 0 {
                    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                    if let Ok(name) = std::str::from_utf8(&buf[..end]) {
                        let clean = name.trim();
                        if !clean.is_empty() {
                            return Some(clean.to_string());
                        }
                    }
                }
            }
            for var in ["COMPUTERNAME", "HOSTNAME"] {
                if let Ok(val) = std::env::var(var) {
                    let clean = val.trim();
                    if !clean.is_empty() {
                        return Some(clean.to_string());
                    }
                }
            }
            None
        })
        .clone()
}

fn fold_machine_id(raw: &str) -> String {
    let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
    for b in raw.as_bytes() {
        hash ^= u128::from(*b);
        hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    format!("{hash:032x}").chars().take(6).collect()
}

pub use crate::foundation::DEFAULT_PORT;

static DEFAULT_BUILD_FLAVOR: std::sync::OnceLock<crate::build_info::BuildFlavor> =
    std::sync::OnceLock::new();

/// Pins the process-wide default build flavor (used by `ride-tauri` to align
/// `RidePaths::default()` with the active Tauri bundle identifier).
pub fn set_default_build_flavor(flavor: crate::build_info::BuildFlavor) {
    let _ = DEFAULT_BUILD_FLAVOR.set(flavor);
}

/// Active default build flavor for path resolution.
pub fn default_build_flavor() -> crate::build_info::BuildFlavor {
    DEFAULT_BUILD_FLAVOR
        .get()
        .copied()
        .unwrap_or(crate::build_info::BUILD_FLAVOR)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RidePaths {
    root: PathBuf,
}

impl RidePaths {
    pub fn for_flavor(flavor: crate::build_info::BuildFlavor) -> Self {
        #[cfg(target_os = "android")]
        {
            let _ = flavor;
            // Android's `filesDir` is already isolated per `applicationId`
            // (`com.ride.app`, `com.ride.app.dev`, `com.ride.app.debug`).
            Self::new(default_home_dir().join(".ride"))
        }
        #[cfg(not(target_os = "android"))]
        {
            Self::new(default_home_dir().join(flavor.home_dir_name()))
        }
    }
}

impl Default for RidePaths {
    fn default() -> Self {
        Self::for_flavor(default_build_flavor())
    }
}

pub(crate) fn default_home_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    if let Some(dir) = android_files_dir() {
        return dir;
    }
    if let Ok(base) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        return PathBuf::from(base);
    }
    PathBuf::from(".")
}

#[cfg(target_os = "android")]
pub fn android_package_name() -> Option<String> {
    let cmdline = std::fs::read("/proc/self/cmdline").ok()?;
    let end = cmdline
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(cmdline.len());
    let proc_name = std::str::from_utf8(&cmdline[..end]).ok()?.trim();
    let pkg = proc_name.split(':').next()?.trim();
    if pkg.is_empty() || pkg.contains('/') {
        return None;
    }
    Some(pkg.to_string())
}

#[cfg(target_os = "android")]
fn android_files_dir() -> Option<PathBuf> {
    let pkg = android_package_name()?;
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let uid: u32 = status
        .lines()
        .find_map(|line| {
            line.strip_prefix("Uid:")?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
        .unwrap_or(0);
    let user = uid / 100_000;
    for base in [
        PathBuf::from(format!("/data/user/{user}/{pkg}")),
        PathBuf::from(format!("/data/data/{pkg}")),
    ] {
        if base.exists() {
            let files = base.join("files");
            let _ = std::fs::create_dir_all(&files);
            // `/data/user/<id>/<pkg>` is a symlink to `/data/data/<pkg>`.
            // Hand out the canonical spelling so nothing downstream — least
            // of all a wasm preopen the guest traverses — crosses it.
            return Some(files.canonicalize().unwrap_or(files));
        }
    }
    None
}

impl RidePaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn central_lock(&self) -> PathBuf {
        self.root.join("central.lock")
    }

    pub fn central_holder(&self) -> PathBuf {
        self.root.join("central.json")
    }

    pub fn config(&self) -> PathBuf {
        self.root.join("config.json")
    }

    pub fn state_file(&self) -> PathBuf {
        self.root.join("state.json")
    }

    pub fn centrals_file(&self) -> PathBuf {
        self.root.join("centrals.json")
    }

    pub fn auth_secret(&self) -> PathBuf {
        self.root.join("secret")
    }

    pub fn auth_usrpwd_dict(&self) -> PathBuf {
        self.root.join("usrpwd.dict")
    }

    pub fn copy_local_auth_to(&self, dst: &RidePaths) -> std::io::Result<()> {
        if let Some(parent) = dst.auth_secret().parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(self.auth_secret(), dst.auth_secret())?;
        Ok(())
    }

    pub fn peer_blob_cache(&self) -> PathBuf {
        self.root.join("peer-cache").join("blobs")
    }

    pub fn peer_assets_cache(&self) -> PathBuf {
        self.root.join("peer-cache").join("assets")
    }

    pub fn blob_cache(&self) -> PathBuf {
        self.root.join("blobs").join("sha256")
    }

    pub fn cwasm_cache(&self) -> PathBuf {
        self.root.join("cwasm-cache")
    }

    pub fn asyncapi_oci_cache(&self) -> PathBuf {
        self.root.join("cache").join("asyncapi-oci")
    }

    pub fn registry_auth_path(&self) -> PathBuf {
        self.root.join("registry-auth.json")
    }

    pub fn candidates_cache_path(&self) -> PathBuf {
        self.root.join("candidates-cache.json")
    }

    pub fn tui_log(&self) -> PathBuf {
        self.root.join("logs").join("tui.log")
    }

    pub fn resource_log(&self) -> PathBuf {
        self.root.join("logs").join("resource.log")
    }

    pub fn modules_dir(&self) -> PathBuf {
        self.root.join("modules")
    }

    /// Private data directory isolated to one module (`CanonicalId` -> `/module`).
    pub fn module_sandbox(&self, module_id: &str) -> PathBuf {
        self.root
            .join("sandboxes")
            .join(crate::identity::storage_key(module_id))
    }

    /// Per-module peer UI key-value storage file (`<home>/storage/<storage_key>.json`).
    pub fn module_storage_file(&self, module_id: &str) -> PathBuf {
        self.root
            .join("storage")
            .join(format!("{}.json", crate::identity::storage_key(module_id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn module_sandbox_and_storage_paths_are_collision_free() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(dir.path());
        let ids = [
            "ghcr.io/alice/provider",
            "registry.corp.internal:5000/bob/provider",
            "local/a.b",
            "local/a_b",
            "local/mod-1",
        ];
        let mut sandboxes = HashSet::new();
        let mut storages = HashSet::new();
        for id in ids {
            assert!(sandboxes.insert(paths.module_sandbox(id)));
            assert!(storages.insert(paths.module_storage_file(id)));
        }
    }
}
