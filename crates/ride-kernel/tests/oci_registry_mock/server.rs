use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use flate2::Compression;
use flate2::write::GzEncoder;
use ride_kernel::module::{
    LoaderContext, ModuleLoader, OCI_MANIFEST_MEDIA_TYPE, RIDE_ASSETS_LAYER_MEDIA_TYPE,
    RIDE_MODULE_METADATA_MEDIA_TYPE, RIDE_WASM_MEDIA_TYPE, WASM_CONFIG_MEDIA_TYPE, WasmOciConfig,
    inspect_wasm_component_meta, sha256_hex,
};
use ride_kernel::{NodeRole, Orchestrator, RidePaths, WasmRuntime};
use serde_json::json;

#[derive(Clone)]
pub struct ManifestEntry {
    pub media_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
pub struct MockState {
    pub expected_token: String,
    pub manifests: Mutex<HashMap<String, ManifestEntry>>,
    pub blobs: Mutex<HashMap<String, Vec<u8>>>,
    pub tampered_blobs: Mutex<HashMap<String, Vec<u8>>>,
    pub remaining_429s: AtomicUsize,
    pub manifest_head_hits: AtomicUsize,
    pub manifest_get_hits: AtomicUsize,
    pub blob_cdn_hits: Mutex<HashMap<String, usize>>,
    pub cdn_base_url: Mutex<String>,
    pub cdn_saw_auth: AtomicUsize,
}

pub struct ModuleRevision {
    pub manifest_digest: String,
    pub wasm_digest: String,
    pub assets_digest: String,
}

fn fixture_wasm() -> Vec<u8> {
    static WASM: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    WASM.get_or_init(|| {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello-module");
        let artifact = dir.join("target/wasm32-wasip3/release/hello_module.wasm");
        if !artifact.is_file() {
            let out = std::process::Command::new(env!("CARGO"))
                .current_dir(&dir)
                .env("CARGO_TARGET_DIR", dir.join("target"))
                .args(["build", "--release", "--target", "wasm32-wasip3"])
                .output()
                .expect("cargo runs for hello-module");
            assert!(out.status.success());
        }
        std::fs::read(&artifact).expect("read hello_module.wasm")
    })
    .clone()
}

fn build_assets_tar_gz(js: &[u8]) -> Vec<u8> {
    let mut gz_buf = Vec::new();
    {
        let gz = GzEncoder::new(&mut gz_buf, Compression::default());
        let mut builder = tar::Builder::new(gz);
        let mut hdr = tar::Header::new_ustar();
        hdr.set_size(js.len() as u64);
        hdr.set_mode(0o644);
        hdr.set_cksum();
        builder.append_data(&mut hdr, "entry.js", js).unwrap();
        builder.into_inner().unwrap().finish().unwrap();
    }
    gz_buf
}

pub fn publish_module(
    state: &MockState,
    repo: &str,
    module_id: &str,
    tag: &str,
    version: &str,
    protocol: &str,
    ui_js: &[u8],
) -> ModuleRevision {
    publish_module_with_perms(
        state,
        repo,
        module_id,
        (tag, version, protocol),
        ui_js,
        &[ride_kernel::VIRTUAL_HOST_FS],
    )
}

pub fn publish_module_with_perms(
    state: &MockState,
    repo: &str,
    module_id: &str,
    (tag, version, protocol): (&str, &str, &str),
    ui_js: &[u8],
    uses_perms: &[&str],
) -> ModuleRevision {
    let mut ch_map = serde_json::Map::new();
    let mut op_map = serde_json::Map::new();
    for (i, &ch) in uses_perms.iter().enumerate() {
        let key = format!("c{i}");
        ch_map.insert(key.clone(), json!({ "address": ch }));
        op_map.insert(
            format!("o{i}"),
            json!({
                "action": "send",
                "channel": { "$ref": format!("#/channels/{key}") },
                "x-mode": "virtual",
            }),
        );
    }
    publish_module_with_asyncapi_json(
        state,
        repo,
        module_id,
        (tag, version, protocol),
        ui_js,
        json!({
            "asyncapi": "3.0.0",
            "info": { "title": module_id, "version": version },
            "channels": ch_map,
            "operations": op_map,
        }),
    )
}

pub fn publish_module_with_asyncapi_json(
    state: &MockState,
    repo: &str,
    module_id: &str,
    (tag, version, protocol): (&str, &str, &str),
    ui_js: &[u8],
    permissions: serde_json::Value,
) -> ModuleRevision {
    let wasm = fixture_wasm();
    let assets_gz = build_assets_tar_gz(ui_js);
    let metadata = json!({
        "id": module_id,
        "version": version,
        "protocol": protocol,
        "asyncapi": permissions,
        "wasm": "hello.wasm",
        "assets": "ui/hello"
    });
    let metadata_bytes = serde_json::to_vec(&metadata).unwrap();
    let wasm_hex = sha256_hex(&wasm);
    let meta_hex = sha256_hex(&metadata_bytes);
    let assets_hex = sha256_hex(&assets_gz);

    let wasm_cfg = WasmOciConfig {
        created: None,
        architecture: "wasm".to_string(),
        os: "wasip3".to_string(),
        layer_digests: vec![format!("sha256:{wasm_hex}")],
        component: inspect_wasm_component_meta(&wasm).unwrap_or(None),
    };
    let cfg_bytes = serde_json::to_vec(&wasm_cfg).unwrap();
    let cfg_hex = sha256_hex(&cfg_bytes);

    let manifest = json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST_MEDIA_TYPE,
        "config": {
            "mediaType": WASM_CONFIG_MEDIA_TYPE,
            "digest": format!("sha256:{cfg_hex}"),
            "size": cfg_bytes.len()
        },
        "layers": [
            {
                "mediaType": RIDE_WASM_MEDIA_TYPE,
                "digest": format!("sha256:{wasm_hex}"),
                "size": wasm.len(),
                "annotations": {
                    "org.opencontainers.image.title": "hello.wasm"
                }
            },
            {
                "mediaType": RIDE_MODULE_METADATA_MEDIA_TYPE,
                "digest": format!("sha256:{meta_hex}"),
                "size": metadata_bytes.len(),
                "annotations": {
                    "org.opencontainers.image.title": "module.json"
                }
            },
            {
                "mediaType": RIDE_ASSETS_LAYER_MEDIA_TYPE,
                "digest": format!("sha256:{assets_hex}"),
                "size": assets_gz.len(),
                "annotations": {
                    "org.opencontainers.image.title": "ui/hello.tar.gz",
                    "dev.ride.assets.prefix": "ui/hello"
                }
            }
        ]
    });
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
    let manifest_hex = sha256_hex(&manifest_bytes);

    let mut blobs = state.blobs.lock().unwrap();
    blobs.insert(format!("sha256:{cfg_hex}"), cfg_bytes);
    blobs.insert(format!("sha256:{wasm_hex}"), wasm);
    blobs.insert(format!("sha256:{meta_hex}"), metadata_bytes);
    blobs.insert(format!("sha256:{assets_hex}"), assets_gz);

    let entry = ManifestEntry {
        media_type: OCI_MANIFEST_MEDIA_TYPE.into(),
        bytes: manifest_bytes,
    };
    let mut manifests = state.manifests.lock().unwrap();
    manifests.insert(format!("{repo}:{tag}"), entry.clone());
    manifests.insert(format!("{repo}@sha256:{manifest_hex}"), entry);

    ModuleRevision {
        manifest_digest: format!("sha256:{manifest_hex}"),
        wasm_digest: format!("sha256:{wasm_hex}"),
        assets_digest: format!("sha256:{assets_hex}"),
    }
}

