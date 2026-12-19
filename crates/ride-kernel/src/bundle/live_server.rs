//! Local HTTP + WebSocket live module server (`/.ride/live.json`,
//! `/.ride/module.wasm`, `/.ride/assets.tar.gz`, `/.ride/events`).
//!
//! Serves a plain module directory (`module.json` + optional `.wasm` + optional
//! `assets`) and pushes `LiveSignalFrame::Changed` over WebSocket whenever
//! watched files settle after an edit. If declared `assets` are not on disk yet
//! (for example when UI is served via Vite remote registration), packing assets
//! is skipped until the directory exists.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, UNIX_EPOCH};

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tokio::sync::watch;

use super::archive::{self, MAX_BUNDLE_ARTIFACT_BYTES};
use super::distribute::pack_assets_tar_gz;
use super::live::{LiveModuleDescriptor, LiveSignalFrame};
use super::oci_contract::MAX_CONFIG_BYTES;
use super::{confined_source_file, sha256_hex};
use crate::runtime::AbortGuard;
use crate::wasm::ModuleManifest;

#[derive(Debug, Clone)]
pub struct LiveServerOptions {
    pub dir: PathBuf,
    pub bind: SocketAddr,
    pub poll_interval: Duration,
}

pub struct LiveServerHandle {
    pub bound_addr: SocketAddr,
    pub url: String,
    pub module_id: String,
    state: Arc<LiveServerState>,
    _abort: AbortGuard,
}

impl LiveServerHandle {
    /// Re-reads the module directory immediately, updates the served snapshot,
    /// and notifies connected WebSocket clients if the revision changed.
    pub fn reload_now(&self) -> Result<String, String> {
        let next = build_snapshot(&self.state.dir)?;
        let rev = next.descriptor.revision.clone();
        let changed = {
            let mut guard = self
                .state
                .snapshot
                .write()
                .unwrap_or_else(|e| e.into_inner());
            let changed = guard.descriptor.revision != rev;
            *guard = next;
            changed
        };
        if changed {
            let _ = self.state.rev_tx.send(rev.clone());
        }
        Ok(rev)
    }
}

#[derive(Clone)]
struct LiveSnapshot {
    descriptor: LiveModuleDescriptor,
    wasm_bytes: Option<Vec<u8>>,
    assets_tar_gz: Option<Vec<u8>>,
}

struct LiveServerState {
    dir: PathBuf,
    snapshot: RwLock<LiveSnapshot>,
    rev_tx: watch::Sender<String>,
}

/// Starts a live module HTTP + WebSocket server for `opts.dir`.
pub async fn serve_live_module(opts: LiveServerOptions) -> Result<LiveServerHandle, String> {
    let dir = opts
        .dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", opts.dir.display()))?;
    if !dir.is_dir() {
        return Err(format!("`{}` is not a directory", dir.display()));
    }
    let initial = build_snapshot(&dir)?;
    let module_id = initial.descriptor.manifest.id.clone();
    let initial_rev = initial.descriptor.revision.clone();
    let (rev_tx, _) = watch::channel(initial_rev);

    let state = Arc::new(LiveServerState {
        dir: dir.clone(),
        snapshot: RwLock::new(initial),
        rev_tx,
    });

    let app = Router::new()
        .route("/.ride/live.json", axum::routing::get(handle_live_json))
        .route("/.ride/module.wasm", axum::routing::get(handle_live_wasm))
        .route(
            "/.ride/assets.tar.gz",
            axum::routing::get(handle_live_assets),
        )
        .route("/.ride/events", axum::routing::get(handle_live_events))
        .with_state(Arc::clone(&state));

    let listener = tokio::net::TcpListener::bind(opts.bind)
        .await
        .map_err(|err| format!("bind {}: {err}", opts.bind))?;
    let bound_addr = listener
        .local_addr()
        .map_err(|err| format!("local_addr: {err}"))?;
    let host = if bound_addr.ip().is_unspecified() {
        "127.0.0.1".to_string()
    } else if bound_addr.ip().is_ipv6() {
        format!("[{}]", bound_addr.ip())
    } else {
        bound_addr.ip().to_string()
    };
    let url = format!("http://{host}:{}", bound_addr.port());

    let watcher_state = Arc::clone(&state);
    let poll = opts.poll_interval.max(Duration::from_millis(100));
    let task = tokio::spawn(async move {
        let server_fut = async move {
            use axum::serve::ListenerExt;
            let listener = listener.tap_io(|stream| {
                let _ = stream.set_nodelay(true);
            });
            let _ = axum::serve(listener, app).await;
        };
        let watch_fut = watch_directory_loop(watcher_state, poll);
        tokio::select! {
            _ = server_fut => {}
            _ = watch_fut => {}
        }
    })
    .abort_handle();

    Ok(LiveServerHandle {
        bound_addr,
        url,
        module_id,
        state,
        _abort: AbortGuard(task),
    })
}

