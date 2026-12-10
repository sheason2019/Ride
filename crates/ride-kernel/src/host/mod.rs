//! The host side of the kernel: the native capabilities a daemon is made of.
//!
//! * `engine` — which wasm files this process runs, and where they came from;
//! * `process` — spawning a host process and pumping its pipes;
//! * `daemon` — the daemon config, the exclusive lock that makes a second
//!   daemon refuse to start, and the running-daemon handle;
//! * `server` — booting the engine onto an orchestrator and serving HTTP +
//!   WebSocket;
//! * `http` — the Axum gateway's own handlers (auth, the bus door).
//!
//! Those files are this module's layout, not its interface: what a caller may
//! name is what the re-exports below say, so a later merge or split of them is
//! a change no caller can observe.
//!
//! What stays here is the vocabulary the rest of the crate addresses this
//! module by: the machine code, the home layout ([`RidePaths`]), the loopback
//! and URL rules, and the `ride-std` bundle the daemon serves.

use std::path::{Path, PathBuf};

// The files below are this module's own layout, not its interface: what a
// caller may name is what the `pub use` lines say. Keeping them private means
// a later split or merge of these files is a change no caller can observe.
mod daemon;
mod handle;
mod http;
mod lock;
mod process;
mod server;
mod stdio;

pub use daemon::{DaemonConfig, DaemonError};
pub use handle::Daemon;
pub use process::spawn_process;
pub(crate) use server::serve_daemon_with_auth;
pub use server::{
    HostedWasmServer, boot_client_orchestrator, boot_thin_client_orchestrator,
    boot_wasm_orchestrator, serve_wasm_daemon,
};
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
        .find_map(|p| std::fs::read_to_string(p).ok());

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

    /// Encode a bundle or module name into a collision-free single directory
    /// segment (`a.b` -> `a_2eb`, `a_b` -> `a_5fb`, `ModA` -> `_4dod_41`).
    pub fn encode_sandbox_segment(raw: &str) -> String {
        if raw.is_empty() {
            return "_empty".to_string();
        }
        let mut out = String::with_capacity(raw.len());
        for byte in raw.bytes() {
            if byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' {
                out.push(byte as char);
            } else {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "_{byte:02x}");
            }
        }
        out
    }

    /// The legacy bundle-level data directory.
    pub fn bundle_sandbox(&self, bundle_name: &str) -> PathBuf {
        self.root
            .join("bundles")
            .join(Self::encode_sandbox_segment(bundle_name))
            .join("data")
    }

    /// The private data directory isolated to one `(bundle, module)` (`/bundle`).
    pub fn module_sandbox(&self, bundle_name: &str, module_name: &str) -> PathBuf {
        self.root
            .join("bundles")
            .join(Self::encode_sandbox_segment(bundle_name))
            .join("modules")
            .join(Self::encode_sandbox_segment(module_name))
            .join("data")
    }

    /// Per-`(bundle, module)` client UI key-value storage file.
    pub fn client_ui_storage(&self, bundle_name: &str, module_name: &str) -> PathBuf {
        self.root
            .join("client-cache")
            .join("ui-storage")
            .join(Self::encode_sandbox_segment(bundle_name))
            .join(format!(
                "{}.json",
                Self::encode_sandbox_segment(module_name)
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn sandbox_segments_are_collision_free() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(dir.path());
        let pairs = [
            ("a.b", "m.1"),
            ("a_b", "m_1"),
            ("a_2eb", "m_2e1"),
            ("a-b", "m-1"),
            ("A.b", "M.1"),
            ("ab", "m1"),
            ("", ""),
        ];
        let mut sandboxes = HashSet::new();
        let mut storages = HashSet::new();
        for (bundle, module) in pairs {
            assert!(sandboxes.insert(paths.module_sandbox(bundle, module)));
            assert!(storages.insert(paths.client_ui_storage(bundle, module)));
        }
    }
}
