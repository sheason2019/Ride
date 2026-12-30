//! Lightweight, WASM-free reactive presence watcher for saved Centrals.
//!
//! Opens one idle `/zenoh` WebSocket + Zenoh client session per configured
//! remote Central (no module downloads, no Wasmtime mounting, no HTTP polling)
//! and streams live [`CentralPresence`] updates via `tokio::sync::watch`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::task::AbortHandle;

use crate::auth::{CentralEntry, PeerCredential, load_central_prefs};
use crate::host::RidePaths;
use crate::locator::{locator_is_loopback, normalize_locator};
use crate::zenoh_proto::{ZenohGuard, build_peer_config};

use super::ws_tunnel::WsZenohTunnel;

const LOCAL_KEY: &str = "__local__";
const RETRY_INIT_MS: u64 = 250;
const LOOPBACK_RETRY_MAX_MS: u64 = 500;
const RETRY_MAX_MS: u64 = 4_000;
const INITIAL_SETTLE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CentralPresence {
    Checking,
    Online,
    AuthRequired,
    Offline,
}

struct WatchedCentral {
    token: String,
    abort: AbortHandle,
}

impl Drop for WatchedCentral {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

pub struct CentralPresenceWatcher {
    paths: RidePaths,
    statuses_tx: watch::Sender<BTreeMap<String, CentralPresence>>,
    reconnect_tx: watch::Sender<u64>,
    watchers: Mutex<HashMap<String, WatchedCentral>>,
}

impl CentralPresenceWatcher {
    pub fn new(paths: RidePaths) -> Self {
        let initial = BTreeMap::from([(LOCAL_KEY.to_string(), CentralPresence::Online)]);
        let (statuses_tx, _) = watch::channel(initial);
        let (reconnect_tx, _) = watch::channel(0u64);
        Self {
            paths,
            statuses_tx,
            reconnect_tx,
            watchers: Mutex::new(HashMap::new()),
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<BTreeMap<String, CentralPresence>> {
        self.statuses_tx.subscribe()
    }

    pub fn snapshot(&self) -> BTreeMap<String, CentralPresence> {
        self.statuses_tx.borrow().clone()
    }

    pub fn reconnect_all(&self) {
        self.reconnect_tx.send_modify(|n| *n += 1);
    }

    pub fn sync_from_prefs(&self) {
        match load_central_prefs(self.paths.root()) {
            Ok(prefs) => self.sync_entries(&prefs.centrals),
            Err(err) => eprintln!("presence: failed to load central prefs: {err}"),
        }
    }

    pub fn sync_entries(&self, entries: &[CentralEntry]) {
        let mut active_keys = HashSet::new();
        let mut desired: Vec<(String, String, String)> = Vec::new();
        let mut invalid_keys: Vec<String> = Vec::new();

        for entry in entries {
            let raw_key = entry.url.clone();
            if !active_keys.insert(raw_key.clone()) {
                continue;
            }
            match normalize_locator(&entry.url) {
                Ok(normalized) => {
                    desired.push((raw_key, normalized, entry.token.trim().to_string()))
                }
                Err(_) => invalid_keys.push(raw_key),
            }
        }

        let mut guard = self.watchers.lock().unwrap_or_else(|e| e.into_inner());
        let valid_keys: HashSet<&str> = desired.iter().map(|(k, _, _)| k.as_str()).collect();
        guard.retain(|k, _| valid_keys.contains(k.as_str()));

        for key in &invalid_keys {
            set_status(&self.statuses_tx, key, CentralPresence::Offline);
        }

        self.statuses_tx.send_if_modified(|map| {
            let before = map.len();
            map.retain(|k, _| k == LOCAL_KEY || active_keys.contains(k));
            let local_changed = map.insert(LOCAL_KEY.to_string(), CentralPresence::Online)
                != Some(CentralPresence::Online);
            local_changed || map.len() != before
        });

        for (raw_key, normalized_url, token) in desired {
            let token_changed = match guard.get(&raw_key) {
                Some(existing) if existing.token == token => continue,
                Some(_) => {
                    guard.remove(&raw_key);
                    true
                }
                None => false,
            };
            self.statuses_tx.send_if_modified(|map| {
                if !token_changed && map.contains_key(&raw_key) {
                    false
                } else {
                    map.insert(raw_key.clone(), CentralPresence::Checking)
                        != Some(CentralPresence::Checking)
                }
            });
            let abort = tokio::spawn(watch_single_central(
                self.paths.clone(),
                raw_key.clone(),
                normalized_url,
                token.clone(),
                self.reconnect_tx.subscribe(),
                self.statuses_tx.clone(),
            ))
            .abort_handle();
            guard.insert(raw_key, WatchedCentral { token, abort });
        }
    }
}

fn set_status(
    statuses_tx: &watch::Sender<BTreeMap<String, CentralPresence>>,
    key: &str,
    next: CentralPresence,
) {
    statuses_tx.send_if_modified(|map| {
        if map.get(key) == Some(&next) {
            false
        } else {
            map.insert(key.to_string(), next);
            true
        }
    });
}

async fn wait_for_reconnect(reconnect_rx: &mut watch::Receiver<u64>) -> bool {
    reconnect_rx.changed().await.is_ok()
}

async fn wait_retry_or_reconnect(reconnect_rx: &mut watch::Receiver<u64>, retry_ms: u64) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_millis(retry_ms)) => true,
        res = reconnect_rx.changed() => res.is_ok(),
    }
}

