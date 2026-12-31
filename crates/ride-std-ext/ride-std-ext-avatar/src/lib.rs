//! 3D VRM AI Avatar extension module (`ride-std-ext-avatar`).
//!
//! - Central role: advertises shell (`tauri/ext/entries`) and Chat MiniApp
//!   (`chat/ext/miniapps`) entries, exposes Ride Agent director tools
//!   (`avatar_perform`, `avatar_upsert_preset`, `avatar_state`), persists
//!   settings & parameterized motion presets in `/module`, and serves
//!   `avatar/rpc` + live `avatar/stream`.
//! - Peer role: serves the Three.js + `@pixiv/three-vrm` web app from `/assets`
//!   and proxies `/api/avatar/{rpc,stream}` to Central.

mod contract;
mod http;
mod model;
mod store;
mod tools;

use serde::Deserialize;
use serde_json::json;
use wit_bindgen::rt::async_support::spawn_local;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-ext-avatar/avatar-guest@0.1.0",
    generate_all,
});

use exports::ride::kernel::module_guest::Guest as ModuleGuest;
use exports::wasi::http::handler::Guest as HttpHandler;
use ride::kernel::bus::{Delivery, ModuleContext};
use ride::kernel::sys::NodeRole;
use wasi::http::types::{ErrorCode, Request, Response};

use crate::contract::channels;
use crate::model::{AvatarSettings, AvatarStreamEvent, ParametricPresetSpec, PerformanceDirective};

pub struct AvatarComponent;

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum RpcRequest {
    GetState,
    Perform {
        directive: PerformanceDirective,
    },
    Interrupt {
        #[serde(default)]
        reason: String,
    },
    SaveSettings {
        settings: AvatarSettings,
    },
    UpsertPreset {
        preset: ParametricPresetSpec,
    },
    DeletePreset {
        id: String,
    },
}

fn tauri_entry_bytes() -> Vec<u8> {
    json!({
        "title": "3D Avatar",
        "title_i18n": { "zh": "3D 数字人" },
        "order": 35
    })
    .to_string()
    .into_bytes()
}

fn miniapps_entry_bytes() -> Vec<u8> {
    json!({
        "miniapps": [
            {
                "id": "avatar",
                "title": "3D Avatar",
                "title_i18n": { "zh": "3D 数字人" },
                "description": "MiniCPM-o 5.5 full-duplex 3D VRM avatar director & hybrid motion lab",
                "description_i18n": { "zh": "MiniCPM-o 5.5 全双工 3D VRM 数字人导演与混合动作实验台" },
                "icon": "sparkles",
                "path": "/",
                "order": 30
            }
        ]
    })
    .to_string()
    .into_bytes()
}

fn handle_rpc(payload: &[u8]) -> Result<Vec<u8>, String> {
    let req: RpcRequest =
        serde_json::from_slice(payload).map_err(|e| format!("invalid avatar rpc: {e}"))?;
    let val = match req {
        RpcRequest::GetState => json!({ "ok": true, "state": store::snapshot() }),
        RpcRequest::Perform { directive } => {
            let applied = store::dispatch_directive(directive);
            json!({ "ok": true, "directive": applied })
        }
        RpcRequest::Interrupt { reason } => {
            let ts = store::dispatch_interrupt(if reason.trim().is_empty() {
                "user_barge_in".into()
            } else {
                reason
            });
            json!({ "ok": true, "ts": ts })
        }
        RpcRequest::SaveSettings { settings } => {
            let saved = store::save_settings(settings);
            json!({ "ok": true, "settings": saved })
        }
        RpcRequest::UpsertPreset { preset } => {
            let saved = store::upsert_preset(preset)?;
            json!({ "ok": true, "preset": saved })
        }
        RpcRequest::DeletePreset { id } => {
            let removed = store::delete_preset(&id);
            json!({ "ok": true, "removed": removed })
        }
    };
    serde_json::to_vec(&val).map_err(|e| e.to_string())
}

async fn serve_stream(delivery: Delivery) {
    let (snap, mut rx) = store::subscribe();
    let initial = AvatarStreamEvent::Snapshot { snapshot: snap };
    if let Ok(bytes) = serde_json::to_vec(&initial)
        && delivery.reply_chunk(&bytes).is_err()
    {
        return;
    }
    let cancelled = delivery.wait_cancelled();
    tokio::pin!(cancelled);
    loop {
        tokio::select! {
            () = &mut cancelled => break,
            ev = rx.recv() => {
                let Some(event) = ev else { break; };
                if let Ok(bytes) = serde_json::to_vec(&event)
                    && delivery.reply_chunk(&bytes).is_err()
                {
                    break;
                }
            }
        }
    }
}

