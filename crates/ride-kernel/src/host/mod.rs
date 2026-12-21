//! The host side of the kernel: native OS paths, process spawning, exclusive
//! lock, and the Axum HTTP/WebSocket gateway.

use std::path::{Path, PathBuf};

pub(crate) mod http;
pub(crate) mod lock;
mod process;
mod stdio;

pub use process::spawn_process;
pub use stdio::StderrRedirect;

static DECLARED_MACHINE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub fn declare_machine(identifier: impl Into<String>) {
    let identifier = identifier.into().trim().to_string();
    if !identifier.is_empty() {
        let _ = DECLARED_MACHINE.set(identifier);
    }
}

pub fn host_machine_code() -> String {
    if let Some(declared) = DECLARED_MACHINE.get() {
        return fold_machine_id(declared);
    }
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
        .or_else(|| std::fs::read_to_string(RidePaths::default().root().join("machine-id")).ok());

    let Some(trimmed) = raw
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.chars().all(|c| c == '0' || c == '-'))
    else {
        return String::new();
    };
    fold_machine_id(&trimmed)
}

fn fold_machine_id(raw: &str) -> String {
    let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
    for b in raw.as_bytes() {
        hash ^= u128::from(*b);
        hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    format!("{hash:032x}").chars().take(6).collect()
}

pub fn host_working_dir() -> String {
    let cwd = std::env::current_dir()
        .ok()
        .map(|dir| dir.display().to_string())
        .unwrap_or_default();
    #[cfg(target_os = "android")]
    if cwd.is_empty() || cwd == "/" {
        return default_home_dir().display().to_string();
    }
    cwd
}

pub const DEFAULT_PORT: u16 = 17433;

pub fn local_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

pub fn is_loopback(typed: &str) -> bool {
    let Ok(url) = url::Url::parse(typed) else {
        return false;
    };
    matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
    )
}

pub fn daemon_url(typed: &str) -> Result<String, String> {
    let typed = typed.trim().trim_end_matches('/');
    if typed.is_empty() {
        return Err("The URL is empty.".into());
    }
    let url = if typed.contains("://") {
        typed.to_string()
    } else {
        let host = typed
            .split('/')
            .next()
            .unwrap_or_default()
            .split(':')
            .next()
            .unwrap_or_default();
        let scheme = if is_local_host(host) { "http" } else { "https" };
        format!("{scheme}://{typed}")
    };
    let parsed = url::Url::parse(&url).map_err(|e| format!("Not a URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("The URL must start with http:// or https://".into());
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("The URL has no host.".into());
    }
    Ok(url)
}

fn is_local_host(host: &str) -> bool {
    if matches!(host, "localhost" | "::1" | "[::1]") || host.starts_with("127.") {
        return true;
    }
    let octets: Option<Vec<u8>> = host.split('.').map(|part| part.parse().ok()).collect();
    match octets.as_deref() {
        Some([10, ..] | [192, 168, ..]) => true,
        Some([172, second, ..]) if (16..=31).contains(second) => true,
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RidePaths {
    root: PathBuf,
}

impl Default for RidePaths {
    fn default() -> Self {
        Self::new(default_home_dir().join(".ride"))
    }
}

fn default_home_dir() -> PathBuf {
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
fn android_files_dir() -> Option<PathBuf> {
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

    pub fn daemon_lock(&self) -> PathBuf {
        self.root.join("daemon.lock")
    }

    pub fn daemon_holder(&self) -> PathBuf {
        self.root.join("daemon.json")
    }

    pub fn config(&self) -> PathBuf {
        self.root.join("config.json")
    }

    pub fn state_file(&self) -> PathBuf {
        self.root.join("state.json")
    }

    pub fn daemons_file(&self) -> PathBuf {
        self.root.join("daemons.json")
    }

    pub fn jwt_key(&self) -> PathBuf {
        self.root.join("jwt-key")
    }

    pub fn client_blob_cache(&self) -> PathBuf {
        self.root.join("client-cache").join("blobs")
    }

    pub fn client_ui_cache(&self) -> PathBuf {
        self.root.join("client-cache").join("ui")
    }

    pub fn blob_cache(&self) -> PathBuf {
        self.root.join("blobs").join("sha256")
    }

    pub fn registry_auth_path(&self) -> PathBuf {
        self.root.join("registry-auth.json")
    }

    pub fn tui_log(&self) -> PathBuf {
        self.root.join("logs").join("tui.log")
    }

    pub fn modules_dir(&self) -> PathBuf {
        self.root.join("modules")
    }

    /// Private data directory isolated to one module (`CanonicalId` -> `/bundle`).
    pub fn module_sandbox(&self, module_id: &str) -> PathBuf {
        self.root
            .join("sandboxes")
            .join(crate::bundle::storage_key(module_id))
    }

    /// Per-module client UI key-value storage file (`<home>/storage/<storage_key>.json`).
    pub fn module_storage_file(&self, module_id: &str) -> PathBuf {
        self.root
            .join("storage")
            .join(format!("{}.json", crate::bundle::storage_key(module_id)))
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
