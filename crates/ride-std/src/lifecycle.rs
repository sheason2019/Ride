//! The guest's lifecycle hooks (`ride-module-guest`), both roles in one file.
//!
//! A swap replaces the instance whole: every guest static is born empty, and
//! what survives is on disk. `init` is where a replacement rebuilds itself —
//! for the daemon that means opening the workspace again from its sandbox,
//! which doubles as the swap's health probe: a config the new instance cannot
//! read refuses the swap and leaves the old one serving. A client rebuilds
//! nothing: its routing tables refill as subscribers ask again.

use crate::StdComponent;
use crate::ride::kernel::ride_module_host::Module;

/// How a fresh daemon instance finds the home it serves: its sandbox is
/// `<home>/bundles/<bundle>/data`, laid out by the host's `RidePaths`.
fn home_of(sandbox: &std::path::Path) -> Option<std::path::PathBuf> {
    sandbox
        .parent()?
        .parent()?
        .parent()
        .map(std::path::Path::to_path_buf)
}

impl crate::exports::ride::kernel::ride_module_guest::Guest for StdComponent {
    /// Rebuild what this instance serves before the table moves. The daemon
    /// reopens its workspace from disk (the sandbox the host names); a client
    /// only starts its pump — its tables refill when subscribers ask again.
    /// An `Err` keeps the old instance mounted: this is the swap's probe.
    async fn init(m: &Module) -> Result<(), String> {
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("life: init begin {}", m.name());
        }
        crate::platform::rt::ensure_pump_started();
        crate::platform::rt::refresh_host_env().await;
        if m.name() != "ride-std" {
            return Ok(());
        }
        let sandbox = std::path::PathBuf::from(m.sandbox());
        let home = home_of(&sandbox)
            .ok_or_else(|| format!("sandbox `{}` names no daemon home", sandbox.display()))?;
        crate::platform::fs::set_bundle_host_dir(sandbox.clone());
        crate::platform::config::set_config_home(home.clone());
        // Read before opening: a config the disk cannot answer refuses the
        // swap while nothing has been rebuilt yet.
        let config = crate::platform::config::load_config().await?;
        let env = crate::ride::kernel::sys::env().await;
        // The replacement is a different engine, and this is how it learns
        // which one it is: the kernel knows, the guest cannot read its own
        // component. Recorded before the workspace opens so the answer is
        // right for the instance that ends up serving.
        crate::server::set_engine(crate::platform::engine::EngineIdentity::from_env(&env));
        crate::server::reopen_workspace(crate::platform::config::WorkspaceOpenInit {
            config: crate::platform::config::DaemonConfig {
                config,
                home,
                ..crate::platform::config::DaemonConfig::default()
            },
            bundle_host_dir: sandbox,
            machine_code: env.machine_code,
            host_os: env.os,
            host_arch: env.arch,
        })
        .await
        .map_err(|err| err.message)?;
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("life: init done {}", m.name());
        }
        Ok(())
    }

    /// The instance is retiring: its calls have drained, and the store is
    /// about to be aborted. Flush what the documents still owe the disk, say
    /// goodbye on every stream this daemon serves so readers reopen on the
    /// successor, and let the state go.
    async fn teardown(m: &Module) -> Result<(), String> {
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("life: teardown begin {}", m.name());
        }
        let _ = m;
        if crate::server::is_serving() {
            crate::server::retire().await;
        }
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("life: teardown done {}", m.name());
        }
        Ok(())
    }
}
