//! Serving gateway for `ride-std-workspace`: control-plane `Ride` state,
//! strongly-typed `rpc` ops, `models` live stream, and provider table handoff.

use crate::config::{ModelEntry, RideConfig, RideConfigPatch};
use crate::error::{RideError, failure, failure_with_status};
use crate::ride::std_agent::events::Failure;
use crate::ride::std_workspace::rpc::{RpcOp, RpcOutcome, RpcReply, RpcRequest, RpcResponse};
use base64::Engine;
use futures::stream::BoxStream;
use futures::{Stream, StreamExt};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, RwLock};
use tokio::sync::broadcast;

const RPC_CHANNEL: &str = "rpc";
const BOOT_ID_FILE: &str = "/bundle/.boot-id";
static RETIRING: AtomicBool = AtomicBool::new(false);

pub(crate) fn is_retiring() -> bool {
    RETIRING.load(Ordering::Acquire)
}

/// The control plane `ride-std-workspace` holds: active config plus `reloads`
/// broadcast for the `models` live stream.
pub struct Ride {
    config: RwLock<Arc<RideConfig>>,
    pub reloads: broadcast::Sender<()>,
}

impl Ride {
    pub fn open(config: RideConfig) -> Arc<Self> {
        Arc::new(Self {
            config: RwLock::new(Arc::new(config)),
            reloads: broadcast::channel(1).0,
        })
    }

    pub fn config(&self) -> Arc<RideConfig> {
        self.config.read().expect("config lock poisoned").clone()
    }

    pub async fn reload(&self, config: RideConfig) -> Result<(), crate::error::RideError> {
        let extensions = config.extensions.clone();
        *self.config.write().expect("config lock poisoned") = Arc::new(config);
        let _ = self.reloads.send(());
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            crate::ext_host::config_reloaded(&extensions).await;
        }));
        Ok(())
    }
}

static STATE: LazyLock<RwLock<Option<Arc<Ride>>>> = LazyLock::new(|| RwLock::new(None));

pub(crate) fn workspace() -> Result<Arc<Ride>, Failure> {
    STATE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| failure_with_status("unavailable", "workspace not opened", 503))
}

pub async fn open_workspace() -> Result<(), Failure> {
    let home = std::path::PathBuf::from(
        std::env::var("RIDE_HOME")
            .map_err(|err| failure("internal", format!("RIDE_HOME: {err}")))?,
    );
    crate::config::set_config_home(home.clone());
    let config = crate::config::load_config().map_err(|err| failure("internal", err))?;
    let ride = Ride::open(config);
    *STATE.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&ride));
    let bundle_root = PathBuf::from("/bundle");
    std::fs::create_dir_all(&bundle_root)
        .map_err(|err| failure("internal", format!("/bundle: {err}")))?;
    let agents = crate::agents::Agents::new(bundle_root.clone(), ride);
    crate::agents::install(Arc::clone(&agents));
    migrate_legacy_agents(&home, &bundle_root).await;
    Ok(())
}

pub(crate) async fn recover_on_agent_ready() {
    let connect_id = crate::ride::kernel::sys::env().connect_id;
    let previous = std::fs::read_to_string(Path::new(BOOT_ID_FILE)).ok();
    if previous.as_deref() == Some(connect_id.as_str()) {
        return;
    }
    let Ok(agents) = crate::agents::get() else {
        return;
    };
    agents.recover_interrupted().await;
    let _ = std::fs::write(BOOT_ID_FILE, &connect_id);
}

fn copy_dir_if_missing(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_if_missing(&entry.path(), &target)?;
        } else if file_type.is_file() && !target.exists() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// One-time migration from the legacy bundle-shared `bundles/ride-std/data/agents`
