//! The guest's lifecycle hooks (`ride-module-guest`), both roles in one file.
//!
//! A swap replaces the instance whole: every guest static is born empty, and
//! what survives is on disk. `init` is where a replacement rebuilds itself —
//! for the daemon that means reading the config file again, which doubles as the
//! swap's health probe: a config the new instance cannot read refuses the swap
//! and leaves the old one serving. The agents are `ride-std-agent`'s, and that
//! module's own `init` decides its cold boot.

/// The name this component reports in the lifecycle log.
const MODULE_NAME: &str = "ride-std-workspace";

impl crate::exports::ride::kernel::ride_module_guest::Guest for crate::WorkspaceComponent {
    /// Rebuild what this instance serves before the table moves. The daemon
    /// reopens its workspace from disk (the host paths it persisted at first
    /// open); a client has no workspace to reopen — its tables refill when
    /// subscribers ask again. An `Err` keeps the old instance mounted: this is
    /// the swap's probe.
    async fn init() -> Result<(), String> {
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("life: init begin {MODULE_NAME}");
        }
        // The kernel injected the home and sandbox paths into this instance's
        // environment; the config the disk holds is the health probe — a new
        // instance that cannot read it refuses the swap while the old one
        // keeps serving. Whether this is a cold boot is decided inside from
        // the orchestrator's connect_id, not carried in a channel.
        crate::server::open_workspace()
            .await
            .map_err(|err| err.message)?;
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("life: init done {MODULE_NAME}");
        }
        Ok(())
    }

    /// The instance is retiring: its calls have drained, and the store is
    /// about to be aborted. Say goodbye on every stream this instance holds and
    /// let the state go. In-flight turns belong to the agent module; its own
    /// teardown holds still for them.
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
