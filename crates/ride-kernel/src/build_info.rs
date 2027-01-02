//! Compile-time build provenance injected by `build.rs` and Cargo.

use serde::{Deserialize, Serialize};

use crate::foundation::PROTOCOL_VERSION;

/// Build flavor isolating `prod` (tag CI), `dev` (PR CI), and `debug` (local) data and updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildFlavor {
    Prod,
    Dev,
    Debug,
}

impl BuildFlavor {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Prod => "prod",
            Self::Dev => "dev",
            Self::Debug => "debug",
        }
    }

    pub const fn home_dir_name(self) -> &'static str {
        match self {
            Self::Prod => ".ride",
            Self::Dev => ".ride-dev",
            Self::Debug => ".ride-debug",
        }
    }

    pub fn from_tauri_identifier(identifier: &str) -> Self {
        match identifier.trim() {
            "com.ride.app" => Self::Prod,
            "com.ride.app.dev" => Self::Dev,
            _ => Self::Debug,
        }
    }

    const fn parse_compile_time(raw: &str) -> Self {
        let bytes = raw.as_bytes();
        if bytes.len() == 4
            && bytes[0] == b'p'
            && bytes[1] == b'r'
            && bytes[2] == b'o'
            && bytes[3] == b'd'
        {
            Self::Prod
        } else if bytes.len() == 3 && bytes[0] == b'd' && bytes[1] == b'e' && bytes[2] == b'v' {
            Self::Dev
        } else {
            Self::Debug
        }
    }
}

/// Compile-time build flavor resolved by `build.rs`.
pub const BUILD_FLAVOR: BuildFlavor = BuildFlavor::parse_compile_time(env!("RIDE_BUILD_FLAVOR"));

/// Build provenance shared by the central, CLI, peer, and GUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BuildInfo {
    pub version: &'static str,
    pub protocol: &'static str,
    pub flavor: BuildFlavor,
    pub git_sha: &'static str,
    pub build_time: &'static str,
}

impl BuildInfo {
    /// Returns [`BUILD_INFO`] with `flavor` synchronized to the process-wide
    /// runtime [`crate::host::default_build_flavor`].
    pub fn current() -> Self {
        Self::with_flavor(crate::host::default_build_flavor())
    }

    pub const fn with_flavor(flavor: BuildFlavor) -> Self {
        Self {
            flavor,
            ..BUILD_INFO
        }
    }
}

/// Metadata embedded at build time for diagnostics and `--version`.
pub const BUILD_INFO: BuildInfo = BuildInfo {
    version: env!("RIDE_APP_VERSION"),
    protocol: PROTOCOL_VERSION,
    flavor: BUILD_FLAVOR,
    git_sha: env!("RIDE_GIT_SHA"),
    build_time: env!("RIDE_BUILD_TIME"),
};

/// Repository URL resolved at build time (`RIDE_REPO_URL`, GitHub Actions env,
/// or `CARGO_PKG_REPOSITORY` from `Cargo.toml`).
pub const REPO_URL: &str = env!("RIDE_REPO_URL");

/// Human-readable version line for `ride --version`.
pub const BUILD_VERSION_LONG: &str = concat!(
    env!("RIDE_APP_VERSION"),
    " (",
    env!("RIDE_BUILD_FLAVOR"),
    ", ",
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
        assert_eq!(BUILD_INFO.version, env!("RIDE_APP_VERSION"));
        assert!(BUILD_VERSION_LONG.starts_with(BUILD_INFO.version));
        assert_eq!(BUILD_INFO.protocol, PROTOCOL_VERSION);
        assert!(BUILD_VERSION_LONG.contains(BUILD_INFO.protocol));
        assert!(BUILD_VERSION_LONG.contains(BUILD_INFO.flavor.as_str()));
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

    #[test]
    fn build_flavor_maps_home_dirs_and_tauri_identifiers() {
        assert_eq!(BuildFlavor::Prod.home_dir_name(), ".ride");
        assert_eq!(BuildFlavor::Dev.home_dir_name(), ".ride-dev");
        assert_eq!(BuildFlavor::Debug.home_dir_name(), ".ride-debug");

        assert_eq!(
            BuildFlavor::from_tauri_identifier("com.ride.app"),
            BuildFlavor::Prod
        );
        assert_eq!(
            BuildFlavor::from_tauri_identifier("com.ride.app.dev"),
            BuildFlavor::Dev
        );
        assert_eq!(
            BuildFlavor::from_tauri_identifier("com.ride.app.debug"),
            BuildFlavor::Debug
        );
        assert_eq!(
            BuildFlavor::from_tauri_identifier("com.example.other"),
            BuildFlavor::Debug
        );

        let dev_info = BuildInfo::with_flavor(BuildFlavor::Dev);
        assert_eq!(dev_info.flavor, BuildFlavor::Dev);
        assert_eq!(dev_info.version, BUILD_INFO.version);
        assert_eq!(
            BuildInfo::current().flavor,
            crate::host::default_build_flavor()
        );
    }
}
