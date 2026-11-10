//! Standalone WASIp3 AI provider module (`ride-ai`) implementing the
//! `ride:kernel@0.1.0` `world module` contract solely via WIT bindings.
//!
//! `ride-ai` has zero dependency on `ride-kernel` or `reqwest`: it imports
//! `ride:kernel/bus` via `wit-bindgen`, translates conversations across three
//! wire protocols (`openai_chat_complete`, `openai_responses`,
//! `anthropic_messages`), and streams `PromptDelta` frames over native WASIp3
//! `stream<frame>`.

mod config;
mod error;
mod protocol;
mod types;

pub use config::{ApiType, AuthStyle, Effort, ModelConfig, ProviderConfig};
pub use error::ProviderError;
pub use protocol::{HttpSseRequest, Protocol, ProviderStreamRequest, ToolCalls};
pub use types::{
    ContentBlock, FinishReason, ImageSource, Prompt, PromptDelta, Role, Thinking, Tool, ToolCall,
    ToolCallArgument, ToolCallStart, ToolResult, Usage,
};

use ride::kernel::bus;
use ride::kernel::types::{Capability, ModuleTarget};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};

wit_bindgen::generate!({
    path: "../ride-kernel/wit",
    world: "module",
    generate_all,
});

static PROVIDERS: LazyLock<RwLock<BTreeMap<String, ProviderConfig>>> =
    LazyLock::new(|| RwLock::new(BTreeMap::new()));

/// Updates the active provider endpoint table inside this module.
pub fn set_providers(providers: BTreeMap<String, ProviderConfig>) {
    *PROVIDERS.write().expect("providers lock") = providers;
}

/// Resolves the [`ProviderConfig`] for `(target, provider_name)`.
pub fn resolve_endpoint(target: &str, provider_name: &str) -> Result<ProviderConfig, String> {
    let key = target
        .strip_prefix("ai.provider.")
        .unwrap_or(provider_name)
        .trim();
    let guard = PROVIDERS.read().expect("providers lock");
    let mut endpoint = if let Some(found) = guard.get(key) {
        found.clone()
    } else if guard.len() == 1 {
        guard.values().next().expect("one provider").clone()
    } else {
        return Err(format!("unknown AI provider `{key}`"));
    };
    match target {
        "ai.openai_chat_complete" => endpoint.api_type = ApiType::OpenAiChatComplete,
        "ai.openai_responses" => endpoint.api_type = ApiType::OpenAiResponses,
        "ai.anthropic_messages" => endpoint.api_type = ApiType::AnthropicMessages,
        _ => {}
    }
    Ok(endpoint)
}

/// The WASIp3 component guest implementing `ride:kernel/module@0.1.0`.
pub struct AiComponent;

impl Guest for AiComponent {
    fn manifest() -> ModuleManifest {
        let mut provides = vec![
            Capability {
                kind: "provider".into(),
                name: "ai.stream".into(),
                meta: String::new(),
            },
            Capability {
                kind: "provider".into(),
                name: "ai.openai_chat_complete".into(),
                meta: String::new(),
            },
            Capability {
                kind: "provider".into(),
                name: "ai.openai_responses".into(),
                meta: String::new(),
            },
            Capability {
                kind: "provider".into(),
                name: "ai.anthropic_messages".into(),
                meta: String::new(),
            },
            Capability {
                kind: "service".into(),
                name: "ai.configure".into(),
                meta: String::new(),
            },
            Capability {
                kind: "service".into(),
                name: "ai.api_types".into(),
                meta: String::new(),
            },
        ];
        for name in PROVIDERS.read().expect("providers lock").keys() {
            provides.push(Capability {
                kind: "provider".into(),
                name: format!("ai.provider.{name}"),
                meta: String::new(),
            });
        }
        ModuleManifest {
            name: "ride-ai".into(),
            version: "0.1.0".into(),
            target: ModuleTarget::Kernel,
            provides,
            subscribes: vec!["config.providers".into()],
        }
    }

