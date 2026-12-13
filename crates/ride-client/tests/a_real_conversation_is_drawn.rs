//! A conversation the size a real one gets, opened the way a client opens it.
//!
//! Every other test writes its own conversation, and a conversation a test
//! writes is six records long. The document that made a screen hang for
//! eighty seconds is three thousand records and seventeen megabytes, and
//! nothing in this crate held one — so the shape the size alone brings went
//! untested, and a screen that drew its status line and no rows passed every
//! test there was.
//!
//! The document here is a copy of a real one, kept outside the repository
//! (it is somebody's conversation). The test says it is skipped when the copy
//! is not there, so the suite stands on a machine that never had one.

#[path = "common/std_client.rs"]
mod std_client;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ride_kernel::{Daemon, DaemonConfig, RidePaths};

use std_client::DaemonClient;

/// Where the real conversation is kept: the sandbox's copy of a workspace.
fn a_real_conversation() -> Option<PathBuf> {
    let root = std::env::var_os("RIDE_REAL_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp/ride-sandbox/root/.ride"));
    let agent = std::env::var("RIDE_REAL_AGENT")
        .unwrap_or_else(|_| "3f5574af-490d-431c-8925-f5de68b2af8e".to_string());
    [
        root.join("bundles/ride-std/data/agents").join(&agent),
        root.join("agents").join(&agent),
    ]
    .into_iter()
    .find(|dir| dir.join("conversation").join("conversation.db").exists())
}

/// The home a daemon serves, with that conversation in it: the agent's
/// directory is what the daemon reads, and copying it is copying the
/// conversation.
fn home_with(agent: &Path, into: &Path) {
    let id = agent.file_name().expect("the agent's id").to_owned();
    let dest = RidePaths::new(into)
        .bundle_sandbox("ride-std")
        .join("agents")
        .join(id);
    std::fs::create_dir_all(&dest).expect("the agent's directory");
    copy_tree(agent, &dest);
}

/// Every file under `from`, into `into`: an agent's directory holds its
/// conversation, its media, and its sub-agents' directories in turn.
fn copy_tree(from: &Path, into: &Path) {
    std::fs::create_dir_all(into).expect("a directory");
    for entry in std::fs::read_dir(from).expect("a directory reads") {
        let entry = entry.expect("an entry");
        let (source, dest) = (entry.path(), into.join(entry.file_name()));
        if source.is_dir() {
            copy_tree(&source, &dest);
        } else {
            std::fs::copy(&source, &dest).expect("a copy");
        }
    }
}

async fn start(home: &Path) -> (SocketAddr, Daemon) {
    std_client::seed_engine(home);
    let daemon = Daemon::new(DaemonConfig {
        home: home.to_path_buf(),
        port: 0,
        ..DaemonConfig::default()
    })
    .await
    .expect("daemon");
    (SocketAddr::from(([127, 0, 0, 1], daemon.port)), daemon)
}

/// The rows a screen draws: the conversation's, read off the copy a client
/// pulled, within the fifteen seconds a reader would wait.
#[tokio::test]
async fn a_real_conversation_draws_its_rows() {
    let Some(agent) = a_real_conversation() else {
        eprintln!("SKIP: no real conversation at the sandbox's copy");
        return;
    };
    let home = tempfile::tempdir().expect("a home");
    home_with(&agent, home.path());
    let (addr, _daemon) = start(home.path()).await;

    let id = agent
        .file_name()
        .expect("the id")
        .to_string_lossy()
        .to_string();
    let client = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    client.select(&id);

    // A screen draws rows: it asks how many the conversation has, and reads
    // each place it can see. Nothing is copied out of the document for it, so
    // what it can draw is the whole of what the document holds.
    let opened = Instant::now();
    let drawn = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let rows = client
                .conversation()
                .borrow()
                .as_ref()
                .map(|snapshot| snapshot.row_count as usize)
                .unwrap_or(0);
            if rows > 1 {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    match drawn {
        Ok(rows) => {
            // The first and the last row, read the way a screen reads them.
            let history = client.conversation();
            let held = history.borrow();
            let held = held.as_ref().expect("a copy");
            let first = client
                .prompt_at(&held.agent_id, 0)
                .expect("a row at the first place")
                .id;
            let last = client
                .prompt_at(&held.agent_id, rows - 1)
                .expect("a row at the last place")
                .id;
            println!(
                "PROBE drew {rows} rows in {:?} (first {first}, last {last})",
                opened.elapsed()
            );
        }
        Err(_) => panic!(
            "no row in 15s: {} rows after {:?}",
            client
                .conversation()
                .borrow()
                .as_ref()
                .map(|snapshot| snapshot.row_count as usize)
                .unwrap_or(0),
            opened.elapsed()
        ),
    }
}
