//! Process resource health stream, sampled via the host's `"sys.info"` capability.

use crate::client::http::{Session, SseStream};
use crate::client::sse::json_stream;
pub use crate::platform::rt::ResourceSnapshot;
use crate::platform::rt::{sleep, spawn, sys_info};
use futures::Stream;
use futures::stream::BoxStream;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

pub fn resource_line(
    daemon: Option<&ResourceSnapshot>,
    client: &ResourceSnapshot,
    client_label: &str,
) -> String {
    let side = |label: &str, snap: &ResourceSnapshot| {
        let mib = snap.process_mem_bytes / (1024 * 1024);
        let cpu = snap.process_cpu_pct.max(0.0);
        format!("{label} CPU {cpu:.0}% MEM {mib}M")
    };
    if daemon.is_some_and(|d| d.pid != 0 && d.pid == std::process::id()) {
        return format!("PERFORMANCE USAGE - {}", side("DAEMON (embedded)", client));
    }
    let daemon = match daemon {
        Some(d) => side("DAEMON", d),
        None => "DAEMON CPU 0% MEM 0M".to_string(),
    };
    format!(
        "PERFORMANCE USAGE - {daemon} | {}",
        side(client_label, client)
    )
}

pub struct ResourceHub {
    sender: watch::Sender<ResourceSnapshot>,
}

impl ResourceHub {
    pub fn new() -> Arc<Self> {
        let (sender, mut receiver) = watch::channel(ResourceSnapshot::default());
        let hub = Arc::new(Self { sender });
        let weak_hub = Arc::downgrade(&hub);
        spawn(async move {
            if let Some(hub) = weak_hub.upgrade() {
                hub.publish(sys_info().await);
            }
            loop {
                tokio::select! {
                    _ = sleep(Duration::from_secs(1)) => {
                        let Some(hub) = weak_hub.upgrade() else {
                            break;
                        };
                        hub.publish(sys_info().await);
                    }
                    changed = receiver.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                }
            }
        });
        hub
    }

    pub fn subscribe(&self) -> watch::Receiver<ResourceSnapshot> {
        self.sender.subscribe()
    }

    fn publish(&self, snapshot: ResourceSnapshot) -> bool {
        self.sender.send_if_modified(|current| {
            if *current == snapshot {
                false
            } else {
                *current = snapshot;
                true
            }
        })
    }

    fn snapshots(&self) -> impl Stream<Item = ResourceSnapshot> + Send + use<> {
        let mut resources = self.subscribe();
        async_stream::stream! {
            loop {
                let snapshot = *resources.borrow_and_update();
                yield snapshot;
                if resources.changed().await.is_err() {
                    break;
                }
            }
        }
    }
}

pub(crate) fn ws_events(hub: &Arc<ResourceHub>) -> BoxStream<'static, String> {
    json_stream(hub.snapshots())
}

#[derive(Debug, Clone)]
pub struct Health {
    session: Arc<Session>,
}

impl Health {
    pub(crate) fn new(session: Arc<Session>) -> Self {
        Self { session }
    }

    pub fn events(&self) -> SseStream<ResourceSnapshot> {
        self.session.live(|| "/api/health/events".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_separate_daemon_is_named_apart_from_the_client() {
        let daemon = ResourceSnapshot {
            pid: u32::MAX,
            process_cpu_pct: 1.2,
            process_mem_bytes: 56 * 1024 * 1024,
            host_cpu_pct: 10.4,
            host_mem_used_bytes: 2144 * 1024 * 1024,
        };
        let line = resource_line(Some(&daemon), &ResourceSnapshot::default(), "TUI");
        assert!(line.contains("DAEMON CPU 1% MEM 56M"), "{line}");
        assert!(line.contains("| TUI"), "{line}");
    }

    #[test]
    fn an_embedded_daemon_folds_into_one_measurement() {
        let daemon = ResourceSnapshot {
            pid: std::process::id(),
            ..ResourceSnapshot::default()
        };
        let client = ResourceSnapshot {
            process_cpu_pct: 2.0,
            process_mem_bytes: 64 * 1024 * 1024,
            ..ResourceSnapshot::default()
        };
        let line = resource_line(Some(&daemon), &client, "GUI");
        assert_eq!(line, "PERFORMANCE USAGE - DAEMON (embedded) CPU 2% MEM 64M");
    }
}