/// directory inside `ride_home` into module-isolated sandboxes.
async fn migrate_legacy_agents(ride_home: &Path, bundle_root: &Path) {
    let marker = bundle_root.join(".legacy-agents-migrated");
    if marker.exists() {
        return;
    }
    let legacy_agents = PathBuf::from(crate::ride::kernel::sys::host_fs_path(
        &ride_home
            .join("bundles/ride-std/data/agents")
            .to_string_lossy(),
    ));
    if !legacy_agents.is_dir() {
        let _ = std::fs::write(&marker, b"1");
        return;
    }
    let Ok(entries) = std::fs::read_dir(&legacy_agents) else {
        return;
    };
    let target_agents = bundle_root.join("agents");
    let mut all_ok = true;
    for entry in entries.flatten() {
        let src_dir = entry.path();
        if !src_dir.is_dir() {
            continue;
        }
        let Some(agent_id) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if agent_id.is_empty()
            || agent_id == "."
            || agent_id == ".."
            || agent_id.contains(['/', '\\'])
        {
            continue;
        }
        let dst_dir = target_agents.join(&agent_id);
        let src_agent_json = src_dir.join("agent.json");
        let dst_agent_json = dst_dir.join("agent.json");
        if src_agent_json.is_file() && !dst_agent_json.exists() {
            let _ = std::fs::create_dir_all(&dst_dir);
            if std::fs::copy(&src_agent_json, &dst_agent_json).is_err() {
                all_ok = false;
                continue;
            }
            let src_media = src_dir.join("media");
            if src_media.is_dir()
                && copy_dir_if_missing(&src_media, &dst_dir.join("media")).is_err()
            {
                all_ok = false;
            }
            let src_db = src_dir.join("conversation/conversation.db");
            if src_db.is_file()
                && let Ok(bytes) = std::fs::read(&src_db)
                && crate::persist_api::import_snapshot_bytes(&agent_id, &bytes)
                    .await
                    .is_err()
            {
                all_ok = false;
            }
        }
    }
    if all_ok {
        let _ = std::fs::write(&marker, b"1");
    }
}

/// Retires held streams with a `stream_gone` frame before dropping state.
pub(crate) async fn retire() {
    RETIRING.store(true, Ordering::Release);
    let state = STATE.write().unwrap_or_else(|e| e.into_inner()).take();
    let held: Vec<Arc<PeerStream>> = STREAMS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, stream)| stream)
        .collect();
    for stream in held {
        let (channel, peer) = &stream.key;
        if let Ok(text) = error_frame(failure_with_status(
            "stream_gone",
            "the daemon module was replaced; subscribe again",
            503,
        )) {
            crate::network::emit(channel, Some(peer), text).await;
        }
    }
    crate::agents::clear();
    drop(state);
}

pub(crate) async fn apply_config(
    ride: &Ride,
    config: RideConfig,
) -> Result<Vec<ModelEntry>, Failure> {
    validate_config(&config).await?;
    crate::config::save_config(&config).map_err(invalid_request)?;
    ride.reload(config).await.map_err(|err| err.failure())?;
    Ok(ModelEntry::list(&ride.config()))
}

async fn validate_config(config: &RideConfig) -> Result<(), Failure> {
    if let Some(issue) = config.issues().first() {
        return Err(invalid_request(issue.message()));
    }
    let from_extensions =
        crate::ext_host::config_issues(&crate::ride::std_workspace::ext::ConfigValidateRequest {
            extensions_json: serde_json::to_string(&config.extensions).unwrap_or_default(),
        })
        .await;
    match from_extensions.first() {
        Some(issue) => Err(invalid_request(issue.clone())),
        None => Ok(()),
    }
}

pub(crate) async fn take_frame(channel: &str, peer: &str, text: String) {
    if channel == crate::network::LINK_ERROR {
        eprintln!("warning: link {peer} refused a write: {text}");
        return;
    }
    if channel == crate::network::LINK_GONE {
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        let taken: Vec<Arc<PeerStream>> = streams
            .keys()
            .filter(|key| key.1 == peer)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .filter_map(|key| streams.remove(&key))
            .collect();
        drop(streams);
        for old in taken {
            old.abort.abort();
        }
        return;
    }
    if channel == crate::agent_rpc::AGENT_RPC {
        let peer = peer.to_string();
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            crate::agent_rpc::handle_rpc(peer, text).await;
        }));
        return;
    }
    if channel == RPC_CHANNEL {
        let peer = peer.to_string();
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            answer_rpc(peer, text).await
        }));
        return;
    }
    PeerStream::open(channel, peer.to_string());
}