impl ModuleGuest for AvatarComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Central {
            ctx.ready();
            ctx.wait_teardown().await;
            return Ok(());
        }
        store::init_store();

        let tauri_bytes = tauri_entry_bytes();
        let mini_bytes = miniapps_entry_bytes();
        let subs = [
            channels::TAURI_EXT_ENTRIES,
            channels::CHAT_EXT_MINIAPPS,
            channels::AGENT_EXT_INSTRUCTION,
            channels::AGENT_EXT_TOOL_CATALOG,
            channels::AGENT_EXT_TOOL_EXECUTE_SELF,
            channels::AVATAR_RPC,
            channels::AVATAR_STREAM,
        ];
        let mut tasks = Vec::with_capacity(subs.len());
        for ch in subs {
            let mut sub = ctx.subscribe(ch.to_string()).await?;
            let tauri_entry = tauri_bytes.clone();
            let mini_entry = mini_bytes.clone();
            tasks.push(spawn_local(async move {
                while let Some(d) = sub.next().await {
                    if ch == channels::AVATAR_STREAM {
                        spawn_local(serve_stream(d));
                        continue;
                    }
                    let res = match ch {
                        channels::TAURI_EXT_ENTRIES => Ok(tauri_entry.clone()),
                        channels::CHAT_EXT_MINIAPPS => Ok(mini_entry.clone()),
                        channels::AGENT_EXT_INSTRUCTION => tools::handle_instruction(&d.payload()),
                        channels::AGENT_EXT_TOOL_CATALOG => {
                            tools::handle_tool_catalog(&d.payload())
                        }
                        channels::AGENT_EXT_TOOL_EXECUTE_SELF => {
                            tools::handle_tool_execute(&d.payload())
                        }
                        channels::AVATAR_RPC => handle_rpc(&d.payload()),
                        other => Err(format!("unknown avatar channel `{other}`")),
                    };
                    match res {
                        Ok(bytes) => d.reply(&bytes),
                        Err(err) => d.fail(&err),
                    }
                }
            }));
        }

        ctx.ready();
        ctx.wait_teardown().await;
        drop(tasks);
        Ok(())
    }
}

impl HttpHandler for AvatarComponent {
    async fn handle(request: Request) -> Result<Response, ErrorCode> {
        http::dispatch(request).await
    }
}

export!(AvatarComponent);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tauri_and_miniapp_descriptors_are_valid() {
        let tauri: serde_json::Value = serde_json::from_slice(&tauri_entry_bytes()).unwrap();
        assert_eq!(tauri["title"], "3D Avatar");
        let mini: serde_json::Value = serde_json::from_slice(&miniapps_entry_bytes()).unwrap();
        assert_eq!(mini["miniapps"][0]["id"], "avatar");
    }

    #[test]
    fn rpc_perform_and_interrupt_roundtrip() {
        let reply = handle_rpc(
            br#"{"op":"perform","directive":{"emotion":"enthusiastic","gesture":"explain_right_hand","gaze":"user","intensity":0.85,"amplitude":1.2,"tempo":1.15}}"#,
        )
        .expect("perform rpc");
        let val: serde_json::Value = serde_json::from_slice(&reply).unwrap();
        assert_eq!(val["ok"], true);
        assert_eq!(val["directive"]["gesture"], "explain_right_hand");
        assert!((val["directive"]["amplitude"].as_f64().unwrap() - 1.2).abs() < 1e-5);

        let intr = handle_rpc(br#"{"op":"interrupt","reason":"barge_in_test"}"#).unwrap();
        let intr_val: serde_json::Value = serde_json::from_slice(&intr).unwrap();
        assert_eq!(intr_val["ok"], true);
    }

    #[test]
    fn agent_tool_catalog_exposes_three_tools() {
        let raw = tools::handle_tool_catalog(br#"{"agent_id":"a1","vision":true,"group":null}"#)
            .expect("catalog");
        let val: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        let specs = val["specs"].as_array().unwrap();
        assert_eq!(specs.len(), 3);
        assert_eq!(specs[0]["name"], "avatar_perform");
    }
}
