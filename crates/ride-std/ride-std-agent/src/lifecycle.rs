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
    let home = std::path::PathBuf::from(
        std::env::var("RIDE_HOME").map_err(|err| format!("RIDE_HOME: {err}"))?,
    );
    crate::state::set_home(home.clone());
    let connect_id = crate::ride::kernel::sys::env().connect_id;
    let cold = is_cold_boot(&connect_id);
    // Mark the rebuild window before touching a document: a lazy open during
    // `init` must not take over a run the retiring instance still answers.
    if !cold {
        REOPENING.store(true, Ordering::Release);
    }
    let agents = crate::state::open_agents(home);
    // Every opened agent's inbox is walked once, and the persistence module's
    // `inbox_waiting` names the rest: a message reaches its agent whether or
    // not a screen is reading.
    crate::inbox::serve(agents.clone());
    // The providers the workspace owns: asked for here, where a cold boot has
    // no other way to learn them. It is asked inside `init` and not before, so
    // a swap's `probe` reaches the *new* instance rather than answering from
    // the old one's table.
    crate::api::fetch_providers().await;
    let opened = if cold {
        recover_interrupted(&agents).await;
        remember_boot(&connect_id);
        true
    } else {
        true
    };
    REOPENING.store(false, Ordering::Release);
    if std::env::var_os("RIDE_LIFE_LOG").is_some() {
        eprintln!("life: init done {MODULE_NAME} opened={opened}");
    }
    Ok(())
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
