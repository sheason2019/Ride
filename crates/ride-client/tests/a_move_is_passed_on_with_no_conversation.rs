//! A move is passed on as it came, whether or not a conversation stands
//! here: leaving the last one is told to the screen, not dropped with the
//! copy that left.

#[path = "common/std_client.rs"]
mod std_client;

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use ride_kernel::RidePaths;
use std_client::{ConversationMove, DaemonClient};

async fn start_daemon(home: &Path) -> (SocketAddr, ride_kernel::Daemon) {
    std_client::seed_engine(home);
    let daemon = ride_kernel::Daemon::new(ride_kernel::DaemonConfig {
        home: home.to_path_buf(),
        port: 0,
        ..Default::default()
    })
    .await
    .expect("daemon");
    (SocketAddr::from(([127, 0, 0, 1], daemon.port)), daemon)
}

#[tokio::test]
async fn a_move_is_passed_on_with_no_conversation() {
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start_daemon(home.path()).await;
    let client = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));

    let agent = client.create_agent("alice", None, None).await.unwrap();
    let id = agent.id;
    client.select(&id);
    let mut moves = client.take_moves().expect("the screen's feed");
    // The selection's own news is behind us.
    tokio::time::sleep(Duration::from_millis(300)).await;
    while moves.try_recv().is_ok() {}

    client.unselect();

    // No copy stands here now, and the screen is still told so.
    tokio::time::timeout(Duration::from_secs(5), async {
        while !matches!(moves.recv().await, Some(ConversationMove::Whole)) {}
    })
    .await
    .expect("the move that leaves the conversation reaches the screen");
}
