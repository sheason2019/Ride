//! End-to-end lifecycle & `ext_http` test for the real `ride-std-ext-persona`
//! WASM + UI OCI tar bundle: compile/pack -> install -> `client_manifest` /
//! `client_blob` -> `GET` & `PUT /agents/:id/self` over `ride-std::ext::http` ->
//! upgrade -> disable/enable -> uninstall.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use futures::future::BoxFuture;
use ride_kernel::bundle::ModuleLoader;
use ride_kernel::wasm::{Bus, BusModule, ListenerInvocation};
use ride_kernel::{ListenRole, ModuleManifest, NodeRole, Orchestrator, RidePaths, WasmRuntime};
use serde::{Deserialize, Serialize};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn persona_wasm() -> Vec<u8> {
    let root = workspace_root();
    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let artifact = target_dir.join("wasm32-wasip2/release/ride_std_ext_persona.wasm");
    let src_dir = root.join("crates/ride-std-ext/ride-std-ext-persona");
    let sources = [
        src_dir.join("src/lib.rs"),
        src_dir.join("Cargo.toml"),
        src_dir.join("wit/guest.wit"),
        src_dir.join("wit/deps/ratatui.wit"),
    ];
    let stale = match std::fs::metadata(&artifact) {
        Ok(meta) => {
            let built = meta.modified().expect("artifact mtime");
            sources.iter().any(|source| {
                std::fs::metadata(source)
                    .and_then(|m| m.modified())
                    .is_ok_and(|edited| edited > built)
            })
        }
        Err(_) => true,
    };
    if stale {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&root)
            .args([
                "build",
                "--release",
                "-p",
                "ride-std-ext-persona",
                "--target",
                "wasm32-wasip2",
            ])
            .output()
            .expect("cargo build ride-std-ext-persona");
        assert!(
            output.status.success(),
            "ride-std-ext-persona build failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::read(&artifact).expect("ride_std_ext_persona.wasm")
}

#[path = "common/oci_tar.rs"]
#[allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]
mod oci_tar;

use oci_tar::{assets_layer, oci_tar_bytes, read_tar_gz_entries, wasm_layer};

fn persona_bundle_tar(version_override: Option<&str>) -> Vec<u8> {
    let root = workspace_root();
    let pkg_dir = root.join("crates/ride-std-ext/ride-std-ext-persona");
    let version = version_override.unwrap_or("0.1.0");
    let manifest_str = serde_json::json!({
        "id": "local/ride-std-ext-persona",
        "version": version,
        "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
        "wasm": "ride_std_ext_persona.wasm",
        "assets": "ui/persona",
        "permissions": { "dangerous": [] },
        "capabilities": [
            "context.read",
            "ext_http:self",
            "module_rpc:self",
            "module_rpc:ghcr.io/sheason2019/ride-std-client",
            "storage:self",
            "topic:read:ride-std.active-agent",
            "ui.toast"
        ],
        "emits": [
            "ride:kernel/bus@0.4.0",
            "ride:tauri/host@0.2.0",
            "ride:ratatui/host@0.3.0",
            "ride:ratatui/dom@0.3.0",
            "ride-std::agent::api",
            "ride-std::core::ext-state",
            "ride-std::persist::server"
        ],
        "listens": [
            { "channel": "ride-std::ext::instruction", "role": "contributor" },
            { "channel": "ride-std::ext::tool-catalog", "role": "contributor" },
            { "channel": "ride-std::ext::tool-execute", "role": "default" },
            { "channel": "ride-std::ext::http", "role": "default" },
            { "channel": "kernel::ext_http", "role": "default" },
            { "channel": "kernel::module_rpc", "role": "default" }
        ]
    })
    .to_string();
    let entry_js = std::fs::read(pkg_dir.join("ui/entry.js")).expect("persona ui/entry.js");
    let wasm = persona_wasm();

    oci_tar_bytes(
        &manifest_str,
        &[
            wasm_layer("ride_std_ext_persona.wasm", &wasm),
            assets_layer("ui/persona", &[("entry.js", entry_js.as_slice())]),
        ],
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AgentRecord {
    id: String,
    name: String,
    description: Option<String>,
    avatar: Option<String>,
}

#[derive(Default)]
struct StubStore {
    agents: BTreeMap<String, AgentRecord>,
    ext_state: BTreeMap<(String, String), String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
enum StubFieldPatch {
    Clear,
    Set(String),
}

#[derive(Deserialize)]
struct StubGetRequest {
    id: String,
}

#[derive(Deserialize)]
struct StubPutRequest {
    id: String,
    name: Option<String>,
    description: Option<StubFieldPatch>,
    avatar: Option<StubFieldPatch>,
    avatar_data_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
enum StubApiRequest {
    Get(StubGetRequest),
    Put(StubPutRequest),
}

#[derive(Deserialize)]
struct StubExtStateKey {
    agent_id: String,
    namespace: String,
}

#[derive(Deserialize)]
struct StubExtStateWrite {
    agent_id: String,
    namespace: String,
    value_json: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
enum StubExtStateRequest {
    Get(StubExtStateKey),
    Set(StubExtStateWrite),
}

struct AgentApiStub {
    store: Arc<Mutex<StubStore>>,
}

impl BusModule for AgentApiStub {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("agent-api-stub")
            .with_listen("ride-std::agent::api", ListenRole::Default)
    }

    fn deliver(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let store = Arc::clone(&self.store);
        let bytes = bus.chain_request(invocation.chain_id);
        let reply_res = if bytes.is_empty() {
            Err("missing request".to_string())
        } else {
            serde_json::from_slice::<StubApiRequest>(&bytes)
                .map_err(|e| format!("bad api request: {e}"))
        }
        .map(|req| {
            let mut guard = store.lock().unwrap();
            let record = match req {
                StubApiRequest::Get(get) => guard
                    .agents
                    .entry(get.id.clone())
                    .or_insert_with(|| AgentRecord {
                        id: get.id,
                        name: "Default Agent".into(),
                        description: None,
                        avatar: None,
                    })
                    .clone(),
                StubApiRequest::Put(put) => {
                    let entry = guard
                        .agents
                        .entry(put.id.clone())
                        .or_insert_with(|| AgentRecord {
                            id: put.id,
                            name: "Default Agent".into(),
                            description: None,
                            avatar: None,
                        });
                    if let Some(name) = put.name {
                        entry.name = name;
                    }
                    if let Some(patch) = put.description {
                        entry.description = match patch {
                            StubFieldPatch::Clear => None,
                            StubFieldPatch::Set(v) => Some(v),
                        };
                    }
                    if let Some(patch) = put.avatar {
                        entry.avatar = match patch {
                            StubFieldPatch::Clear => None,
                            StubFieldPatch::Set(v) => Some(v),
                        };
                    }
                    if let Some(data_url) = put.avatar_data_url {
                        entry.avatar = Some(data_url);
                    }
                    entry.clone()
                }
            };
            serde_json::json!({
                "Ok": {
                    "View": {
                        "meta": {
                            "id": record.id,
                            "name": record.name,
                            "model": null,
                            "effort": null,
                            "created_at": "2026-01-01T00:00:00Z",
                            "parent_id": null,
                            "description": record.description,
                            "avatar": record.avatar,
                            "media_owner": null,
                            "subagent": false,
                            "cached_spent": {
                                "input_tokens": null,
                                "output_tokens": null,
                                "cache_read_tokens": null,
                                "cache_write_tokens": null
                            },
                            "last_active_at": null
                        },
                        "status": "Idle",
                        "seen_at": "2026-01-01T00:00:00Z",
                        "spent": {
                            "input_tokens": null,
                            "output_tokens": null,
                            "cache_read_tokens": null,
                            "cache_write_tokens": null
                        },
                        "context": null,
                        "window": null,
                        "is_open": false
                    }
                }
            })
        });
        if let Ok(reply) = &reply_res {
            bus.set_chain_response(invocation.chain_id, serde_json::to_vec(reply).unwrap());
        }
        Box::pin(async move { reply_res.map(|_| ()) })
    }
}

struct ExtStateStub {
    store: Arc<Mutex<StubStore>>,
}

impl BusModule for ExtStateStub {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("ext-state-stub")
            .with_listen("ride-std::core::ext-state", ListenRole::Default)
    }

    fn deliver(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let store = Arc::clone(&self.store);
        let bytes = bus.chain_request(invocation.chain_id);
        let reply_res = if bytes.is_empty() {
            Err("missing ext-state request".to_string())
        } else {
            serde_json::from_slice::<StubExtStateRequest>(&bytes)
                .map_err(|e| format!("bad ext-state request: {e}"))
        }
        .map(|req| {
            let mut guard = store.lock().unwrap();
            let value_json = match req {
                StubExtStateRequest::Get(key) => {
                    guard.ext_state.get(&(key.agent_id, key.namespace)).cloned()
                }
                StubExtStateRequest::Set(write) => {
                    guard
                        .ext_state
                        .insert((write.agent_id, write.namespace), write.value_json.clone());
                    Some(write.value_json)
                }
            };
            serde_json::json!({ "value_json": value_json })
        });
        if let Ok(reply) = &reply_res {
            bus.set_chain_response(invocation.chain_id, serde_json::to_vec(reply).unwrap());
        }
        Box::pin(async move { reply_res.map(|_| ()) })
    }
}

async fn settled(bus: &Bus, id: &str) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while bus.is_mounted(id) || bus.lifecycle_busy(id) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {id} to settle"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[derive(Serialize)]
struct ExtHttpRequestWire {
    module: String,
    method: String,
    path: String,
    query: Vec<(String, String)>,
    body: Vec<u8>,
}

#[derive(Deserialize)]
struct ExtHttpResponseWire {
    status: u16,
    content_type: String,
    body: Vec<u8>,
}

async fn call_persona_http(
    bus: &Bus,
    method: &str,
    path: &str,
    body: Vec<u8>,
) -> (u16, serde_json::Value) {
    let req = ExtHttpRequestWire {
        module: "persona".into(),
        method: method.into(),
        path: path.into(),
        query: Vec::new(),
        body,
    };
    let kv = bus
        .deliver(
            "ride-std::ext::http",
            "local",
            serde_json::to_string(&req).unwrap(),
        )
        .await
        .expect("ext::http call succeeds");
    let raw = kv.response.as_deref().expect("response bytes");
    let resp: ExtHttpResponseWire = serde_json::from_slice(raw).expect("valid ExtHttpResponse");
    assert_eq!(resp.content_type, "application/json");
    let json = serde_json::from_slice(&resp.body).expect("json body");
    (resp.status, json)
}

#[tokio::test(flavor = "multi_thread")]
async fn persona_wasm_and_ui_bundle_end_to_end_lifecycle() {
    let home = tempfile::tempdir().expect("temp home");
    let paths = RidePaths::new(home.path().join(".ride"));
    let runtime = WasmRuntime::new().expect("wasm runtime");
    let loader = Arc::new(ModuleLoader::new(ride_kernel::bundle::LoaderContext::new(
        runtime,
        paths.clone(),
        NodeRole::Center,
    )));
    let orch = Orchestrator::new().with_loader(Arc::clone(&loader));
    let bus = orch.bus();

    let store = Arc::new(Mutex::new(StubStore::default()));
    orch.mount_and_start(Arc::new(AgentApiStub {
        store: Arc::clone(&store),
    }))
    .await
    .expect("mount agent stub");
    orch.mount_and_start(Arc::new(ExtStateStub {
        store: Arc::clone(&store),
    }))
    .await
    .expect("mount ext state stub");

    // 1. Install real v0.1.0 persona bundle (WASM config + UI layer).
    let archive_v1 = persona_bundle_tar(None);
    let report = loader
        .install(&bus, &archive_v1, &[])
        .await
        .expect("install persona v1");
    assert!(report.installed);
    assert!(report.enabled);
    assert_eq!(report.version, "0.1.0");

    // 2. Verify peer_manifest exposes assets_sha256, and peer_blob unpacks entry.js.
    let manifest = loader.peer_manifest().expect("peer manifest");
    let entry = manifest
        .modules
        .iter()
        .find(|m| m.id == "local/ride-std-ext-persona")
        .expect("local/ride-std-ext-persona in peer_manifest");
    let assets_sha = entry
        .assets_sha256
        .as_deref()
        .expect("assets_sha256 present");

    let blob = loader
        .peer_blob(assets_sha)
        .expect("peer_blob succeeds")
        .expect("assets blob exists");
    let entries = read_tar_gz_entries(&blob);
    let unpacked_entry = String::from_utf8(
        entries
            .iter()
            .find(|(name, _)| name == "entry.js")
            .expect("entry.js in ui blob")
            .1
            .clone(),
    )
    .unwrap();
    let source_entry = std::fs::read_to_string(
        workspace_root().join("crates/ride-std-ext/ride-std-ext-persona/ui/entry.js"),
    )
    .unwrap();
    assert_eq!(unpacked_entry, source_entry);

    // 3. Round-trip GET -> PUT -> GET over real WASM `ride-std::ext::http`.
    let (status, initial) = call_persona_http(&bus, "GET", "/agents/agent-e2e/self", vec![]).await;
    assert_eq!(status, 200);
    assert_eq!(initial["agent_id"], "agent-e2e");
    assert_eq!(initial["name"], "Default Agent");
    assert!(initial["persona"].is_null());

    let update_payload = serde_json::json!({
        "name": "Iris",
        "description": "Systems Architect",
        "text": "Be concise, verify invariants, avoid fluff.",
        "avatar_data_url": "data:image/png;base64,AAAA"
    });
    let (status, updated) = call_persona_http(
        &bus,
        "PUT",
        "/agents/agent-e2e/self",
        serde_json::to_vec(&update_payload).unwrap(),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(updated["name"], "Iris");
    assert_eq!(updated["description"], "Systems Architect");
    assert_eq!(updated["avatar"], "data:image/png;base64,AAAA");
    assert_eq!(
        updated["persona"]["text"],
        "Be concise, verify invariants, avoid fluff."
    );

    let (status, fetched) = call_persona_http(&bus, "GET", "/agents/agent-e2e/self", vec![]).await;
    assert_eq!(status, 200);
    assert_eq!(fetched["name"], "Iris");
    assert_eq!(
        fetched["persona"]["text"],
        "Be concise, verify invariants, avoid fluff."
    );

    // 4. Upgrade to v0.2.0 and confirm persona data & ext::http stay intact.
    let archive_v2 = persona_bundle_tar(Some("0.2.0"));
    let report_v2 = loader
        .install(&bus, &archive_v2, &[])
        .await
        .expect("upgrade persona to 0.2.0");
    assert!(report_v2.enabled);
    assert_eq!(report_v2.version, "0.2.0");
    let manifest_v2 = loader.peer_manifest().expect("peer manifest v2");
    assert_eq!(manifest_v2.modules[0].manifest.version, "0.2.0");

    let (status, after_upgrade) =
        call_persona_http(&bus, "GET", "/agents/agent-e2e/self", vec![]).await;
    assert_eq!(status, 200);
    assert_eq!(after_upgrade["name"], "Iris");

    // 5. Disable -> re-enable -> uninstall lifecycle.
    let disabled = loader
        .set_enabled(&bus, "local/ride-std-ext-persona", false, &[])
        .await
        .expect("disable persona");
    assert!(!disabled.enabled);
    settled(&bus, "local/ride-std-ext-persona").await;
    assert!(loader.peer_manifest().unwrap().modules.is_empty());

    let reenabled = loader
        .set_enabled(&bus, "local/ride-std-ext-persona", true, &[])
        .await
        .expect("re-enable persona");
    assert!(reenabled.enabled);
    let (status, after_reenable) =
        call_persona_http(&bus, "GET", "/agents/agent-e2e/self", vec![]).await;
    assert_eq!(status, 200);
    assert_eq!(after_reenable["name"], "Iris");

    loader
        .remove(&bus, "local/ride-std-ext-persona", true)
        .await
        .expect("uninstall persona");
    settled(&bus, "local/ride-std-ext-persona").await;
    assert!(loader.list().unwrap().is_empty());
    assert!(loader.peer_manifest().unwrap().modules.is_empty());
    let sk = ride_kernel::bundle::storage_key("local/ride-std-ext-persona");
    let pkg_dir = paths.root().join(format!("modules/{sk}"));
    assert!(!pkg_dir.join("code").exists());
    assert!(!pkg_dir.join("state.json").exists());
    assert!(!paths.module_sandbox("local/ride-std-ext-persona").exists());
}
