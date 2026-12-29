//! Compile-time build provenance injected by `build.rs` and Cargo.

use serde::Serialize;

use crate::foundation::PROTOCOL_VERSION;

/// Build provenance shared by the central, CLI, peer, and GUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BuildInfo {
    pub version: &'static str,
    pub protocol: &'static str,
    pub git_sha: &'static str,
    pub build_time: &'static str,
}

/// Metadata embedded at build time for diagnostics and `--version`.
pub const BUILD_INFO: BuildInfo = BuildInfo {
    version: env!("CARGO_PKG_VERSION"),
    protocol: PROTOCOL_VERSION,
    git_sha: env!("RIDE_GIT_SHA"),
    build_time: env!("RIDE_BUILD_TIME"),
};

/// Repository URL resolved at build time (`RIDE_REPO_URL`, GitHub Actions env,
/// or `CARGO_PKG_REPOSITORY` from `Cargo.toml`).
pub const REPO_URL: &str = env!("RIDE_REPO_URL");

/// Human-readable version line for `ride --version`.
pub const BUILD_VERSION_LONG: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("RIDE_GIT_SHA"),
    ", ",
    env!("RIDE_BUILD_TIME"),
    ", protocol 0.1.2)"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_info_carries_package_version_and_valid_utc_timestamp() {
        assert_eq!(BUILD_INFO.version, env!("CARGO_PKG_VERSION"));
        assert!(BUILD_VERSION_LONG.starts_with(BUILD_INFO.version));
        assert_eq!(BUILD_INFO.protocol, PROTOCOL_VERSION);
        assert!(BUILD_VERSION_LONG.contains(BUILD_INFO.protocol));
        assert!(!BUILD_INFO.git_sha.is_empty());
        assert!(!REPO_URL.is_empty());
        assert!(!REPO_URL.ends_with('/'));
        assert_eq!(BUILD_INFO.build_time.len(), 20, "{}", BUILD_INFO.build_time);
        assert!(BUILD_INFO.build_time.ends_with('Z'));
        assert_eq!(&BUILD_INFO.build_time[4..5], "-");
        assert_eq!(&BUILD_INFO.build_time[7..8], "-");
        assert_eq!(&BUILD_INFO.build_time[10..11], "T");
        assert_eq!(&BUILD_INFO.build_time[13..14], ":");
        assert_eq!(&BUILD_INFO.build_time[16..17], ":");
    }
}
