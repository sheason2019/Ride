//! The external processes a workspace runs and keeps alive: the inbox sources
//! that feed an agent. One supervisor owns each connector's lifetime — it
//! starts it, restarts it with backoff when it dies, and follows the config on
//! reload. How a source talks is the driver's own.

pub(crate) mod inbox;

use crate::config::SourceConfig;
use crate::ride::Ride;
use futures::future::BoxFuture;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::task::AbortHandle;
use tokio::time::{sleep, timeout};

/// How long a connection may take to start before it counts as a failure.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a connector must run before a restart resets its backoff.
const STABLE: Duration = Duration::from_secs(60);
const BACKOFF_BASE: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);

/// The workspace's connectors.
#[derive(Clone)]
pub(crate) struct Connectors {
    inner: Arc<Inner>,
}

struct Inner {
    root: PathBuf,
    /// This ride, weakly: an inbox source enqueues through it.
    ride: Weak<Ride>,
    /// The supervisor task of each connector, with the config it runs, so a
    /// reconcile restarts the ones whose config changed and leaves the rest.
    running: Mutex<HashMap<String, Managed>>,
    /// Bumped on each reconcile; one that was overtaken leaves its result
    /// behind.
    generation: AtomicU64,
}

struct Managed {
    fingerprint: String,
    abort: AbortHandle,
}

/// What a connector is, and the config one attempt runs on.
enum Spec {
    Inbox(SourceConfig),
}

/// One connector to keep running.
struct Connector {
    /// The source name.
    name: String,
    spec: Spec,
}

struct Started {
    /// Resolves once the connection has closed.
    closed: BoxFuture<'static, ()>,
}

impl Connectors {
    pub(crate) fn new(root: PathBuf, ride: Weak<Ride>) -> Self {
        Self {
            inner: Arc::new(Inner {
                root,
                ride,
                running: Mutex::new(HashMap::new()),
                generation: AtomicU64::new(0),
            }),
        }
    }

    /// Reconciles the running connectors to the config in the background.
    pub(crate) fn reconcile(&self, sources: BTreeMap<String, SourceConfig>) {
        let inner = self.inner.clone();
        tokio::spawn(async move { inner.reconcile(sources).await });
    }
}

impl Inner {
    async fn reconcile(self: Arc<Self>, sources: BTreeMap<String, SourceConfig>) {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let mut desired: HashMap<String, (Connector, String)> = HashMap::new();
        for (name, source) in &sources {
            if !source.enabled {
                continue;
            }
            let connector = Connector {
                name: name.clone(),
                spec: Spec::Inbox(source.clone()),
            };
            let id = format!("source:{name}");
            desired.insert(id, (connector, fingerprint(name, source)));
        }

        // Stop the running connectors that are gone or whose config changed.
        let stale: Vec<String> = {
            let running = self.running.lock().unwrap_or_else(|p| p.into_inner());
            running
                .iter()
                .filter(|(id, managed)| {
                    desired
                        .get(*id)
                        .is_none_or(|(_, changed)| *changed != managed.fingerprint)
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in stale {
            let managed = self
                .running
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&id);
            if let Some(managed) = managed {
                managed.abort.abort();
            }
        }

        // Start what is missing.
        for (id, (connector, fingerprint)) in desired {
            if self
                .running
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains_key(&id)
            {
                continue;
            }
            let task = tokio::spawn(self.clone().supervise(connector));
            if self.generation.load(Ordering::SeqCst) == generation {
                self.running
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(
                        id,
                        Managed {
                            fingerprint,
                            abort: task.abort_handle(),
                        },
                    );
            } else {
                task.abort();
            }
        }
    }

    async fn supervise(self: Arc<Self>, connector: Connector) {
        let Connector { name, spec } = connector;
        let mut backoff = Backoff::default();
        loop {
            let started = timeout(CONNECT_TIMEOUT, start_connector(&self, &name, &spec)).await;
            match started {
                Ok(Ok(Started { closed })) => {
                    let began = Instant::now();
                    closed.await;
                    if began.elapsed() >= STABLE {
                        backoff.reset();
                    } else {
                        backoff.bump();
                    }
                }
                Ok(Err(error)) => {
                    eprintln!("connector `{name}`: {error}");
                    backoff.bump();
                }
                Err(_) => {
                    eprintln!(
                        "connector `{name}`: no answer within {}s",
                        CONNECT_TIMEOUT.as_secs()
                    );
                    backoff.bump();
                }
            }
            sleep(backoff.next()).await;
        }
    }
}

/// One connection attempt for `spec`, dispatched to its driver.
async fn start_connector(inner: &Inner, name: &str, spec: &Spec) -> Result<Started, String> {
    match spec {
        Spec::Inbox(source) => {
            let closed =
                inbox::start(&inner.root, name.to_string(), source, inner.ride.clone()).await?;
            Ok(Started { closed })
        }
    }
}

/// The config a connector runs on, so a reconcile restarts it when that
/// changes and leaves it alone otherwise.
fn fingerprint<T: serde::Serialize>(name: &str, config: &T) -> String {
    serde_json::to_string(&(name, config)).unwrap_or_default()
}

struct Backoff {
    attempt: u32,
}

impl Default for Backoff {
    fn default() -> Self {
        Self { attempt: 0 }
    }
}

impl Backoff {
    fn reset(&mut self) {
        self.attempt = 0;
    }

    fn bump(&mut self) {
        self.attempt = self.attempt.saturating_add(1);
    }

    fn next(&self) -> Duration {
        let shift = self.attempt.saturating_sub(1).min(6);
        let base = BACKOFF_BASE.saturating_mul(1u32 << shift).min(BACKOFF_MAX);
        base + jitter()
    }
}

/// A small spread so connectors failing together do not retry in lockstep.
fn jitter() -> Duration {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.subsec_nanos())
        .unwrap_or(0);
    Duration::from_millis(u64::from(nanos % 250))
}
