//! This process's health, both ends: what it and its host use, sampled once
//! a second, and the stream that reports it. It samples the process, not the
//! workspace, so it keeps its own hub and its own router — under the same
//! auth middleware as everything else: host resources are not for anonymous
//! peers.

use crate::credential::{AuthState, auth_middleware};
use crate::http::sse::sse;
use crate::http::{Session, SseStream};
use axum::Router;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::routing::get;
use futures::Stream;
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::sync::Arc;
use sysinfo::{Pid, ProcessesToUpdate, System};
use tokio::sync::watch;
use tokio::time::Duration;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct ResourceSnapshot {
    /// The daemon's own pid: a client embedding the daemon recognizes its
    /// own process and folds the two measurements into one.
    pub pid: u32,

    pub process_cpu_pct: f32,

    pub process_mem_bytes: u64,

    pub host_cpu_pct: f32,

    pub host_mem_used_bytes: u64,
}

impl Default for ResourceSnapshot {
    fn default() -> Self {
        Self {
            pid: 0,
            process_cpu_pct: 0.0,
            process_mem_bytes: 0,
            host_cpu_pct: 0.0,
            host_mem_used_bytes: 0,
        }
    }
}

pub struct ResourceSampler {
    sys: System,
    pid: Pid,
}

impl ResourceSampler {
    pub fn new() -> Self {
        let pid = sysinfo::get_current_pid().unwrap_or(Pid::from_u32(0));
        let mut sampler = Self {
            sys: System::new(),
            pid,
        };

        let _ = sampler.refresh();
        sampler
    }

    pub fn refresh(&mut self) -> ResourceSnapshot {
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        self.sys
            .refresh_processes(ProcessesToUpdate::Some(&[self.pid]), true);

        let ncpus = self.sys.cpus().len().max(1) as f32;
        let (process_cpu_pct, process_mem_bytes) = match self.sys.process(self.pid) {
            Some(proc) => (proc.cpu_usage() / ncpus, proc.memory()),
            None => (0.0, 0),
        };

        ResourceSnapshot {
            pid: self.pid.as_u32(),
            process_cpu_pct,
            process_mem_bytes,
            host_cpu_pct: self.sys.global_cpu_usage(),
            host_mem_used_bytes: self.sys.used_memory(),
        }
    }
}

/// What the daemon and the client `client_label` names use, as one line. A
/// client that embeds the daemon is one process: one measurement, named for
/// what it is.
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
    if daemon.is_some_and(|d| d.pid == std::process::id()) {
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

impl Default for ResourceSampler {
    fn default() -> Self {
        Self::new()
    }
}

pub struct ResourceHub {
    sender: watch::Sender<ResourceSnapshot>,
}

impl ResourceHub {
    pub fn new() -> Arc<Self> {
        let mut sampler = ResourceSampler::new();
        let (sender, mut receiver) = watch::channel(sampler.refresh());
        let hub = Arc::new(Self { sender });
        let weak_hub = Arc::downgrade(&hub);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {
                        let Some(hub) = weak_hub.upgrade() else {
                            break;
                        };
                        hub.publish(sampler.refresh());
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
    /// The snapshot now, then one per change.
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

// ---- the serving end ----

pub(crate) fn router(auth: AuthState) -> Router {
    Router::new()
        .route("/api/health/events", get(events))
        .route_layer(axum::middleware::from_fn_with_state(auth, auth_middleware))
        .with_state(ResourceHub::new())
}

async fn events(
    State(hub): State<Arc<ResourceHub>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    sse(hub.snapshots())
}

// ---- the dialing end ----

/// The daemon's own health. Built by the client and held as one of its
/// fields: `client.health.events()`.
#[derive(Debug, Clone)]
pub struct Health {
    session: Arc<Session>,
}

impl Health {
    pub(crate) fn new(session: Arc<Session>) -> Self {
        Self { session }
    }

    /// The daemon's resource use now, then once per change. It reopens
    /// whenever it breaks off, and says so.
    pub fn events(&self) -> SseStream<ResourceSnapshot> {
        self.session.live(|| "/api/health/events".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hub_closes_when_dropped() {
        let hub = ResourceHub::new();
        let mut subscriber = hub.subscribe();
        drop(hub);

        assert!(matches!(
            tokio::time::timeout(Duration::from_millis(100), subscriber.changed()).await,
            Ok(Err(_))
        ));
    }

    #[tokio::test]
    async fn hub_notifies_only_changed_snapshots() {
        let hub = ResourceHub::new();
        let mut subscriber = hub.subscribe();
        let snapshot = *subscriber.borrow_and_update();

        assert!(!hub.publish(snapshot));
        assert!(
            tokio::time::timeout(Duration::from_millis(50), subscriber.changed())
                .await
                .is_err()
        );

        let changed = ResourceSnapshot {
            process_mem_bytes: snapshot.process_mem_bytes + 1,
            ..snapshot
        };
        assert!(hub.publish(changed));
        assert!(subscriber.changed().await.is_ok());
    }

    #[test]
    fn a_separate_daemon_is_named_apart_from_the_client() {
        let daemon = ResourceSnapshot {
            pid: 1,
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
