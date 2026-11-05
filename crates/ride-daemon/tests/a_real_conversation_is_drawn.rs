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

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ride_daemon::{Daemon, DaemonClient, DaemonConfig, RidePaths};

/// Where the real conversation is kept: the sandbox's copy of a workspace.
fn a_real_conversation() -> Option<PathBuf> {
    let root = std::env::var_os("RIDE_REAL_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp/ride-sandbox/root/.ride"));
    let agent = std::env::var("RIDE_REAL_AGENT")
        .unwrap_or_else(|_| "3f5574af-490d-431c-8925-f5de68b2af8e".to_string());
    let dir = root.join("agents").join(agent);
    dir.join("conversation")
        .join("snapshot.loro")
        .exists()
        .then(|| dir)
}

/// The home a daemon serves, with that conversation in it: the agent's
/// directory is what the daemon reads, and copying it is copying the
/// conversation.
fn home_with(agent: &Path, into: &Path) {
    let id = agent.file_name().expect("the agent's id").to_owned();
    let dest = into.join("agents").join(id);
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

    // What a screen draws is `rows()`, not `ids()`: a row needs its record,
    // and a record arrives by a page read. Counting `ids()` says the
    // conversation's skeleton landed and nothing about whether a single row
    // can be drawn — which is the difference a screen shows as a status line
    // with no conversation under it.
    // A screen reads the page the client asked for; nothing else fills a row.
    // The read is what a screen does on its own wake, so it is repeated here
    // the way a screen repeats it: until the page it asks for arrives.
    let asked = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(generation) = client.take_latest_request() {
                client.load_latest(generation);
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(asked.is_ok(), "no page was ever asked for");

    let opened = Instant::now();
    let drawn = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let held = client.history().borrow().rows().len();
            if held > 1 {
                return held;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let history = client.history();
    let held = history.borrow();
    match drawn {
        Ok(rows) => println!(
            "PROBE drew {rows} rows of {} ids and {} records in {:?}",
            held.ids().len(),
            held.records().len(),
            opened.elapsed()
        ),
        Err(_) => panic!(
            "no row in 15s: {} ids, {} records after {:?}",
            held.ids().len(),
            held.records().len(),
            opened.elapsed()
        ),
    }
}