async fn answer_rpc(peer: String, text: String) {
    let Ok(request) = serde_json::from_str::<RpcRequest>(&text) else {
        return;
    };
    let outcome = match dispatch_op(request.op).await {
        Ok(reply) => RpcOutcome::Ok(reply),
        Err(err) => RpcOutcome::Err(err),
    };
    let frame = RpcResponse {
        id: request.id,
        outcome,
    };
    if let Ok(text) = serde_json::to_string(&frame) {
        crate::network::emit(RPC_CHANNEL, Some(&peer), text).await;
    }
}

async fn dispatch_op(op: RpcOp) -> Result<RpcReply, Failure> {
    let ws = workspace()?;
    match op {
        RpcOp::GetConfig => Ok(RpcReply::Json(to_json(&(*ws.config()))?)),
        RpcOp::PutConfig(json) => {
            let config = serde_json::from_str::<RideConfig>(&json)
                .map_err(RideError::from)
                .map_err(bad_body)?;
            let models = apply_config(&ws, config).await?;
            Ok(RpcReply::Json(to_json(&models)?))
        }
        RpcOp::PatchConfig(json) => {
            let patch = serde_json::from_str::<RideConfigPatch>(&json)
                .map_err(RideError::from)
                .map_err(bad_body)?;
            let mut config = (*ws.config()).clone();
            patch.apply(&mut config);
            let models = apply_config(&ws, config).await?;
            Ok(RpcReply::Json(to_json(&models)?))
        }
        RpcOp::ReloadConfig => {
            let config = crate::config::load_config().map_err(invalid_request)?;
            ws.reload(config).await.map_err(|err| err.failure())?;
            Ok(RpcReply::Json(to_json(&ModelEntry::list(&ws.config()))?))
        }
        RpcOp::ExportAgent(id) => {
            let bytes = crate::bundle::export_agent(&id)
                .await
                .map_err(|err| err.failure())?;
            Ok(RpcReply::Bytes(
                base64::engine::general_purpose::STANDARD.encode(&bytes),
            ))
        }
        RpcOp::ImportBundle(bytes_b64) => {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&bytes_b64)
                .map_err(|err| {
                    failure_with_status("conversation", format!("conversation: {err}"), 400)
                })?;
            let summary = crate::bundle::import_bundle(&ws, bytes)
                .await
                .map_err(|err| err.failure())?;
            Ok(RpcReply::Json(to_json(&summary)?))
        }
        RpcOp::ExtHttp(ext_req) => Ok(RpcReply::ExtHttp(crate::ext_host::ext_http(&ext_req).await)),
    }
}

fn ws_models(ride: Arc<Ride>) -> BoxStream<'static, String> {
    let reloads = heard(ride.reloads.subscribe());
    let lists = futures::stream::once(async {})
        .chain(reloads)
        .map(move |()| ModelEntry::list(&ride.config()));
    json_stream(lists)
}

fn json_stream<T: Serialize + Send + 'static>(
    items: impl Stream<Item = T> + Send + 'static,
) -> BoxStream<'static, String> {
    items
        .filter_map(|item| async move { serde_json::to_string(&item).ok() })
        .boxed()
}

