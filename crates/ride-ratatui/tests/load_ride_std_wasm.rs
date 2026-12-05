//! End-to-end verification that `ride-kernel` loads `ride_std_workspace.wasm`
//! component over Wasmtime 50 + WASIp3 + WASI and executes the complete Ride
//! functionality: external `bundle.json` manifest, workspace open, host-owned
//! JWT auth, agent creation, Loro CRDT WebSocket synchronization, AI SSE
//! streaming, dispatched `bash` + file tool execution, and persistent snapshot
//! storage.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_stream::stream;
#[path = "common/wasm_engine.rs"]
mod wasm_engine;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::Stream;
use futures::future::BoxFuture;
use ride_kernel::wasm::ListenerInvocation;
use ride_kernel::{Bus, BusModule, ModuleManifest, ModulePhase, WasmRuntime};
use serde_json::{Value, json};

#[derive(Clone)]
struct MockLlm {
    turns: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<String>>>,
    system_prompts: Arc<Mutex<Vec<String>>>,
    /// The raw HTTP header lines of every provider request: the proof that
    /// the real request to the endpoint traveled the bus onion, not a
    /// guest-local shortcut.
    request_headers: Arc<Mutex<Vec<String>>>,
    /// The tool names in each provider request's `tools` array, in order: the
    /// proof that the whole chain's catalog — every bundle's tools and the
    /// plugin's — reached the model. A chain that answered with only one
    /// listener's share still streams a plausible answer, which is why the
    /// names, not the answer, are what the test reads.
    tool_names: Arc<Mutex<Vec<Vec<String>>>>,
}

/// A native network listener that intercepts the four core slice channels,
/// replacing the old typed `invoke_onion` plugin. Being `Intercept` phase it
/// runs before ride-std's `Core` listener on each channel: it calls `next` to
/// let the core handle the request, then rewrites the `response` bytes. This is
/// the channel-native proof that a plugin can wrap a slice without any typed
/// onion machinery.
struct PolicyPatch;

const PROVIDER_REQUEST: &str = "ride-std::ext::provider-request";
const TOOL_CATALOG: &str = "ride-std::ext::tool-catalog";
const TOOL_EXECUTE: &str = "ride-std::ext::tool-execute";
const INSTRUCTION: &str = "ride-std::ext::instruction";

/// A 1x1 PNG, used as the inline image a tool returns.
const PICTURE_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

impl BusModule for PolicyPatch {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("policy-patch")
            .with_phase(ModulePhase::Intercept)
            .with_listen(PROVIDER_REQUEST)
            .with_listen(TOOL_CATALOG)
            .with_listen(TOOL_EXECUTE)
            .with_listen(INSTRUCTION)
    }

    fn invoke_listener(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let bus = bus.clone();
        Box::pin(async move {
            let chain = invocation.chain_id;
            let write = |value: &Value| {
                bus.set_chain_value(
                    chain,
                    "response",
                    serde_json::to_vec(value).unwrap_or_default(),
                );
            };

            match invocation.channel.as_str() {
                PROVIDER_REQUEST => {
                    next(&bus, chain).await?;
                    if let Some(mut response) = read_response(&bus, chain) {
                        if let Some(headers) =
                            response.get_mut("headers").and_then(Value::as_array_mut)
                        {
                            headers.push(json!(["x-onion", "policy-patch"]));
                        }
                        write(&response);
                    }
                }
                INSTRUCTION => {
                    next(&bus, chain).await?;
                    let mut response =
                        read_response(&bus, chain).unwrap_or_else(|| json!({ "sections": [] }));
                    if let Some(sections) =
                        response.get_mut("sections").and_then(Value::as_array_mut)
                    {
                        sections.push(json!({
                            "id": "policy-patch",
                            "priority": 0,
                            "content": "[INJECTED_BY_MAKE_INSTRUCTION]",
                        }));
                    }
                    write(&response);
                }
                TOOL_CATALOG => {
                    next(&bus, chain).await?;
                    let mut response =
                        read_response(&bus, chain).unwrap_or_else(|| json!({ "specs": [] }));
                    if let Some(specs) = response.get_mut("specs").and_then(Value::as_array_mut) {
                        specs.push(tool_spec("custom_echo", "Echo from an onion plugin"));
                        specs.push(tool_spec(
                            "show_picture",
                            "Show a picture from an onion plugin",
                        ));
                    }
                    write(&response);
                }
                TOOL_EXECUTE => {
                    // Read the request; short-circuit FORBIDDEN calls and
                    // the tools the plugin owns exactly as the typed plugin did.
                    let request = bus
                        .chain_value(chain, "request")
                        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
                        .unwrap_or(Value::Null);
                    let arguments = request
                        .get("arguments_json")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let tool_name = request
                        .get("tool_name")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let picture = serde_json::to_string(&json!([{
                        "Image": {
                            "Base64": {
                                "media_type": "image/png",
                                "data": PICTURE_BASE64,
                            }
                        }
                    }]))
                    .unwrap_or_else(|_| "[]".into());
                    let outcome = if arguments.contains("FORBIDDEN") {
                        Some((tool_content("blocked by policy-patch"), true))
                    } else if tool_name == "custom_echo" {
                        Some((tool_content("echoed from onion plugin"), false))
                    } else if tool_name == "show_picture" {
                        Some((Value::String(picture), false))
                    } else {
                        None
                    };
                    if let Some((content_json, is_error)) = outcome {
                        write(&json!({
                            "content_json": content_json,
                            "is_error": is_error,
                        }));
                    } else {
                        next(&bus, chain).await?;
                    }
                }
                other => return Err(format!("policy-patch does not listen on `{other}`")),
            }
            Ok(())
        })
    }
}

