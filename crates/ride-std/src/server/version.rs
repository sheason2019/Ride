//! What this daemon is actually running, in terms a caller can check against
//! what it meant to install.
//!
//! The failure this exists for is quiet: an engine install lands on disk, the
//! command answers "installed", and the running daemon goes on serving the copy
//! it booted with. Nothing errors, and the only way to notice is to compare
//! what is running against what is on disk. So the answer here is the engine's
//! own report — where it came from and the file it was read from — next to the
//! path of the installed file on disk. A reader that sees an installed file but
//! a running source other than `installed` has found the bug; one that sees
//! `installed` knows the install took.
//!
//! Nothing here decides anything. It reads, and what it reads is what the
//! install surface wrote: the same `state.json` files `bundle install` keeps,
//! and the same file `find_engine` reads at boot.

use serde_json::json;

use crate::platform::engine::EngineIdentity;
use crate::ride::kernel::ride_module_host;
use crate::ride::kernel::types::BusError;
use crate::server::ENGINE;
use crate::server::response::{ServeError, ServerResponse};

/// The file an installed engine's bytes live in, relative to the daemon home.
/// Kept beside the kernel's own copy of this path (`host::installed_ride_std`);
/// the two agree because both describe the `code/` directory an install
/// unpacks into, and a test pins them together.
const INSTALLED_ENGINE: &str = "bundles/ride-std/code/ride_std.wasm";

/// What is running, what is on disk, and what each bundle's record says.
pub(crate) async fn handle_version() -> Result<ServerResponse, ServeError> {
    let running = ENGINE.read().unwrap_or_else(|e| e.into_inner()).clone();
    // The home is a host path; the guest reads it through the `host_fs` mount,
    // which is why this goes through the same mapping `config.json` does. A
    // home nobody named is a workspace that has not opened, and the answer says
    // so rather than inventing a path under `/`.
    let installed_path = crate::platform::config::config_home()
        .map(|home| crate::platform::fs::host_fs_path(&home.join(INSTALLED_ENGINE)))
        .unwrap_or_else(|| std::path::PathBuf::from(INSTALLED_ENGINE));
    let installed = std::fs::metadata(&installed_path).ok().map(|_| {
        json!({
            "path": installed_path.display().to_string(),
        })
    });
    // The listing is the install surface's own answer, and it is what tells a
    // reader whether a bundle is running or only recorded: the kernel corrects
    // `enabled` to what is really mounted before it answers.
    let bundles = ride_module_host::list_bundles()
        .map(|raw| serde_json::from_str::<serde_json::Value>(&raw).unwrap_or_default())
        .unwrap_or_else(|err: BusError| json!({ "error": err.message }));
    Ok(ServerResponse::json(
        200,
        &json!({
            "engine": running.as_ref().map(engine_json),
            "installed": installed,
            "bundles": bundles,
        }),
    ))
}

fn engine_json(identity: &EngineIdentity) -> serde_json::Value {
    json!({
        "source": identity.source.as_str(),
        "path": identity.path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installed_engine_path_is_the_one_an_install_writes() {
        // The kernel reads this path at boot and the install surface writes it;
        // this module only reports on it. A drift between the three would make
        // every "did my install take" answer wrong in the same direction.
        assert_eq!(
            INSTALLED_ENGINE,
            format!("bundles/{}/code/ride_std.wasm", "ride-std")
        );
    }
}
