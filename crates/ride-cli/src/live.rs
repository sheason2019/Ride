//! File-watching push loop for `ride module dev`.

use std::path::Path;
use std::time::Duration;

use ride_kernel::module::snapshot_watch_tree;
use ride_kernel::{MqClient, RidePaths};

use crate::module::{print_report, push_local_module};

pub async fn dev_push_loop(
    peer: &MqClient,
    paths: &RidePaths,
    source: &str,
    approve: &[String],
    interval_ms: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let source_path = Path::new(source);
    println!("watching {source} -> {} (Ctrl+C to stop)", peer.locator());
    let mut baseline = snapshot_watch_tree(source_path);
    let period = Duration::from_millis(interval_ms.max(100));
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                println!("stopped watching {source}");
                return Ok(());
            }
            _ = tokio::time::sleep(period) => {}
        }
        let next = snapshot_watch_tree(source_path);
        if next == baseline {
            continue;
        }
        let mut settled = next;
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let probe = snapshot_watch_tree(source_path);
            if probe == settled {
                break;
            }
            settled = probe;
        }
        baseline = settled;
        let started = std::time::Instant::now();
        match push_local_module(peer, paths, source_path, approve).await {
            Ok(report) => {
                let ms = started.elapsed().as_millis();
                print!("[{ms}ms] reloaded ");
                print_report(&report);
            }
            Err(err) => {
                eprintln!("[error] reload {source} failed: {err}");
            }
        }
    }
}
