use std::path::{Path, PathBuf};

/// Where a daemon keeps its files. One daemon serves one workspace, whose
/// root *is* the machine home (`~/.ride`) — so a single root names every
/// file below it, and there is no second dimension to resolve against.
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

    /// The claim that says a daemon owns this home.
    pub fn daemon_lock(&self) -> PathBuf {
        self.root.join("daemon.lock")
    }

    /// What the daemon holding the claim says about itself. Kept apart from
    /// the claim so it stays readable while that is locked: Windows refuses
    /// readers of a file another handle holds a lock on.
    pub fn daemon_holder(&self) -> PathBuf {
        self.root.join("daemon.json")
    }

    /// The workspace's configuration.
    pub fn config(&self) -> PathBuf {
        self.root.join("config.json")
    }

    /// What this machine has read of the daemons it dialed, one directory per
    /// host: the client's own files, under the same home.
    pub fn cache(&self) -> PathBuf {
        self.root.join("cache")
    }

    /// The key that signs this workspace's access tokens.
    pub fn jwt_key(&self) -> PathBuf {
        self.root.join("jwt-key")
    }
}
