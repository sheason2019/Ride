//! The guest's lifecycle hooks (`ride-module-guest`).
//!
//! A swap replaces the instance whole: every guest static is born empty, and
//! what survives is on disk. `init` is where a replacement rebuilds itself —
//! for the daemon that means opening the agents again, which doubles as the
//! swap's health probe: a home the new instance cannot read refuses the swap and
//! leaves the old one serving.
//!
//! Cold versus hot is decided inside, from the orchestrator's `connect_id` and
//! the id this sandbox last recorded at `/bundle/.agent-boot-id`. A cold boot
//! owns the runs a dead process left busy and repairs them; a replacement over a
//! still-serving predecessor leaves those runs to it.

use std::sync::atomic::{AtomicBool, Ordering};

/// The name this component reports in the lifecycle log.
const MODULE_NAME: &str = "ride-std-agent";

/// Where the id this sandbox last booted under is kept. Its own file, not the
/// workspace's `/bundle/.boot-id`: the two modules decide their own cold boots,
/// and one's swap must not look like the other's fresh start.
const BOOT_ID_FILE: &str = "/bundle/.agent-boot-id";

/// Whether a lifecycle `init` is rebuilding this instance right now: a
/// replacement under probe, whose predecessor may still be answering. Opens
/// made during that window keep the busy states the documents hold — those runs
/// belong to the retiring instance.
static REOPENING: AtomicBool = AtomicBool::new(false);

/// Whether this instance is retiring: `teardown` has begun. Never cleared — the
/// instance is not used again.
static RETIRING: AtomicBool = AtomicBool::new(false);

/// Whether a lifecycle `init` is rebuilding this instance right now.
pub(crate) fn is_reopening() -> bool {
    REOPENING.load(Ordering::Acquire)
}

/// Whether this instance is retiring.
pub(crate) fn is_retiring() -> bool {
    RETIRING.load(Ordering::Acquire)
}

pub(crate) async fn init() -> Result<(), String> {
    if std::env::var_os("RIDE_LIFE_LOG").is_some() {
        eprintln!("life: init begin {MODULE_NAME}");
    }
    // The bundle sandbox, mounted at `/bundle` for a module granted `host_fs`:
    // agent rows, media and conversation snapshots all live under it, which is
    // also where every integration test puts its fixtures.
    let root = std::path::PathBuf::from("/bundle");
    std::fs::create_dir_all(&root).map_err(|err| format!("/bundle: {err}"))?;
    let connect_id = crate::ride::kernel::sys::env().connect_id;
    let cold = is_cold_boot(&connect_id);
    // Mark the rebuild window before touching a document: a lazy open during
    // `init` must not take over a run the retiring instance still answers.
    if !cold {
        REOPENING.store(true, Ordering::Release);
    }
    let agents = crate::state::open_agents(root);
    // Every opened agent's inbox is walked once, and the persistence module's
    // `inbox_waiting` names the rest: a message reaches its agent whether or
    // not a screen is reading.
    crate::inbox::serve(agents.clone());
    // A cold boot has no other way to learn the providers, so it asks for them
    // here. A hot swap does not: its `probe` would reach the *retiring*
    // workspace, and the replacement's first real request fetches them instead
    // (`state::ensure_providers`).
    if cold {
        crate::state::ensure_providers().await;
    }
    if cold {
        recover_interrupted(&agents).await;
        remember_boot(&connect_id);
    }
    // The rebuild window ends with this `init`, whatever it found: later lazy
    // opens by this instance settle the runs the predecessor left, which is
    // exactly what a hot swap's replacement exists to do. A window left open
    // would make every open from here on a reader's, and no turn would ever be
    // recovered again.
    REOPENING.store(false, Ordering::Release);
    // What the workspace is told when an agent moves, on the channel it
    // listens to. Every status and config change lands in `agents.changes`, and
    // this is the one place that turns one into a listing update.
    announce_changes(agents.clone());
    if std::env::var_os("RIDE_LIFE_LOG").is_some() {
        eprintln!("life: init done {MODULE_NAME} cold={cold}");
    }
    Ok(())
}

/// Turns every id `agents.changes` names into a `ride-std::agent::changed`
/// frame: a run that starts answering, settles to idle or fails has to reach
/// the listing's screens, and a status nobody announced is a row a screen draws
/// with yesterday's word.
fn announce_changes(agents: std::sync::Arc<crate::agents::Agents>) {
    let mut changes = agents.changes().subscribe();
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        loop {
            match changes.recv().await {
                Ok(agent_id) => crate::api::announce(&agent_id).await,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return,
            }
        }
    }));
}

/// Reopens every agent whose conversation on disk holds a run a dead process
/// left busy, so the repair and the turn it resumes are what a cold boot comes
/// up over. What it reads first is the snapshot alone — no document opened, no
/// lock taken — so the agents with nothing to recover cost one file read each,
/// and an agent that cannot be opened is a warning rather than a daemon that
/// never comes up.
async fn recover_interrupted(agents: &std::sync::Arc<crate::agents::Agents>) {
    let rows = match agents.rows().await {
        Ok(rows) => rows,
        Err(err) => {
            eprintln!("warning: the agents could not be listed for recovery: {err}");
            return;
        }
    };
    for row in rows {
        let Some(home) = agents.store().agent_home(&row.id) else {
            continue;
        };
        if !crate::turn::History::needs_recovery_on_disk(&home).await {
            continue;
        }
        if let Err(err) = agents.agent(&row.id).await {
            eprintln!("warning: agent {} was not recovered: {err}", row.id);
        }
    }
}

pub(crate) async fn teardown() -> Result<(), String> {
    if std::env::var_os("RIDE_LIFE_LOG").is_some() {
        eprintln!("life: teardown begin {MODULE_NAME}");
    }
    RETIRING.store(true, Ordering::Release);
    // What the documents say right now is what the successor reads first, so
    // the pending snapshots go to disk before anything waits.
    if let Some(agents) = crate::state::agents() {
        for agent in agents.opened().await {
            agent.history().persisted().await;
        }
        agents.retire().await;
    }
    // A turn still running is told the process is going: its outcome stays
    // `Detached`, and the successor's first open repairs and resumes it under
    // the breaker.
    crate::cancel::detach_all();
    crate::state::clear();
    if std::env::var_os("RIDE_LIFE_LOG").is_some() {
        eprintln!("life: teardown done {MODULE_NAME}");
    }
    Ok(())
}

/// Whether this `init` is a cold boot: true when the connect id differs from the
/// one the last instance recorded (or nothing was recorded yet). Read-only; the
/// id is committed by [`remember_boot`] only after the open succeeds, so a failed
/// probe does not make the next attempt look like a hot swap.
fn is_cold_boot(connect_id: &str) -> bool {
    let previous = std::fs::read_to_string(std::path::Path::new(BOOT_ID_FILE)).ok();
    previous.as_deref() != Some(connect_id)
}

/// Commit the connect id after a successful open. A later `init` under the same
/// id is a hot swap over this live instance, not a fresh boot.
fn remember_boot(connect_id: &str) {
    let _ = std::fs::write(BOOT_ID_FILE, connect_id);
}