pub fn publish_candidate_catalog(
    state: &MockState,
    repo: &str,
    tag: &str,
    catalog_json: &serde_json::Value,
) -> String {
    let layer_bytes = serde_json::to_vec(catalog_json).unwrap();
    let layer_hex = sha256_hex(&layer_bytes);
    let empty_cfg = b"{}".to_vec();
    let empty_cfg_hex = sha256_hex(&empty_cfg);

    let manifest = json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST_MEDIA_TYPE,
        "artifactType": ride_kernel::module::RIDE_CANDIDATE_MEDIA_TYPE,
        "config": {
            "mediaType": ride_kernel::module::OCI_EMPTY_CONFIG_MEDIA_TYPE,
            "digest": format!("sha256:{empty_cfg_hex}"),
            "size": empty_cfg.len(),
        },
        "layers": [{
            "mediaType": ride_kernel::module::RIDE_CANDIDATE_MEDIA_TYPE,
            "digest": format!("sha256:{layer_hex}"),
            "size": layer_bytes.len(),
            "annotations": {
                "org.opencontainers.image.title": "candidates.json"
            }
        }]
    });
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
    let manifest_hex = sha256_hex(&manifest_bytes);

    let mut blobs = state.blobs.lock().unwrap();
    blobs.insert(format!("sha256:{empty_cfg_hex}"), empty_cfg);
    blobs.insert(format!("sha256:{layer_hex}"), layer_bytes);

    let entry = ManifestEntry {
        media_type: OCI_MANIFEST_MEDIA_TYPE.into(),
        bytes: manifest_bytes,
    };
    let mut manifests = state.manifests.lock().unwrap();
    manifests.insert(format!("{repo}:{tag}"), entry.clone());
    manifests.insert(format!("{repo}@sha256:{manifest_hex}"), entry);
    format!("sha256:{manifest_hex}")
}

