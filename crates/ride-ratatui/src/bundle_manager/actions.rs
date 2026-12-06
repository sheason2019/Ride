//! The one place the bundle manager touches anything outside itself: it reads
//! a zip off disk, asks the client to install, switch, or remove a bundle, and
//! hands the answer back to the component.
//!
//! Everything here is a boundary, not a component: the manager owns what the
//! screen shows, and this owns the I/O that a screen cannot do.

use std::path::PathBuf;

use crate::engine::ClientError;
use crate::engine::DaemonClient;
use ride_kernel::bundle::{BundleReport, BundleView};

use crate::app::App;
use crate::bus::{ActionResult, BusHandle};
use crate::focus::{AppMode, BundleAction};

/// What one bundle request came back with.
pub enum BundleResult {
    Listed(Result<Vec<BundleView>, ClientError>),
    Installed(Result<BundleReport, ClientError>),
    Enabled(Result<BundleReport, ClientError>),
    Removed(Result<String, ClientError>),
}

/// The `/bundle` command: open the full-screen manager on the current listing.
/// It needs no agent, which is the whole reason the command is local.
pub fn open(app: &mut App, bus: &BusHandle) {
    app.bundles.open();
    app.mode = AppMode::BundleManager;
    refresh(app, bus);
}

/// If the client booted without an engine bundle, open onboarding right away.
pub fn maybe_bootstrap(app: &mut App) {
    if !app.client.engine_ready() {
        app.bundles.open_bootstrap();
        app.mode = AppMode::BundleManager;
    }
}

/// Run one action the manager asked for.
pub fn dispatch(app: &mut App, action: BundleAction, bus: &BusHandle) {
    match action {
        BundleAction::Refresh => refresh(app, bus),
        BundleAction::InstallPath { path } => {
            app.bundles.begin(format!("installing {path}…"));
            let client = app.client.clone();
            bus.push_action(async move {
                let resolved = expand(&path);
                let result = if !resolved.exists() && ride_kernel::bundle::is_remote_spec(&path) {
                    client.bundles_install_url(&path, &[]).await
                } else {
                    match tokio::fs::read(&resolved).await {
                        Ok(bytes) => client.bundles_install(bytes, &[]).await,
                        Err(err) => Err(ClientError::Transport(format!(
                            "{}: {err}",
                            resolved.display()
                        ))),
                    }
                };
                ActionResult::Bundle(BundleResult::Installed(result))
            });
        }
        BundleAction::Enable { name, approve } => {
            app.bundles.begin(format!("enabling {name}…"));
            let client = app.client.clone();
            bus.push_action(async move {
                ActionResult::Bundle(BundleResult::Enabled(
                    client.bundles_set_enabled(&name, true, &approve).await,
                ))
            });
        }
        BundleAction::Upgrade(name) => {
            app.bundles.begin(format!("upgrading {name}…"));
            let client = app.client.clone();
            bus.push_action(async move {
                ActionResult::Bundle(BundleResult::Installed(
                    client.bundles_upgrade(&name, &[]).await,
                ))
            });
        }
        BundleAction::Disable(name) => {
            app.bundles.begin(format!("disabling {name}…"));
            let client = app.client.clone();
            bus.push_action(async move {
                ActionResult::Bundle(BundleResult::Enabled(
                    client.bundles_set_enabled(&name, false, &[]).await,
                ))
            });
        }
        BundleAction::Remove { name, purge } => {
            app.bundles.begin(if purge {
                format!("removing {name} and its data…")
            } else {
                format!("removing {name}…")
            });
            let client = app.client.clone();
            bus.push_action(async move {
                let result = client.bundles_remove(&name, purge).await.map(|_| name);
                ActionResult::Bundle(BundleResult::Removed(result))
            });
        }
    }
}

/// The answer to a request: the component is told what happened.
pub fn handle(app: &mut App, result: BundleResult) {
    match result {
        BundleResult::Listed(Ok(list)) => app.bundles.apply_listed(&list),
        BundleResult::Installed(Ok(report)) | BundleResult::Enabled(Ok(report)) => {
            app.bundles.apply_report(report);
            if app.bundles.in_bootstrap() && app.client.engine_ready() {
                app.bundles.leave();
                app.mode = AppMode::Chat;
            }
        }
        BundleResult::Removed(Ok(name)) => app.bundles.apply_removed(&name),
        BundleResult::Listed(Err(err))
        | BundleResult::Installed(Err(err))
        | BundleResult::Enabled(Err(err))
        | BundleResult::Removed(Err(err)) => app.bundles.apply_error(err),
    }
}

fn refresh(app: &mut App, bus: &BusHandle) {
    app.bundles.begin("loading bundles…");
    let client: DaemonClient = app.client.clone();
    bus.push_call(async move { client.bundles().await }, |result| {
        ActionResult::Bundle(BundleResult::Listed(result))
    });
}

/// A typed path, with `~/` opened to this home. Everything else is handed to
/// the filesystem exactly as typed, so a relative path is relative to where the
/// client runs.
fn expand(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tilde_path_is_opened_to_this_home() {
        if let Ok(home) = std::env::var("HOME") {
            assert_eq!(expand("~/a.zip"), PathBuf::from(home).join("a.zip"));
        }
        assert_eq!(expand("/tmp/a.zip"), PathBuf::from("/tmp/a.zip"));
        assert_eq!(expand("a.zip"), PathBuf::from("a.zip"));
    }
}
