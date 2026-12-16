use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine as _;
use ed25519_dalek::{Signer as _, SigningKey};
use flate2::Compression;
use flate2::write::GzEncoder;
use ride_kernel::bundle::oci_verify::RideBundleSignature;
use ride_kernel::bundle::{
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

pub struct BundleRevision {
    pub manifest_digest: String,
    pub wasm_digest: String,
    pub assets_digest: String,
}

fn fixture_wasm() -> Vec<u8> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello-bundle");
    let artifact = dir.join("target/wasm32-wasip2/release/hello_bundle.wasm");
    if !artifact.is_file() {
        let out = std::process::Command::new(env!("CARGO"))
            .current_dir(&dir)
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip2"])
            .output()
            .expect("cargo runs for hello-bundle");
        assert!(out.status.success());
    }
    std::fs::read(&artifact).expect("read hello_bundle.wasm")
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
) -> BundleRevision {
    let wasm = fixture_wasm();
    let assets_gz = build_assets_tar_gz(ui_js);
    let metadata = json!({
        "id": module_id,
        "version": version,
        "protocol": protocol,
        "permissions": { "dangerous": ["host_fs"] },
        "wasm": "hello.wasm",
        "assets": "ui/hello",
        "emits": ["local/hello-bundle#proof"],
        "listens": [
            { "channel": "local/hello-bundle#hello", "role": "default" },
            { "channel": "local/hello-bundle#proof", "role": "default" }
        ]
    });
    let metadata_bytes = serde_json::to_vec(&metadata).unwrap();
    let wasm_hex = sha256_hex(&wasm);
    let meta_hex = sha256_hex(&metadata_bytes);
    let assets_hex = sha256_hex(&assets_gz);

    let wasm_cfg = WasmOciConfig {
        created: None,
        architecture: "wasm".to_string(),
        os: "wasip2".to_string(),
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

    BundleRevision {
        manifest_digest: format!("sha256:{manifest_hex}"),
        wasm_digest: format!("sha256:{wasm_hex}"),
        assets_digest: format!("sha256:{assets_hex}"),
    }
}

pub fn attach_signature_tag_fallback(
    state: &MockState,
    repo: &str,
    subject_digest: &str,
    signing_key: &SigningKey,
    key_id: &str,
) {
    let sig = signing_key.sign(subject_digest.as_bytes());
    let payload = RideBundleSignature {
        subject_digest: subject_digest.to_string(),
        key_id: key_id.to_string(),
        signature: base64::engine::general_purpose::STANDARD.encode(sig.to_bytes()),
    };
    let sig_bytes = serde_json::to_vec(&payload).unwrap();
    let sig_hex = sha256_hex(&sig_bytes);
    let empty_cfg = b"{}".to_vec();
    let empty_cfg_hex = sha256_hex(&empty_cfg);

    let ref_manifest = json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "artifactType": "application/vnd.ride.signature.v1+json",
        "config": {
            "mediaType": "application/vnd.oci.empty.v1+json",
            "digest": format!("sha256:{empty_cfg_hex}"),
            "size": empty_cfg.len()
        },
        "layers": [{
            "mediaType": "application/vnd.ride.signature.v1+json",
            "digest": format!("sha256:{sig_hex}"),
            "size": sig_bytes.len()
        }],
        "subject": {
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "digest": subject_digest,
            "size": 0
        }
    });
    let ref_bytes = serde_json::to_vec(&ref_manifest).unwrap();
    let ref_hex = sha256_hex(&ref_bytes);

    let index = json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.index.v1+json",
        "manifests": [{
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "digest": format!("sha256:{ref_hex}"),
            "size": ref_bytes.len(),
            "artifactType": "application/vnd.ride.signature.v1+json"
        }]
    });
    let index_bytes = serde_json::to_vec(&index).unwrap();
    let fallback_tag = subject_digest.replace(':', "-");

    state
        .blobs
        .lock()
        .unwrap()
        .insert(format!("sha256:{empty_cfg_hex}"), empty_cfg);
    state
        .blobs
        .lock()
        .unwrap()
        .insert(format!("sha256:{sig_hex}"), sig_bytes);

    let mut manifests = state.manifests.lock().unwrap();
    manifests.insert(
        format!("{repo}@sha256:{ref_hex}"),
        ManifestEntry {
            media_type: "application/vnd.oci.image.manifest.v1+json".into(),
            bytes: ref_bytes,
        },
    );
    manifests.insert(
        format!("{repo}:{fallback_tag}"),
        ManifestEntry {
            media_type: "application/vnd.oci.image.index.v1+json".into(),
            bytes: index_bytes,
        },
    );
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
    if rest.contains("/referrers/") {
        return StatusCode::NOT_FOUND.into_response();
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
        NodeRole::Center,
    )));
    (Orchestrator::new(), loader)
}