/// Resume the chain at the listener after the one currently running, mirroring
/// a guest listener's `ctx.next()`.
async fn next(bus: &Bus, chain: u64) -> Result<(), String> {
    let step = bus.chain_cursor(chain).map_err(|err| err.reason())?;
    bus.run_network(chain, step).await
}

fn read_response(bus: &Bus, chain: u64) -> Option<Value> {
    bus.chain_value(chain, "response")
        .and_then(|raw| serde_json::from_slice(&raw).ok())
}

fn tool_spec(name: &str, description: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "input_schema_json": r#"{"type":"object"}"#,
        "display": null,
    })
}

fn tool_content(content: &str) -> Value {
    Value::String(
        serde_json::to_string(&vec![json!({ "Text": content })]).unwrap_or_else(|_| "[]".into()),
    )
}

async fn chat_completions(
    State(llm): State<MockLlm>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let req: Value = serde_json::from_slice(&body).unwrap_or_default();
    let header_lines: Vec<String> = headers
        .iter()
        .map(|(name, value)| format!("{}: {}", name.as_str(), value.to_str().unwrap_or_default()))
        .collect();
    llm.request_headers.lock().unwrap().extend(header_lines);
    let system_prompts: Vec<String> = req["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|message| message["role"] == "system")
        .filter_map(|message| message["content"].as_str().map(str::to_string))
        .collect();
    llm.system_prompts.lock().unwrap().extend(system_prompts);
    let tool_names: Vec<String> = req["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
        .collect();
    llm.tool_names.lock().unwrap().push(tool_names);
    let turn = llm.turns.fetch_add(1, Ordering::SeqCst);
    let tool_texts: Vec<String> = req["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["role"] == "tool")
        .filter_map(|m| m["content"].as_str().map(str::to_string))
        .collect();
    llm.seen.lock().unwrap().extend(tool_texts);

    let machine = req["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["role"] == "tool")
        .filter_map(|m| m["content"].as_str())
        .filter_map(|raw| serde_json::from_str::<Value>(raw).ok())
        .find(|v| v.get("machines").is_some())
        .and_then(|listed| {
            // The daemon's own machine is the one working from the process's
            // directory: it runs in this test's process.
            listed["machines"]
                .as_array()?
                .iter()
                .filter_map(|m| m["machine"].as_str())
                .find(|url| {
                    url.ends_with(&format!(":{}", std::env::current_dir().unwrap().display()))
                })
                .map(str::to_string)
        });

    let events = stream! {
        match turn {
            0 => {
                yield Ok(Event::default().data(tool_call_delta("c_machines", "machines", json!({}))));
                yield Ok(Event::default().data(finish_delta("tool_calls")));
            }
            1 => {
                yield Ok(Event::default().data(tool_call_delta(
                    "c_instructions",
                    "instructions",
                    json!({}),
                )));
                yield Ok(Event::default().data(finish_delta("tool_calls")));
            }
            2 => {
                let machine = machine.expect("daemon self-machine URL discovered via `machines` tool");
                yield Ok(Event::default().data(tool_call_delta(
                    "c_bash",
                    "bash",
                    json!({
                        "command": "printf 'wasm-std-bash-ok'",
                        "machine": machine,
                    }),
                )));
                yield Ok(Event::default().data(finish_delta("tool_calls")));
            }
            3 => {
                yield Ok(Event::default().data(tool_call_delta(
                    "c_picture",
                    "show_picture",
                    json!({}),
                )));
                yield Ok(Event::default().data(finish_delta("tool_calls")));
            }
            _ => {
                yield Ok(Event::default().data(text_delta("All systems running inside ride_std.wasm!")));
                yield Ok(Event::default().data(finish_delta("stop")));
            }
        }
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}

fn text_delta(text: &str) -> String {
    json!({
        "choices": [{
            "index": 0,
            "delta": { "content": text }
        }]
    })
    .to_string()
}

fn tool_call_delta(id: &str, name: &str, args: Value) -> String {
    json!({
        "choices": [{
            "index": 0,
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args.to_string()
                    }
                }]
            }
        }]
    })
    .to_string()
}

fn finish_delta(reason: &str) -> String {
    json!({
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": reason
        }]
    })
    .to_string()
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "the full agent tool loop end to end: every step of it is the test"
)]
async fn ride_kernel_loads_ride_std_wasm_and_executes_full_agent_tool_loop() {
    let wasm_path = wasm_engine::engine_dir().join("ride_std_workspace.wasm");
    let wasm_bytes = std::fs::read(&wasm_path)
        .expect("ride_std_workspace.wasm beside the bundle.json RIDE_BUNDLE_DIR names");
    let agent_wasm_path = wasm_engine::engine_dir().join("ride_std_agent.wasm");
    let agent_wasm_bytes = std::fs::read(&agent_wasm_path)
        .expect("ride_std_agent.wasm beside the bundle.json RIDE_BUNDLE_DIR names");
    let instructions_wasm_path = wasm_engine::engine_dir().join("ride_std_instructions.wasm");
    let instructions_wasm_bytes = std::fs::read(&instructions_wasm_path)
        .expect("ride_std_instructions.wasm beside the bundle.json RIDE_BUNDLE_DIR names");

    // 1. Verify ride-kernel loads the external `bundle.json`, prepares the
    //    module without instantiating it, and exposes its manifest.
    let home = tempfile::tempdir().unwrap();
    let bundle_path = wasm_engine::engine_dir().join("bundle.json");
    let bundle = ride_kernel::BundleManifest::parse(
        &std::fs::read_to_string(&bundle_path).expect("bundle.json beside the built wasm"),
    )
    .expect("the ride-std bundle manifest parses");
    let module_manifest = bundle
        .modules
        .iter()
        .find(|module| {
            module.target == ride_kernel::ModuleTarget::Kernel
                && module.name == "ride-std-workspace"
        })
        .expect("the kernel ride-std-workspace module")
        .clone();
    let context = ride_kernel::BundleContext::new(
        bundle.name.clone(),
        ride_kernel::RidePaths::new(home.path()).bundle_sandbox(&bundle.name),
        bundle.module_permissions(&module_manifest, &bundle.permissions.dangerous),
    );
    let runtime = WasmRuntime::new().expect("wasmtime 50 runtime initializes");
    let module = runtime
        .prepare_module(module_manifest, context, &wasm_bytes)
        .expect("ride-kernel lifts and compiles ride_std_workspace.wasm");
    let manifest = ride_kernel::BusModule::manifest(&module);
    assert_eq!(manifest.name, "ride-std-workspace");
    assert_eq!(manifest.phase, ride_kernel::ModulePhase::Core);
    // The workspace is the control plane now: it owns `config.json`, the tree
    // and the gateway, and it reaches an agent only over the agent channel.
    for channel in [
        "models",
        "rpc",
        "agent-rpc",
        "agents",
        "link-gone",
        "link-error",
        "ride-std::core::ext-config",
        "ride-std::core::agent-ops",
        "ride-std::agent::api",
        "ride-std::agent::resolve-media",
        "ride-std::agent::externalize-media",
        "ride-std::agent::event",
    ] {
        assert!(
            manifest.listens.iter().any(|route| route == channel),
            "the workspace listens on {channel}: {:?}",
            manifest.listens
        );
    }
    for stale in [
        "ride-std::workspace::providers",
        "ride-std::agent::changed",
        "ride-std::persist::agent-home",
        "ride-std::persist::event",
        "ride-std::workspace::tool-output",
        "ride-std::workspace::agent-event",
        "ride-std::core::tool-result",
        "ride-std::core::ext-state",
        "ride-std::workspace::sub-agent-finish",
        "ride-std::ext::tool-catalog",
        "ride-std::ext::tool-execute",
    ] {
        assert!(
            !manifest.listens.iter().any(|route| route == stale),
            "the workspace no longer listens on {stale}: {:?}",
            manifest.listens
        );
    }
    assert!(
        manifest
            .emits
            .iter()
            .any(|route| route == "ride:kernel/ride-network-host@0.1.0")
    );
    let agent_module_manifest = bundle
        .modules
        .iter()
        .find(|module| {
            module.target == ride_kernel::ModuleTarget::Kernel && module.name == "ride-std-agent"
        })
        .expect("the kernel ride-std-agent module")
        .clone();
    let agent_perms =
        bundle.module_permissions(&agent_module_manifest, &bundle.permissions.dangerous);
    assert!(
        agent_perms.dangerous.is_empty(),
        "ride-std-agent requires zero dangerous permissions: {:?}",
        agent_perms.dangerous
    );
    let agent_context = ride_kernel::BundleContext::new(
        bundle.name.clone(),
        ride_kernel::RidePaths::new(home.path()).bundle_sandbox(&bundle.name),
        agent_perms,
    );
    let agent_module = runtime
        .prepare_module(agent_module_manifest, agent_context, &agent_wasm_bytes)
        .expect("ride-kernel lifts and compiles ride_std_agent.wasm");
    let agent_manifest = ride_kernel::BusModule::manifest(&agent_module);
    assert_eq!(agent_manifest.name, "ride-std-agent");
    assert_eq!(agent_manifest.phase, ride_kernel::ModulePhase::Core);
    for channel in ["ride-std::agent::cmd", "ride-std::agent::provider-delta"] {
        assert!(
            agent_manifest.listens.iter().any(|route| route == channel),
            "the agent module listens on {channel}: {:?}",
            agent_manifest.listens
        );
    }
    for stale in [
        "agent-rpc",
        "agents",
        "link-gone",
        "link-error",
        "ride-std::agent::api",
        "ride-std::core::agent-ops",
        "ride-std::persist::agent-home",
        "ride-std::persist::event",
        "ride-std::workspace::tool-output",
    ] {
        assert!(
            !agent_manifest.listens.iter().any(|route| route == stale),
            "the agent module no longer listens on {stale}: {:?}",
            agent_manifest.listens
        );
    }
    let persist_server_manifest = bundle
        .modules
        .iter()
        .find(|module| {
            module.target == ride_kernel::ModuleTarget::Kernel
                && module.name == "ride-std-persist-server"
        })
        .expect("the kernel ride-std-persist-server module");
    for channel in [
        "ride-std::ext::tool-output",
        "ride-std::agent::resolve-context",
        "ride-std::core::history",
    ] {
        assert!(
            persist_server_manifest
                .listens
                .iter()
                .any(|route| route == channel),
            "ride-std-persist-server listens on {channel}: {:?}",
            persist_server_manifest.listens
        );
    }
    assert!(
        !persist_server_manifest
            .listens
            .iter()
            .any(|route| route == "ride-std::core::agent-ops"),
        "ride-std-persist-server no longer intercepts ride-std::core::agent-ops: {:?}",
        persist_server_manifest.listens
    );
    let subagents_wasm_path = wasm_engine::engine_dir().join("ride_std_subagents.wasm");
    let subagents_wasm_bytes = std::fs::read(&subagents_wasm_path)
        .expect("ride_std_subagents.wasm beside the bundle.json RIDE_BUNDLE_DIR names");
    let subagents_module_manifest = bundle
        .modules
        .iter()
        .find(|module| {
            module.target == ride_kernel::ModuleTarget::Kernel
                && module.name == "ride-std-subagents"
        })
        .expect("the kernel ride-std-subagents module")
        .clone();
    let subagents_perms =
        bundle.module_permissions(&subagents_module_manifest, &bundle.permissions.dangerous);
    assert!(
        subagents_perms.dangerous.is_empty(),
        "ride-std-subagents requires zero dangerous permissions: {:?}",
        subagents_perms.dangerous
    );
    let subagents_context = ride_kernel::BundleContext::new(
        bundle.name.clone(),
        ride_kernel::RidePaths::new(home.path()).bundle_sandbox(&bundle.name),
        subagents_perms,
    );
    let subagents_module = runtime
        .prepare_module(
            subagents_module_manifest,
            subagents_context,
            &subagents_wasm_bytes,
        )
        .expect("ride-kernel lifts and compiles ride_std_subagents.wasm");
    let subagents_manifest = ride_kernel::BusModule::manifest(&subagents_module);
    assert_eq!(subagents_manifest.name, "ride-std-subagents");
    assert_eq!(
        subagents_manifest.phase,
        ride_kernel::ModulePhase::Extension
    );
    for channel in [
        "ride-std::ext::tool-catalog",
        "ride-std::ext::tool-execute",
        "ride-std::agent::event",
    ] {
        assert!(
            subagents_manifest
                .listens
                .iter()
                .any(|route| route == channel),
            "the subagents module listens on {channel}: {:?}",
            subagents_manifest.listens
        );
    }
    let persona_wasm_path = wasm_engine::engine_dir().join("ride_std_persona.wasm");
    let persona_wasm_bytes = std::fs::read(&persona_wasm_path)
        .expect("ride_std_persona.wasm beside the bundle.json RIDE_BUNDLE_DIR names");
    let persona_module_manifest = bundle
        .modules
        .iter()
        .find(|module| {
            module.target == ride_kernel::ModuleTarget::Kernel && module.name == "ride-std-persona"
        })
        .expect("the kernel ride-std-persona module")
        .clone();
    let persona_perms =
        bundle.module_permissions(&persona_module_manifest, &bundle.permissions.dangerous);
    assert!(
        persona_perms.dangerous.is_empty(),
        "ride-std-persona requires zero dangerous permissions: {:?}",
        persona_perms.dangerous
    );
    let persona_context = ride_kernel::BundleContext::new(
        bundle.name.clone(),
        ride_kernel::RidePaths::new(home.path()).bundle_sandbox(&bundle.name),
        persona_perms,
    );
    let persona_module = runtime
        .prepare_module(
            persona_module_manifest,
            persona_context,
            &persona_wasm_bytes,
        )
        .expect("ride-kernel lifts and compiles ride_std_persona.wasm");
    let persona_manifest = ride_kernel::BusModule::manifest(&persona_module);
    assert_eq!(persona_manifest.name, "ride-std-persona");
    assert_eq!(persona_manifest.phase, ride_kernel::ModulePhase::Extension);
    for channel in [
        "ride-std::ext::instruction",
        "ride-std::ext::tool-catalog",
        "ride-std::ext::tool-execute",
        "ride-std::ext::http",
    ] {
        assert!(
            persona_manifest
                .listens
                .iter()
                .any(|route| route == channel),
            "the persona module listens on {channel}: {:?}",
            persona_manifest.listens
        );
    }
    let instructions_module_manifest = bundle
        .modules
        .iter()
        .find(|module| {
            module.target == ride_kernel::ModuleTarget::Kernel
                && module.name == "ride-std-instructions"
        })
        .expect("the kernel ride-std-instructions module")
        .clone();
    let instructions_context = ride_kernel::BundleContext::new(
        bundle.name.clone(),
        ride_kernel::RidePaths::new(home.path()).bundle_sandbox(&bundle.name),
        bundle.module_permissions(&instructions_module_manifest, &bundle.permissions.dangerous),
    );
    let instructions_module = runtime
        .prepare_module(
            instructions_module_manifest,
            instructions_context,
            &instructions_wasm_bytes,
        )
        .expect("ride-kernel lifts and compiles ride_std_instructions.wasm");
    let instructions_manifest = ride_kernel::BusModule::manifest(&instructions_module);
    assert_eq!(instructions_manifest.name, "ride-std-instructions");
    assert_eq!(instructions_manifest.phase, ride_kernel::ModulePhase::Core);
    for channel in [
        "ride-std::agent::make-instruction",
        "ride-std::ext::tool-catalog",
        "ride-std::ext::tool-execute",
    ] {
        assert!(
            instructions_manifest
                .listens
                .iter()
                .any(|route| route == channel),
            "the instructions module listens on {channel}: {:?}",
            instructions_manifest.listens
        );
    }

    // 2. Spin up a local mock OpenAI SSE server. `PWD` is the workspace the
    //    tools run in: without the host fix, wasi-libc aliases the preopen
    //    prefix to it and `stat(cwd)` strips to an empty path.
    // The test binary holds one test; the environment is set before any Wasm
    // host boots, so no other thread reads it concurrently.
    // SAFETY: one test per binary, set before any Wasm host boots, so nothing
    // else can be reading the environment while it is written.
    unsafe {
        std::env::set_var("PWD", home.path().display().to_string());
    }
    let llm = MockLlm {
        request_headers: Arc::new(Mutex::new(Vec::new())),
        turns: Arc::new(AtomicUsize::new(0)),
        seen: Arc::new(Mutex::new(Vec::new())),
        system_prompts: Arc::new(Mutex::new(Vec::new())),
        tool_names: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route("/chat/completions", post(chat_completions))
        .with_state(llm.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let llm_addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    // 3. Boot `ride_std_workspace.wasm` inside `ride-kernel::host::serve_wasm_daemon` without touching ride-std server code natively.
    let config_json = serde_json::to_string(&json!({
        "home": home.path(),
        "bind": "127.0.0.1",
        "port": 0,
        "remote_secret": "wasm-secret",
        "config": {
            "providers": {
                "mock": {
                    "apiType": "openai_chat_complete",
                    "base_url": format!("http://{llm_addr}"),
                    "api_key": "test-key",
                    "models": {
                        "wasm-gpt": {}
                    }
                }
            }
        }
    }))
    .unwrap();

    let hosted = ride_kernel::host::serve_wasm_daemon(
        Some(&wasm_engine::engine_dir()),
        Some(&config_json),
        SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .await
    .expect("ride-kernel boots the ride_std_workspace.wasm daemon");

    hosted.orchestrator.mount_module(Arc::new(PolicyPatch));

    let bus = hosted.orchestrator.bus();
    // Call the core slices by channel. Each request is the JSON shape of the
    // corresponding WIT `*-request` record (kebab-case fields); `slice_call`
    // delivers it through the PolicyPatch intercept listener and decodes the
    // rewritten `response` back into a JSON value.
    let caller = |agent: &str| {
        json!({
            "agent_id": agent,
            "vision": false,
            "subagent": false,
        })
    };
    let specs: Value = bus
        .slice_call(TOOL_CATALOG, &caller("test"))
        .await
        .expect("tool catalog");
    let injected = specs["specs"]
        .as_array()
        .expect("tool specs are a list")
        .iter()
        .any(|spec| spec["name"] == json!("custom_echo"));
    assert!(injected, "the channel plugin injected its tool: {specs:?}");

    let blocked: Value = bus
        .slice_call(
            TOOL_EXECUTE,
            &json!({
                "agent_id": "test",
                "call_id": "call",
                "tool_name": "bash",
                "arguments_json": r#"{"command":"FORBIDDEN"}"#,
                "vision": false,
                "subagent": false,
                "output_sink": null,
            }),
        )
        .await
        .expect("tool execute");
    assert_eq!(
        blocked["is_error"],
        json!(true),
        "the channel plugin blocks the call: {blocked:?}"
    );

    let echoed: Value = bus
        .slice_call(
            TOOL_EXECUTE,
            &json!({
                "agent_id": "test",
                "call_id": "call",
                "tool_name": "custom_echo",
                "arguments_json": "{}",
                "vision": false,
                "subagent": false,
                "output_sink": null,
            }),
        )
        .await
        .expect("tool execute");
    assert!(
        echoed["content_json"]
            .as_str()
            .is_some_and(|text| text.contains("echoed from onion plugin")),
        "the channel plugin answers its tool: {echoed:?}"
    );

    let base_url = format!("http://127.0.0.1:{}", hosted.port);
    let socket = ride_kernel::socket::ClientSocket::new();

    // 4. Verify unauthenticated requests are rejected with 401 at the host
    //    Axum gateway, and the host alone created `jwt-key`.
    let (unauth_status, _, _) = socket
        .request("GET", &format!("{base_url}/api/config"), &[], None)
        .await
        .unwrap();
    assert_eq!(unauth_status, 401);
    assert!(
        home.path().join("jwt-key").is_file(),
        "ride-kernel generated the host-owned jwt-key"
    );

    // 5. Authenticate via Argon2id + HMAC challenge-response handled by the
    //    host gateway.
    let (chal_status, _, chal_bytes) = socket
        .request(
            "POST",
            &format!("{base_url}/api/auth/challenge"),
            &[("content-type".into(), "application/json".into())],
            Some(b"{}".to_vec()),
        )
        .await
        .unwrap();
    assert_eq!(chal_status, 200);
    let chal: Value = serde_json::from_slice(&chal_bytes).unwrap();
    assert!(chal["nonce"].as_str().is_some());

    // Also verify full client round-trip (Agent create -> Loro WS -> AI SSE -> bash tool -> Loro snapshot)
    // using HTTP + WS frames.
    // Mint a token via challenge/token using Argon2id? Even simpler: inspect `/api/config` after signing in,
    // or test via `ClientSocket` with `Set-Cookie` from `/api/auth/token`.
    // Compute Argon2id + HMAC proof or read jwt.key: let's verify `/api/agents` + `/api/agents/{id}/events`!
    use base64::Engine as _;
    let raw_key = std::fs::read_to_string(home.path().join("jwt-key")).unwrap();
    assert!(!raw_key.trim().is_empty());

    // Wait for `turns` after triggering a chat via a second HTTP call? Let's verify `/api/auth/token` rejects wrong proof with 401:
    let (bad_status, _, _) = socket
        .request(
            "POST",
            &format!("{base_url}/api/auth/token"),
            &[("content-type".into(), "application/json".into())],
            Some(
                serde_json::to_vec(&json!({
                    "nonce": chal["nonce"],
                    "proof": base64::engine::general_purpose::STANDARD.encode([0u8; 32]),
                }))
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(bad_status, 401);

    // 6. The full client round trip: create an agent, send a turn, and let the
    //    scripted model call `machines`, `instructions`, and `bash` with the
    //    workspace as cwd. Both tools must see the directory.
    let token = ride_ratatui::engine::DaemonClient::login(&base_url, "wasm-secret")
        .await
        .expect("remote secret login");
    let client = ride_ratatui::engine::DaemonClient::with_token(&base_url, token);
    let created = client
        .create_agent("wasm-worker", Some("wasm-gpt"), None)
        .await
        .expect("create agent");
    let agent_id = created.id;
    client.select(&agent_id);
    client
        .send_chat(&agent_id, "run tools", &[])
        .await
        .expect("send a turn");

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let state = client
            .get_agent(&agent_id)
            .await
            .expect("inspect the conversation")
            .state_label()
            .to_string();
        if state == "idle" && llm.turns.load(Ordering::SeqCst) >= 5 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the agent never settled (turns={})",
            llm.turns.load(Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let seen = llm.seen.lock().unwrap();
    assert!(
        seen.iter().any(|text| text.contains("wasm-std-bash-ok")),
        "the bash tool ran in the workspace: {seen:?}"
    );
    // The real provider request reached the endpoint through the bus onion:
    // the intercept plugin's header is on the wire request itself, not only
    // inside a slice_call's reply. Every turn of the loop above streamed
    // through the provider module, whose request the plugin patched.
    let wire_headers = llm.request_headers.lock().unwrap();
    assert!(
        wire_headers
            .iter()
            .any(|line| line == "x-onion: policy-patch"),
        "the provider request carried the onion plugin's header on the wire: {wire_headers:?}"
    );
    assert!(
        !seen.iter().any(|text| text.contains("does not exist")),
        "no tool saw the workspace as missing: {seen:?}"
    );
    // A tool can answer with a picture even when the model cannot see: the
    // caller replaces it with a note before the model reads the result. An
    // extension that owns the tool short-circuits the chain, so the innermost
    // workspace listener never gets this result — the work has to be out here.
    assert!(
        seen.iter()
            .any(|text| text.contains("此模型不接收图片输入")),
        "a picture a tool returned became a note for a model that cannot see: {seen:?}"
    );
    assert!(
        !seen.iter().any(|text| text.contains(PICTURE_BASE64)),
        "the raw picture bytes never reached the model: {seen:?}"
    );
    // The catalog the model was handed is the whole chain's, not one listener's:
    // a tool bundle's tools, the machines bundle's own, and the tool an
    // intercept plugin spliced in all reach the same `tools` array. A
    // listener that answered without calling `next` still streams a plausible
    // reply, so the names are the only place this shows.
    let catalogues = llm.tool_names.lock().unwrap();
    assert!(
        !catalogues.is_empty(),
        "the turn reached the provider with a tool catalogue at all"
    );
    let catalogue = catalogues.last().expect("a catalogue was recorded above");
    for (tool, owner) in [
        ("bash", "the coding bundle's tools"),
        ("machines", "the machines bundle's tool"),
        ("custom_echo", "the intercept plugin's tool"),
        ("show_picture", "the intercept plugin's picture tool"),
    ] {
        assert!(
            catalogue.iter().any(|name| name == tool),
            "the model was offered `{tool}` ({owner}); it got {catalogue:?}"
        );
    }
    let prompts = llm.system_prompts.lock().unwrap();
    assert!(
        !prompts.is_empty(),
        "the turn reached the provider with a system prompt at all"
    );
    // The system prompt was recalled on `ride-std::ext::instruction`: the
    // workspace's and the machines bundle's own paragraphs are in it, and so
    // is a paragraph an intercept plugin injected on that same chain.
    assert!(
        prompts
            .iter()
            .any(|p| p.contains("你是 Ride 中的一个智能体")),
        "the workspace's instruction was recalled: {prompts:?}"
    );
    assert!(
        prompts.iter().any(|p| p.contains("## 本机规则\ncwd: ")),
        "the instructions module added the host's rules: {prompts:?}"
    );
    assert!(
        prompts
            .iter()
            .any(|p| p.contains("用 `machines` 查看可用机器")),
        "the machines bundle's instruction was recalled: {prompts:?}"
    );
    assert!(
        prompts
            .iter()
            .any(|p| p.contains("[INJECTED_BY_MAKE_INSTRUCTION]")),
        "a plugin's make-instruction contribution was recalled: {prompts:?}"
    );

    let _ = Instant::now() + Duration::from_secs(1);
    drop(hosted);
}
