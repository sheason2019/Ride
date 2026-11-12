use std::path::{Path, PathBuf};

pub const DEFAULT_PORT: u16 = 17433;

/// Where a daemon on this machine can be reached, whatever it binds to.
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
        let scheme = if local_host(host) { "http" } else { "https" };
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

/// Whether a host names this machine or the local network, where plain HTTP
/// is the scheme a daemon there serves.
fn local_host(host: &str) -> bool {
    if matches!(host, "localhost" | "::1" | "[::1]") || host.starts_with("127.") {
        return true;
    }
    let octets: Option<Vec<u8>> = host.split('.').map(|part| part.parse().ok()).collect();
    match octets.as_deref() {
        Some([10, ..]) => true,
        Some([192, 168, ..]) => true,
        Some([172, second, ..]) if (16..=31).contains(second) => true,
        _ => false,
    }
}

/// Where a client keeps its view of a daemon. The native host owns every
/// `~/.ride` file; a guest only needs the root to name the embedded daemon.
///
/// The location is the caller's decision and is carried, never re-derived:
/// production takes [`RidePaths::default`], tests pass their own root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RidePaths {
    root: PathBuf,
}

impl Default for RidePaths {
    /// The real `~/.ride` of whoever is running.
    fn default() -> Self {
        Self::new(home_dir().join(".ride"))
    }
}

fn home_dir() -> PathBuf {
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
            return Some(files);
        }
    }
    None
}

impl RidePaths {
    /// Over an explicit root (tests, embedded daemons).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The workspace root — also the machine home. Everything else hangs
    /// off this.
    pub fn root(&self) -> &Path {
        &self.root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_http_url_with_a_host_reaches_a_daemon() {
        assert_eq!(
            daemon_url(" http://10.0.0.2:7878/ ").as_deref(),
            Ok("http://10.0.0.2:7878")
        );
        assert!(daemon_url("https://ride.example").is_ok());
        assert_eq!(
            daemon_url("10.0.0.2:7878").as_deref(),
            Ok("http://10.0.0.2:7878")
        );
        assert_eq!(
            daemon_url("ride.example:443").as_deref(),
            Ok("https://ride.example:443")
        );
        assert!(daemon_url("ftp://host").is_err());
        assert!(daemon_url("").is_err());
    }
}
