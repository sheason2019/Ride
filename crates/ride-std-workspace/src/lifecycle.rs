//! The guest's lifecycle hooks (`ride-module-guest`), both roles in one file.
//!
//! A swap replaces the instance whole: every guest static is born empty, and
//! what survives is on disk. `init` is where a replacement rebuilds itself —
//! for the daemon that means opening the workspace again from its sandbox,
//! which doubles as the swap's health probe: a config the new instance cannot
//! read refuses the swap and leaves the old one serving. A client rebuilds
//! nothing: its routing tables refill as subscribers ask again.

/// The name this component reports in the lifecycle log.
const MODULE_NAME: &str = "ride-std-workspace";

impl crate::exports::ride::kernel::ride_module_guest::Guest for crate::WorkspaceComponent {
    /// Rebuild what this instance serves before the table moves. The daemon
    /// reopens its workspace from disk (the host paths it persisted at first
    /// open); a client only starts its pump — its tables refill when
    /// subscribers ask again. An `Err` keeps the old instance mounted: this
    /// is the swap's probe.
    async fn init() -> Result<(), String> {
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("life: init begin {MODULE_NAME}");
        }
        crate::platform::rt::ensure_pump_started();
        crate::platform::rt::refresh_host_env().await;
        let paths = crate::platform::config::load_host_paths()?;
        crate::platform::fs::set_bundle_host_dir(paths.bundle_host_dir.clone());
        crate::platform::config::set_config_home(paths.home.clone());
        // Read before opening: a config the disk cannot answer refuses the
        // swap while nothing has been rebuilt yet.
        let config = crate::platform::config::load_config().await?;
        let env = crate::ride::kernel::sys::env().await;
        crate::server::reopen_workspace(crate::platform::config::WorkspaceOpenInit {
            config: crate::platform::config::DaemonConfig {
                config,
                home: paths.home,
                ..crate::platform::config::DaemonConfig::default()
            },
            bundle_host_dir: paths.bundle_host_dir,
            machine_code: env.machine_code,
            host_os: env.os,
            host_arch: env.arch,
        })
        .await
        .map_err(|err| err.message)?;
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("life: init done {MODULE_NAME}");
        }
        Ok(())
    }

    /// The instance is retiring: its calls have drained, and the store is
    /// about to be aborted. Flush what the documents still owe the disk, say
    /// goodbye on every stream this daemon serves so readers reopen on the
    /// successor, and let the state go.
    async fn teardown() -> Result<(), String> {
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("life: teardown begin {MODULE_NAME}");
        }
        // Every instance retires through the same path: one that never
        // opened a workspace has nothing to flush, and `retire` reads that
        // from the state it holds rather than being asked first.
        crate::server::retire().await;
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("life: teardown done {MODULE_NAME}");
        }
        Ok(())
    }
}