pub fn publish_meta_package(
    state: &MockState,
    repo: &str,
    module_id: &str,
    tag: &str,
    version: &str,
    dependencies: serde_json::Value,
) -> String {
    let metadata = json!({
        "id": module_id,
        "version": version,
        "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
        "packages": dependencies
    });
    let metadata_bytes = serde_json::to_vec(&metadata).unwrap();
    let meta_hex = sha256_hex(&metadata_bytes);
    let wasm_cfg = WasmOciConfig {
        created: None,
        architecture: "wasm".to_string(),
        os: "wasip3".to_string(),
        layer_digests: Vec::new(),
        component: None,
    };
    let cfg_bytes = serde_json::to_vec(&wasm_cfg).unwrap();
    let cfg_hex = sha256_hex(&cfg_bytes);
    let manifest = json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST_MEDIA_TYPE,
        "config": {
            "mediaType": WASM_CONFIG_MEDIA_TYPE,
            "digest": format!("sha256:{cfg_hex}"),
            "size": cfg_bytes.len(),
        },
        "layers": [{
            "mediaType": RIDE_MODULE_METADATA_MEDIA_TYPE,
            "digest": format!("sha256:{meta_hex}"),
            "size": metadata_bytes.len(),
            "annotations": {
                "org.opencontainers.image.title": "module.json"
            }
        }]
    });
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
    let manifest_hex = sha256_hex(&manifest_bytes);

    let mut blobs = state.blobs.lock().unwrap();
    blobs.insert(format!("sha256:{cfg_hex}"), cfg_bytes);
    blobs.insert(format!("sha256:{meta_hex}"), metadata_bytes);

    let entry = ManifestEntry {
        media_type: OCI_MANIFEST_MEDIA_TYPE.into(),
        bytes: manifest_bytes,
    };
    let mut manifests = state.manifests.lock().unwrap();
    manifests.insert(format!("{repo}:{tag}"), entry.clone());
    manifests.insert(format!("{repo}@sha256:{manifest_hex}"), entry);
    format!("sha256:{manifest_hex}")
}
pub async fn start_mock_servers() -> (
    Arc<MockState>,
    String,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    let state = Arc::new(MockState {
        expected_token: "mock-bearer-token-123".into(),
        ..Default::default()
    });

    let cdn_app = Router::new()
        .route("/cdn/{digest}", get(cdn_blob))
        .with_state(state.clone());
    let cdn_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cdn_addr = cdn_listener.local_addr().unwrap();
    *state.cdn_base_url.lock().unwrap() = format!("http://{cdn_addr}");
    let cdn_handle = tokio::spawn(async move {
        let _ = axum::serve(cdn_listener, cdn_app).await;
    });

    let reg_app = Router::new()
        .route("/v2/", get(v2_ping))
        .route("/token", get(issue_token))
        .route("/v2/{*rest}", get(registry_get).head(registry_head))
        .with_state(state.clone());
    let reg_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let reg_addr = reg_listener.local_addr().unwrap();
    let reg_handle = tokio::spawn(async move {
        let _ = axum::serve(reg_listener, reg_app).await;
    });

    (state, reg_addr.to_string(), reg_handle, cdn_handle)
}

async fn v2_ping(State(state): State<Arc<MockState>>, headers: HeaderMap) -> Response {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("127.0.0.1");
    if authorized(&state, &headers) {
        return StatusCode::OK.into_response();
    }
    let challenge = format!(
        "Bearer realm=\"http://{host}/token\",service=\"mock-oci\",scope=\"repository:org/pkg:pull\""
    );
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, challenge)],
    )
        .into_response()
}

