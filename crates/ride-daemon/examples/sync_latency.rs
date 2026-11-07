//! How long a message takes to travel from the client's send to the daemon
//! taking it in: the sync path's latency, measured on a real conversation.
//!
//! A throwaway workspace is seeded with a copy of the conversation given and
//! served by an embedded daemon whose model points at a dead endpoint. The
//! take-in is measured before any model call, so nothing real is billed and the
//! run that follows the take-in fails fast. A loopback client sends a message
//! and the clock stops when the entry leaves the copy's inbox — the take-in's
//! own write, synced back over the stream.
//!
//! The conversation is a copy: the real one is never touched. Run it on a
//! snapshot pulled from a daemon's workspace, e.g.
//!
//! ```text
//! scp server:~/.ride/agents/<id>/conversation/snapshot.loro /tmp/feifei.loro
//! cargo run --release --example sync_latency -- /tmp/feifei.loro 5
//! ```

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use ride_daemon::{Daemon, DaemonClient, DaemonConfig, RidePaths};
use ride_runtime::RideConfig;
use uuid::Uuid;

/// The bench agent's id, fixed so the seeded row and the copy agree.
const BENCH_ID: &str = "00000000-0000-0000-0000-0000000000b1";

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let snapshot = PathBuf::from(
        args.next()
            .expect("usage: sync_latency <snapshot.loro> [rounds]"),
    );
    let rounds: usize = args
        .next()
        .map(|s| s.parse().expect("rounds is a number"))
        .unwrap_or(5);
    let bytes = std::fs::read(&snapshot).expect("read the conversation snapshot");

    let home = tempfile::tempdir().expect("a temp home");
    seed_workspace(home.path(), &bytes);

    // The model resolves so the take-in goes through; the endpoint is dead so
    // the run that follows bills nothing and fails fast.
    let config: RideConfig = serde_json::from_value(serde_json::json!({
        "providers": {
            "bench": {
                "apiType": "openai_chat_complete",
                "base_url": "http://127.0.0.1:9/v1",
                "api_key": "bench",
                "models": { "bench-model": { "context_length": 200000 } }
            }
        }
    }))
    .expect("the bench config");

    let daemon = Daemon::new(DaemonConfig {
        home: home.path().to_path_buf(),
        config,
        bind: std::net::Ipv4Addr::LOCALHOST.into(),
        port: 0,
        remote_secret: None,
    })
    .await
    .expect("the daemon starts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url);

    // Open the copy and the stream before timing: a cold open is not the sync
    // path under test.
    client
        .prompts
        .pull(BENCH_ID)
        .await
        .expect("pull the conversation");
    client.select(BENCH_ID);
    wait_ready(&client).await;

    let rows = client
        .prompts
        .view_of(BENCH_ID)
        .map(|v| v.row_count())
        .unwrap_or(0);
    eprintln!(
        "conversation: {} rows, snapshot {} bytes",
        rows,
        bytes.len()
    );

    // A warm-up round, discarded: the first take-in settles the run loop.
    let _ = one_round(&client, "warm-up").await;

    let mut samples = Vec::new();
    for n in 0..rounds {
        match one_round(&client, &format!("bench ping {n}")).await {
            Some(latency) => {
                eprintln!("round {n}: {:.1} ms", ms(latency));
                samples.push(latency);
            }
            None => eprintln!("round {n}: timed out — the entry was never taken in"),
        }
    }

    if !samples.is_empty() {
        samples.sort();
        let mean = samples.iter().sum::<Duration>() / samples.len() as u32;
        eprintln!("---");
        eprintln!(
            "send -> take-in, {} rounds: min {:.1} ms / median {:.1} ms / mean {:.1} ms / max {:.1} ms",
            samples.len(),
            ms(samples[0]),
            ms(samples[samples.len() / 2]),
            ms(mean),
            ms(samples[samples.len() - 1]),
        );
    }

    drop(client);
    drop(daemon);
}

/// Writes the agent row and the conversation copy where the daemon reads them.
fn seed_workspace(home: &std::path::Path, snapshot: &[u8]) {
    // The conversation carries its agent's model in the document, and the
    // daemon settles the row to it on open. Point it at the bench model so the
    // take-in resolves against the dummy config, not the source workspace's
    // real model. The rows — what the sync cost is made of — are untouched.
    let doc = loro::LoroDoc::new();
    doc.import(snapshot).expect("import the conversation");
    let config = doc.get_map("config");
    config
        .insert("model", "bench-model")
        .expect("set the model");
    let _ = config.delete("effort");
    doc.commit();
    doc.compact_change_store();
    let snapshot = doc
        .export(loro::ExportMode::Snapshot)
        .expect("export the copy");

    let agent = home.join("agents").join(BENCH_ID);
    std::fs::create_dir_all(agent.join("conversation")).expect("agent dir");
    let row = serde_json::json!({
        "id": BENCH_ID,
        "name": "绯绯",
        "model": "bench-model",
        "created_at": "2026-01-01T00:00:00+00:00",
        "parent_id": null,
        "description": null,
        "avatar": null,
        "role": "agent",
        "archived": false,
    });
    std::fs::write(agent.join("agent.json"), serde_json::to_vec(&row).unwrap())
        .expect("the agent row");
    std::fs::write(agent.join("conversation").join("snapshot.loro"), &snapshot)
        .expect("the conversation copy");
}

/// Waits until the stream has opened the runtime and landed the copy.
async fn wait_ready(client: &DaemonClient) {
    for _ in 0..400 {
        if client.prompts.view_of(BENCH_ID).is_some() && client.history().borrow().is_some() {
            tokio::time::sleep(Duration::from_millis(300)).await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the copy never landed");
}

/// Sends one message and times until the daemon takes it in: the entry leaves
/// the copy's inbox, the take-in's write synced back. None on timeout.
async fn one_round(client: &DaemonClient, text: &str) -> Option<Duration> {
    let before: HashSet<Uuid> = client
        .prompts
        .view_of(BENCH_ID)?
        .inbox()
        .iter()
        .map(|e| e.id)
        .collect();

    let start = Instant::now();
    client
        .prompts
        .chat(
            BENCH_ID,
            &[ride_ai::ContentBlock::Text { text: text.into() }],
        )
        .await
        .ok()?;

    // The entry this send appended to the local copy.
    let entry = client
        .prompts
        .view_of(BENCH_ID)?
        .inbox()
        .iter()
        .find(|e| !before.contains(&e.id))
        .map(|e| e.id)?;
    // The take-in marks the entry taken (the consume pass's own write, right
    // after the agent accepts the turn) and the run that follows removes it.
    // Either is the daemon having started on the message; the mark is the
    // first of the two, before any model call.
    let deadline = start + Duration::from_secs(20);
    while Instant::now() < deadline {
        let view = client.prompts.view_of(BENCH_ID)?;
        match view.inbox().iter().find(|e| e.id == entry) {
            None => return Some(start.elapsed()),
            Some(e) if e.taken.is_some() => return Some(start.elapsed()),
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    None
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}