async fn watch_directory_loop(state: Arc<LiveServerState>, poll: Duration) {
    let mut baseline = snapshot_watch_tree(&state.dir);
    loop {
        tokio::time::sleep(poll).await;
        let next = snapshot_watch_tree(&state.dir);
        if next == baseline {
            continue;
        }
        let mut settled = next;
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(120)).await;
            let probe = snapshot_watch_tree(&state.dir);
            if probe == settled {
                break;
            }
            settled = probe;
        }
        baseline = settled;
        match build_snapshot(&state.dir) {
            Ok(snap) => {
                let rev = snap.descriptor.revision.clone();
                let changed = {
                    let mut guard = state.snapshot.write().unwrap_or_else(|e| e.into_inner());
                    let diff = guard.descriptor.revision != rev;
                    *guard = snap;
                    diff
                };
                if changed {
                    let _ = state.rev_tx.send(rev);
                }
            }
            Err(err) => {
                eprintln!("[live-module] rebuild skipped: {err}");
            }
        }
    }
}

/// Captures `(size, mtime_ns)` for every watched file in `root`, ignoring build
/// caches (`.git`, `node_modules`, `target`, `.worktrees`, `.determinism-check`).
pub fn snapshot_watch_tree(root: &Path) -> BTreeMap<PathBuf, (u64, u128)> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, (u64, u128)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let name = entry.file_name();
            if matches!(
                name.to_str(),
                Some(".git" | "node_modules" | "target" | ".worktrees" | ".determinism-check")
            ) {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                walk(root, &path, out);
            } else if meta.is_file() {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
                out.insert(rel, (meta.len(), mtime));
            }
        }
    }

    let mut out = BTreeMap::new();
    if root.is_file() {
        if let Ok(meta) = std::fs::metadata(root) {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            out.insert(PathBuf::from("."), (meta.len(), mtime));
        }
        return out;
    }
    walk(root, root, &mut out);
    out
}