async fn watch_single_central(
    paths: RidePaths,
    raw_key: String,
    normalized_url: String,
    token: String,
    mut reconnect_rx: watch::Receiver<u64>,
    statuses_tx: watch::Sender<BTreeMap<String, CentralPresence>>,
) {
    let retry_max_ms = if locator_is_loopback(&normalized_url) {
        LOOPBACK_RETRY_MAX_MS
    } else {
        RETRY_MAX_MS
    };

    loop {
        let credential = if !token.is_empty() {
            PeerCredential::Token(Arc::from(token.as_str()))
        } else {
            match PeerCredential::key(&paths) {
                Ok(cred) => cred,
                Err(_) => {
                    set_status(&statuses_tx, &raw_key, CentralPresence::AuthRequired);
                    if !wait_for_reconnect(&mut reconnect_rx).await {
                        return;
                    }
                    continue;
                }
            }
        };

        let (auth, bearer_token) = match (credential.peer_auth(), credential.bearer_token()) {
            (Ok(auth), Ok(bearer)) => (auth, bearer),
            _ => {
                set_status(&statuses_tx, &raw_key, CentralPresence::AuthRequired);
                if !wait_for_reconnect(&mut reconnect_rx).await {
                    return;
                }
                continue;
            }
        };

        let tunnel = match WsZenohTunnel::start(&normalized_url, bearer_token).await {
            Ok(tunnel) => tunnel,
            Err(_) => {
                set_status(&statuses_tx, &raw_key, CentralPresence::Offline);
                if !wait_retry_or_reconnect(&mut reconnect_rx, retry_max_ms).await {
                    return;
                }
                continue;
            }
        };

        let cfg = match build_peer_config(
            tunnel.local_locator(),
            &auth,
            0,
            false,
            RETRY_INIT_MS,
            retry_max_ms,
        ) {
            Ok(cfg) => cfg,
            Err(_) => {
                set_status(&statuses_tx, &raw_key, CentralPresence::Offline);
                if !wait_for_reconnect(&mut reconnect_rx).await {
                    return;
                }
                continue;
            }
        };

        let session = match zenoh::open(cfg).await {
            Ok(session) => ZenohGuard::new(session),
            Err(_) => {
                if matches!(tunnel.last_http_status(), Some(401 | 403)) {
                    set_status(&statuses_tx, &raw_key, CentralPresence::AuthRequired);
                    drop(tunnel);
                    if !wait_for_reconnect(&mut reconnect_rx).await {
                        return;
                    }
                    continue;
                }
                set_status(&statuses_tx, &raw_key, CentralPresence::Offline);
                if !wait_retry_or_reconnect(&mut reconnect_rx, retry_max_ms).await {
                    return;
                }
                continue;
            }
        };

        let mut dial_rx = tunnel.dial_status_watch();
        let events = match session
            .info()
            .transport_events_listener()
            .history(true)
            .with(flume::bounded(16))
            .await
        {
            Ok(events) => events,
            Err(err) => {
                eprintln!("presence: transport events listener failed for {raw_key}: {err}");
                let _ = session.close().await;
                set_status(&statuses_tx, &raw_key, CentralPresence::Offline);
                if !wait_retry_or_reconnect(&mut reconnect_rx, retry_max_ms).await {
                    return;
                }
                continue;
            }
        };

        let mut settled = false;
        let settle_deadline = tokio::time::Instant::now() + INITIAL_SETTLE_TIMEOUT;
        let mut settle_armed = true;

        loop {
            let has_router = session.info().routers_zid().await.next().is_some();
            let dial_code = *dial_rx.borrow_and_update();

            if has_router {
                settled = true;
                settle_armed = false;
                set_status(&statuses_tx, &raw_key, CentralPresence::Online);
            } else if matches!(dial_code, Some(401 | 403)) {
                set_status(&statuses_tx, &raw_key, CentralPresence::AuthRequired);
                let _ = session.close().await;
                drop(tunnel);
                if !wait_for_reconnect(&mut reconnect_rx).await {
                    return;
                }
                break;
            } else if settled || matches!(dial_code, Some(code) if code != 101) {
                settled = true;
                settle_armed = false;
                set_status(&statuses_tx, &raw_key, CentralPresence::Offline);
            }

            tokio::select! {
                ev = events.recv_async() => {
                    if ev.is_err() {
                        let _ = session.close().await;
                        set_status(&statuses_tx, &raw_key, CentralPresence::Offline);
                        break;
                    }
                }
                res = dial_rx.changed() => {
                    if res.is_err() {
                        let _ = session.close().await;
                        break;
                    }
                }
                _ = tokio::time::sleep_until(settle_deadline), if settle_armed => {
                    settled = true;
                    settle_armed = false;
                }
                res = reconnect_rx.changed() => {
                    let _ = session.close().await;
                    if res.is_err() {
                        return;
                    }
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    use crate::auth::AuthGate;
    use crate::wasm::Orchestrator;
    use crate::zenoh_net::ZenohCentral;

    fn unused_port_url() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);
        format!("http://127.0.0.1:{port}")
    }

    async fn start_test_central(paths: &RidePaths) -> Arc<ZenohCentral> {
        let auth = AuthGate::open(paths).expect("open auth");
        let opened =
            ZenohCentral::open_router(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0), &auth)
                .await
                .expect("open router");
        let orch = Orchestrator::new();
        ZenohCentral::attach(orch, opened)
            .await
            .expect("attach central")
    }

    async fn wait_for_status(
        rx: &mut watch::Receiver<BTreeMap<String, CentralPresence>>,
        key: &str,
        expected: CentralPresence,
    ) {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if rx.borrow_and_update().get(key) == Some(&expected) {
                    return;
                }
                rx.changed().await.expect("watcher alive");
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "timed out waiting for {key} -> {expected:?}, got {:?}",
                rx.borrow().get(key)
            )
        });
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tracks_online_auth_required_offline_and_shutdown_reactively() {
        let tmp = std::env::temp_dir().join(format!("ride-presence-test-{}", uuid::Uuid::new_v4()));
        let paths_ok = RidePaths::new(tmp.join("ok"));
        let paths_other = RidePaths::new(tmp.join("other"));
        let _ = std::fs::remove_dir_all(&tmp);

        let central_ok = start_test_central(&paths_ok).await;
        let central_auth = start_test_central(&paths_other).await;
        let url_ok = central_ok.locator().to_string();
        let url_auth = central_auth.locator().to_string();
        let url_offline = unused_port_url();

        let watcher = CentralPresenceWatcher::new(paths_ok.clone());
        let mut rx = watcher.subscribe();
        watcher.sync_entries(&[
            CentralEntry {
                url: url_ok.clone(),
                token: String::new(),
                last_used: String::new(),
            },
            CentralEntry {
                url: url_auth.clone(),
                token: String::new(),
                last_used: String::new(),
            },
            CentralEntry {
                url: url_offline.clone(),
                token: String::new(),
                last_used: String::new(),
            },
        ]);

        assert_eq!(rx.borrow().get(LOCAL_KEY), Some(&CentralPresence::Online));
        wait_for_status(&mut rx, &url_ok, CentralPresence::Online).await;
        wait_for_status(&mut rx, &url_auth, CentralPresence::AuthRequired).await;
        wait_for_status(&mut rx, &url_offline, CentralPresence::Offline).await;

        central_ok.shutdown().await;
        wait_for_status(&mut rx, &url_ok, CentralPresence::Offline).await;

        central_auth.shutdown().await;
        drop(watcher);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