    async fn call(target: String, input: Frame) -> Result<Frame, String> {
        match target.as_str() {
            "ai.configure" => {
                let map: BTreeMap<String, ProviderConfig> =
                    serde_json::from_slice(&input.body).map_err(|err| err.to_string())?;
                set_providers(map);
                Ok(Frame {
                    head: String::new(),
                    body: Vec::new(),
                })
            }
            "ai.api_types" => {
                let all: Vec<&'static str> = ApiType::ALL.into_iter().map(ApiType::name).collect();
                let body = serde_json::to_vec(&json!({
                    "all": all,
                    "default": ApiType::default().name(),
                }))
                .map_err(|err| err.to_string())?;
                Ok(Frame {
                    head: "ai.api_types".into(),
                    body,
                })
            }
            other => Err(format!("unknown ride-ai service `{other}`")),
        }
    }

    async fn on_event(topic: String, event: Frame) -> Result<Frame, String> {
        if topic == "config.providers"
            && let Ok(map) = serde_json::from_slice::<BTreeMap<String, ProviderConfig>>(&event.body)
        {
            set_providers(map);
        }
        Ok(event)
    }

    async fn open(
        target: String,
        input: Frame,
    ) -> Result<wit_bindgen::StreamReader<Frame>, String> {
        let req: ProviderStreamRequest =
            serde_json::from_slice(&input.body).map_err(|err| err.to_string())?;
        let provider_name = if !req.provider.is_empty() {
            req.provider.as_str()
        } else {
            input.head.as_str()
        };
        let endpoint = resolve_endpoint(&target, provider_name)?;
        let protocol = Protocol::new(&endpoint);
        let (url, headers, body) =
            protocol.http_spec(&req.model, &req.session, &req.prompts, &req.tools);
        let sse_req = HttpSseRequest {
            url: url.clone(),
            headers,
            body,
        };
        let req_frame = Frame {
            head: url,
            body: serde_json::to_vec(&sse_req).map_err(|err| err.to_string())?,
        };

        let (mut writer, reader) = wit_stream::new::<Frame>();
        match bus::open("http.sse.stream".into(), req_frame.clone()).await {
            Ok(mut sse_reader) => {
                wit_bindgen::spawn_local(async move {
                    let mut calls = ToolCalls::default();
                    while let Some(frame) = sse_reader.next().await {
                        let Ok(data) = String::from_utf8(frame.body) else {
                            continue;
                        };
                        match protocol.step_frame(&mut calls, &data) {
                            Ok(Some(deltas)) => {
                                for delta in deltas {
                                    if let Ok(body) = serde_json::to_vec(&delta) {
                                        let out = Frame {
                                            head: "delta".into(),
                                            body,
                                        };
                                        if writer.write_one(out).await.is_some() {
                                            return;
                                        }
                                    }
                                }
                            }
                            Ok(None) => break,
                            Err(_) => return,
                        }
                    }
                    for delta in calls.stop_all() {
                        if let Ok(body) = serde_json::to_vec(&delta) {
                            let out = Frame {
                                head: "delta".into(),
                                body,
                            };
                            if writer.write_one(out).await.is_some() {
                                return;
                            }
                        }
                    }
                });
            }
            Err(_) => {
                let resp = bus::call("http.sse".into(), req_frame).await?;
                let raw_frames: Vec<String> =
                    serde_json::from_slice(&resp.body).map_err(|err| err.to_string())?;
                let deltas = protocol
                    .parse_frames(&raw_frames)
                    .map_err(|err| err.to_string())?;
                wit_bindgen::spawn_local(async move {
                    for delta in deltas {
                        if let Ok(body) = serde_json::to_vec(&delta) {
                            let out = Frame {
                                head: "delta".into(),
                                body,
                            };
                            if writer.write_one(out).await.is_some() {
                                return;
                            }
                        }
                    }
                });
            }
        }
        Ok(reader)
    }
}

export!(AiComponent);