fn build_snapshot(dir: &Path) -> Result<LiveSnapshot, String> {
    let manifest_path = confined_source_file(dir, dir, Path::new(archive::MANIFEST))?;
    let manifest_bytes = std::fs::read(&manifest_path)
        .map_err(|err| format!("{}: {err}", manifest_path.display()))?;
    if manifest_bytes.len() > MAX_CONFIG_BYTES {
        return Err(format!(
            "module.json is {} bytes, exceeding {MAX_CONFIG_BYTES} byte limit",
            manifest_bytes.len()
        ));
    }
    let raw = String::from_utf8(manifest_bytes)
        .map_err(|err| format!("module.json is not utf-8: {err}"))?;
    let manifest = ModuleManifest::parse(&raw)?;

    let (wasm_bytes, wasm_sha256, wasm_size) = if let Some(wasm) = manifest.wasm.as_deref() {
        let rel = archive::safe_relative(wasm)?;
        let wasm_path = confined_source_file(dir, dir, &rel)?;
        let bytes =
            std::fs::read(&wasm_path).map_err(|err| format!("{}: {err}", wasm_path.display()))?;
        if bytes.len() > MAX_BUNDLE_ARTIFACT_BYTES {
            return Err(format!(
                "wasm module exceeds {MAX_BUNDLE_ARTIFACT_BYTES} byte limit"
            ));
        }
        let sha = sha256_hex(&bytes);
        let size = bytes.len() as u64;
        (Some(bytes), Some(sha), Some(size))
    } else {
        (None, None, None)
    };

    let (assets_tar_gz, assets_sha256, assets_size) =
        if let Some(assets_str) = manifest.normalized_assets() {
            let assets_rel = archive::safe_relative(&assets_str)?;
            let assets_dir = dir.join(&assets_rel);
            if assets_dir.is_dir() {
                let tar_gz = pack_assets_tar_gz(dir, &assets_dir)?;
                if tar_gz.len() > MAX_BUNDLE_ARTIFACT_BYTES {
                    return Err(format!(
                        "assets archive exceeds {MAX_BUNDLE_ARTIFACT_BYTES} byte limit"
                    ));
                }
                let sha = sha256_hex(&tar_gz);
                let size = tar_gz.len() as u64;
                (Some(tar_gz), Some(sha), Some(size))
            } else {
                (None, None, None)
            }
        } else {
            (None, None, None)
        };

    #[derive(Serialize)]
    struct RevisionInput<'a> {
        manifest: &'a ModuleManifest,
        wasm_sha256: &'a Option<String>,
        assets_sha256: &'a Option<String>,
    }
    let rev_bytes = serde_json::to_vec(&RevisionInput {
        manifest: &manifest,
        wasm_sha256: &wasm_sha256,
        assets_sha256: &assets_sha256,
    })
    .map_err(|err| err.to_string())?;
    let revision = sha256_hex(&rev_bytes);

    Ok(LiveSnapshot {
        descriptor: LiveModuleDescriptor {
            revision,
            manifest,
            wasm_sha256,
            wasm_size,
            assets_sha256,
            assets_size,
        },
        wasm_bytes,
        assets_tar_gz,
    })
}

async fn handle_live_json(State(state): State<Arc<LiveServerState>>) -> Response {
    let descriptor = {
        let guard = state.snapshot.read().unwrap_or_else(|e| e.into_inner());
        guard.descriptor.clone()
    };
    match serde_json::to_vec(&descriptor) {
        Ok(body) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/json; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

async fn handle_live_wasm(State(state): State<Arc<LiveServerState>>) -> Response {
    let bytes = {
        let guard = state.snapshot.read().unwrap_or_else(|e| e.into_inner());
        guard.wasm_bytes.clone()
    };
    match bytes {
        Some(bytes) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/wasm"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "module has no wasm binary").into_response(),
    }
}

async fn handle_live_assets(State(state): State<Arc<LiveServerState>>) -> Response {
    let bytes = {
        let guard = state.snapshot.read().unwrap_or_else(|e| e.into_inner());
        guard.assets_tar_gz.clone()
    };
    match bytes {
        Some(bytes) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/gzip"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "module has no packaged assets").into_response(),
    }
}

async fn handle_live_events(
    ws: WebSocketUpgrade,
    State(state): State<Arc<LiveServerState>>,
) -> Response {
    let rx = state.rev_tx.subscribe();
    ws.on_upgrade(move |socket| drive_ws_signals(socket, rx))
}

async fn drive_ws_signals(mut socket: WebSocket, mut rx: watch::Receiver<String>) {
    let initial = rx.borrow_and_update().clone();
    if send_signal(&mut socket, initial).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            changed = rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let rev = rx.borrow_and_update().clone();
                if send_signal(&mut socket, rev).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

async fn send_signal(socket: &mut WebSocket, revision: String) -> Result<(), ()> {
    let frame = LiveSignalFrame::Changed { revision };
    let text = serde_json::to_string(&frame).map_err(|_| ())?;
    socket
        .send(Message::Text(text.into()))
        .await
        .map_err(|_| ())
}
