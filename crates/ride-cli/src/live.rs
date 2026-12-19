//! `ride bundle serve` and live/push `ride bundle dev` loops.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ride_kernel::bundle::{LiveServerOptions, serve_live_module, snapshot_watch_tree};
use ride_kernel::http_client::KernelHttpClient;

use crate::bundle::{install_live_endpoint, print_report, push_local_bundle};

pub async fn serve(
    dir: PathBuf,
    bind: SocketAddr,
    interval_ms: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let handle = serve_live_module(LiveServerOptions {
        dir,
        bind,
        poll_interval: Duration::from_millis(interval_ms.max(100)),
    })
    .await?;
    println!(
        "serving live module {} at {} (Ctrl+C to stop)",
        handle.module_id, handle.url
    );
    println!("  install with: ride bundle install {}", handle.url);
    tokio::signal::ctrl_c().await?;
    println!("stopped live server for {}", handle.module_id);
    Ok(())
}

pub async fn dev_live(
    client: &KernelHttpClient,
    dir: &Path,
    bind: SocketAddr,
    approve: Vec<String>,
    yes: bool,
    interval_ms: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let handle = serve_live_module(LiveServerOptions {
        dir: dir.to_path_buf(),
        bind,
        poll_interval: Duration::from_millis(interval_ms.max(100)),
    })
    .await?;
    install_live_endpoint(client, &handle.url, approve, yes).await?;
    println!(
        "live-watching {} at {} -> {} (Ctrl+C to stop)",
        handle.module_id,
        handle.url,
        client.url()
    );
    tokio::signal::ctrl_c().await?;
    println!("stopped live-watching {}", handle.module_id);
    Ok(())
}

pub async fn dev_push_loop(
    client: &KernelHttpClient,
    source: &str,
    approve: &[String],
    interval_ms: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let source_path = Path::new(source);
    println!("watching {source} -> {} (Ctrl+C to stop)", client.url());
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
        match push_local_bundle(client, source_path, approve).await {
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