fn heard<T: Clone + Send + 'static>(
    mut receiver: broadcast::Receiver<T>,
) -> impl Stream<Item = T> + Send + 'static {
    async_stream::stream! {
        loop {
            match receiver.recv().await {
                Ok(item) => yield item,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    }
}

fn to_json<T: Serialize>(value: &T) -> Result<String, Failure> {
    serde_json::to_string(value)
        .map_err(|err| failure_with_status("internal", err.to_string(), 500))
}

fn invalid_request(message: impl Into<String>) -> Failure {
    failure_with_status("invalid_request", message, 400)
}

fn bad_body(err: impl std::fmt::Display) -> Failure {
    failure_with_status("bad_body", format!("bad body: {err}"), 400)
}

type StreamKey = (String, String);

static STREAMS: LazyLock<RwLock<HashMap<StreamKey, Arc<PeerStream>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

struct PeerStream {
    key: StreamKey,
    abort: futures::future::AbortHandle,
}

impl PeerStream {
    #[cfg(test)]
    fn held(channel: &str, peer: &str) -> Option<Arc<PeerStream>> {
        STREAMS
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(channel.to_string(), peer.to_string()))
            .cloned()
    }

    fn replace(
        channel: &str,
        peer: String,
    ) -> (Arc<PeerStream>, futures::future::AbortRegistration) {
        let key = (channel.to_string(), peer);
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = streams.remove(&key) {
            old.abort.abort();
        }
        let (abort, registration) = futures::future::AbortHandle::new_pair();
        let held = Arc::new(PeerStream {
            key: key.clone(),
            abort,
        });
        streams.insert(key, held.clone());
        (held, registration)
    }

    fn open(channel: &str, peer: String) {
        let (held, registration) = Self::replace(channel, peer);
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            let _ = futures::future::Abortable::new(held.serve(), registration).await;
        }));
    }

    async fn serve(self: Arc<Self>) {
        let (channel, peer) = &self.key;
        let ride = match workspace() {
            Ok(ride) => ride,
            Err(_) => {
                Self::retire(&self);
                return;
            }
        };
        let mut frames = if channel == "models" {
            ws_models(ride)
        } else if channel == crate::agent_rpc::AGENTS_STREAM {
            match crate::agent_rpc::ws_agents().await {
                Ok(stream) => stream,
                Err(failure) => {
                    if let Ok(text) = error_frame(failure) {
                        crate::network::emit(channel, Some(peer), text).await;
                    }
                    Self::retire(&self);
                    return;
                }
            }
        } else {
            if let Ok(text) = error_frame(failure_with_status("not_found", "not found", 404)) {
                crate::network::emit(channel, Some(peer), text).await;
            }
            Self::retire(&self);
            return;
        };
        while let Some(text) = frames.next().await {
            if !crate::network::emit(channel, Some(peer), text).await {
                break;
            }
        }
        Self::retire(&self);
    }

    fn retire(&self) {
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        if streams
            .get(&self.key)
            .is_some_and(|held| std::ptr::eq(Arc::as_ptr(held), self))
        {
            streams.remove(&self.key);
        }
    }

    #[cfg(test)]
    fn held_at(key: StreamKey) -> Self {
        Self {
            key,
            abort: futures::future::AbortHandle::new_pair().0,
        }
    }
}

fn error_frame(failure: Failure) -> Result<String, serde_json::Error> {
    serde_json::to_string(&serde_json::json!({
        "type": "error",
        "failure": failure,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_link_ends_all_streams_a_peer_holds() {
        let mut streams = STREAMS.write().unwrap_or_else(|e| e.into_inner());
        let key = ("models".to_string(), "machine@goodbye".to_string());
        let stream = Arc::new(PeerStream::held_at(key.clone()));
        streams.insert(key, Arc::clone(&stream));
        let kept_key = ("models".to_string(), "machine@stays".to_string());
        let kept = Arc::new(PeerStream::held_at(kept_key.clone()));
        streams.insert(kept_key.clone(), Arc::clone(&kept));
        drop(streams);

        futures::executor::block_on(take_frame(
            crate::network::LINK_GONE,
            "machine@goodbye",
            String::new(),
        ));

        assert!(PeerStream::held("models", "machine@goodbye").is_none());
        assert!(stream.abort.is_aborted());
        assert!(PeerStream::held("models", "machine@stays").is_some() && !kept.abort.is_aborted());
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&kept_key);
    }

    #[test]
    fn a_resubscribed_listing_replaces_the_stream_it_has() {
        let peer = "machine@list".to_string();
        let key = ("models".to_string(), peer.clone());
        let held = Arc::new(PeerStream::held_at(key.clone()));
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), held.clone());

        let (_replacement, _reg) = PeerStream::replace("models", peer.clone());

        let replaced = PeerStream::held("models", &peer).expect("a stream is still held");
        assert!(!Arc::ptr_eq(&held, &replaced));
        assert!(held.abort.is_aborted());
        STREAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    }

    #[test]
    fn reload_rpc_wire_shape_matches_cli_client() {
        let raw = r#"{"id":"req-1","op":"ReloadConfig"}"#;
        let req: RpcRequest = serde_json::from_str(raw).expect("reload op parses");
        assert!(matches!(req.op, RpcOp::ReloadConfig));
        let resp = RpcResponse {
            id: req.id,
            outcome: RpcOutcome::Ok(RpcReply::Json("[]".into())),
        };
        let encoded = serde_json::to_value(&resp).expect("response encodes");
        assert_eq!(encoded["id"], "req-1");
        assert_eq!(encoded["outcome"]["Ok"]["Json"], "[]");
    }
}