async fn issue_token(
    State(state): State<Arc<MockState>>,
    Query(_q): Query<HashMap<String, String>>,
) -> Response {
    axum::Json(json!({ "token": state.expected_token })).into_response()
}

fn authorized(state: &MockState, headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|val| val == format!("Bearer {}", state.expected_token))
}

fn maybe_429(state: &MockState) -> Option<Response> {
    let prev = state.remaining_429s.load(Ordering::SeqCst);
    if prev > 0
        && state
            .remaining_429s
            .compare_exchange(prev, prev - 1, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    {
        return Some((StatusCode::TOO_MANY_REQUESTS, "rate limited").into_response());
    }
    None
}

async fn registry_head(
    State(state): State<Arc<MockState>>,
    Path(rest): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !authorized(&state, &headers) {
        return v2_ping(State(state), headers).await;
    }
    if let Some(resp) = maybe_429(&state) {
        return resp;
    }
    let Some((repo, reference)) = rest.rsplit_once("/manifests/") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    state.manifest_head_hits.fetch_add(1, Ordering::SeqCst);
    let key = if reference.starts_with("sha256:") {
        format!("{repo}@{reference}")
    } else {
        format!("{repo}:{reference}")
    };
    let manifests = state.manifests.lock().unwrap();
    let Some(entry) = manifests.get(&key) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let digest = format!("sha256:{}", sha256_hex(&entry.bytes));
    let mut resp = StatusCode::OK.into_response();
    resp.headers_mut().insert(
        "docker-content-digest",
        HeaderValue::from_str(&digest).unwrap(),
    );
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&entry.media_type).unwrap(),
    );
    resp
}

async fn registry_get(
    State(state): State<Arc<MockState>>,
    Path(rest): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !authorized(&state, &headers) {
        return v2_ping(State(state), headers).await;
    }
    if let Some(resp) = maybe_429(&state) {
        return resp;
    }
    if let Some((repo, reference)) = rest.rsplit_once("/manifests/") {
        state.manifest_get_hits.fetch_add(1, Ordering::SeqCst);
        let key = if reference.starts_with("sha256:") {
            format!("{repo}@{reference}")
        } else {
            format!("{repo}:{reference}")
        };
        let entry = state.manifests.lock().unwrap().get(&key).cloned();
        let Some(entry) = entry else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let digest = format!("sha256:{}", sha256_hex(&entry.bytes));
        return (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, entry.media_type),
                ("docker-content-digest".parse().unwrap(), digest),
            ],
            Bytes::from(entry.bytes),
        )
            .into_response();
    }
    if let Some((_, digest)) = rest.rsplit_once("/blobs/") {
        let exists = state.blobs.lock().unwrap().contains_key(digest);
        if !exists {
            return StatusCode::NOT_FOUND.into_response();
        }
        let cdn_url = format!("{}/cdn/{digest}", state.cdn_base_url.lock().unwrap());
        return (
            StatusCode::TEMPORARY_REDIRECT,
            [(header::LOCATION, cdn_url)],
        )
            .into_response();
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn cdn_blob(
    State(state): State<Arc<MockState>>,
    Path(digest): Path<String>,
    headers: HeaderMap,
) -> Response {
    if headers.contains_key(header::AUTHORIZATION) {
        state.cdn_saw_auth.fetch_add(1, Ordering::SeqCst);
    }
    *state
        .blob_cdn_hits
        .lock()
        .unwrap()
        .entry(digest.clone())
        .or_insert(0) += 1;
    if let Some(tampered) = state.tampered_blobs.lock().unwrap().get(&digest).cloned() {
        return (StatusCode::OK, Bytes::from(tampered)).into_response();
    }
    match state.blobs.lock().unwrap().get(&digest).cloned() {
        Some(bytes) => (StatusCode::OK, Bytes::from(bytes)).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

pub fn new_harness(home: &std::path::Path) -> (Orchestrator, Arc<ModuleLoader>) {
    let paths = RidePaths::new(home);
    let runtime = WasmRuntime::new().unwrap();
    let loader = Arc::new(ModuleLoader::new(LoaderContext::new(
        runtime,
        paths,
        NodeRole::Central,
    )));
    (Orchestrator::new(), loader)
}
