//! The provider module: shared config (`config.json["providers"]`),
//! catalog & live `models` stream, wire protocols (`openai_chat_complete`,
//! `openai_responses`, `anthropic_messages`), and the WASI HTTP SSE client.

mod config;
mod control;
mod http;
mod network;
mod protocol;
mod streams;
mod types_ext;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-provider/provider-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

use exports::ride::kernel::module_guest::Guest;
use ride::kernel::bus::{Delivery, ModuleContext};
use ride::kernel::sys::NodeRole;
use ride::tauri::host as tauri_host;
use ride::tauri::types::{I18nEntry, RoutePlacement, RouteSpec, WebSource};
use wit_bindgen::rt::async_support::spawn_local;

pub struct ProviderComponent;

impl Guest for ProviderComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        match ctx.node_info().role {
            NodeRole::Center => start_center(ctx).await,
            NodeRole::Peer => start_peer(ctx).await,
        }
    }
}

async fn start_peer(ctx: ModuleContext) -> Result<(), String> {
    if !ctx.has_extension("ride:tauri@0.1.2") {
        return Ok(());
    }
    let models_source = match option_env!("RIDE_STD_VITE_URL") {
        Some(base) if !base.trim().is_empty() => WebSource::Remote(format!(
            "{}/entries/provider/index.html",
            base.trim().trim_end_matches('/')
        )),
        _ => WebSource::Static("index.html".into()),
    };
    tauri_host::set_web_source(&models_source)?;
    tauri_host::register_route(&RouteSpec {
        path: "/models".into(),
        title: "Models".into(),
        title_i18n: vec![I18nEntry {
            lang: "zh".into(),
            text: "模型".into(),
        }],
        placement: RoutePlacement::SettingsTab,
        icon: Some("bot".into()),
        order: 10,
        is_default: false,
    })?;
    ctx.ready();
    ctx.wait_teardown().await;
    Ok(())
}

async fn start_center(ctx: ModuleContext) -> Result<(), String> {
    control::open_provider().await?;

    let channels = [
        control::MODELS_STREAM,
        control::RPC_CHANNEL,
        control::CONFIG_CHANGED_CHANNEL,
        network::LINK_GONE,
        network::LINK_ERROR,
        control::EXT_HTTP_CHANNEL,
        control::MODULE_RPC_CHANNEL,
        control::CATALOG_CHANNEL,
        streams::STREAM_CHANNEL,
        streams::CANCEL_CHANNEL,
    ];
    let mut subs = Vec::with_capacity(channels.len());
    for ch in channels {
        subs.push((ch, ctx.subscribe(ch.to_string()).await?));
    }
    for (ch, mut sub) in subs {
        spawn_local(async move {
            while let Some(d) = sub.next().await {
                spawn_local(async move {
                    match dispatch(ch, &d).await {
                        Ok(bytes) => d.reply(&bytes),
                        Err(err) => d.fail(&err),
                    }
                });
            }
        });
    }
    ctx.ready();
    control::publish_models_changed().await;
    ctx.wait_teardown().await;
    control::retire().await;
    streams::cancel_all();
    Ok(())
}

async fn dispatch(channel: &str, d: &Delivery) -> Result<Vec<u8>, String> {
    match channel {
        control::CATALOG_CHANNEL => control::handle_catalog(),
        control::CONFIG_CHANGED_CHANNEL => {
            control::handle_config_changed(&d.payload()).await?;
            Ok(Vec::new())
        }
        control::EXT_HTTP_CHANNEL => control::handle_ext_http(d).await,
        control::MODULE_RPC_CHANNEL => control::handle_module_rpc(d).await,
        control::MODELS_STREAM => {
            let peer = peer_of(d)?;
            control::open_models_stream(peer);
            Ok(Vec::new())
        }
        control::RPC_CHANNEL => {
            let peer = peer_of(d)?;
            let text = String::from_utf8(d.payload()).map_err(|err| err.to_string())?;
            spawn_local(async move {
                control::handle_rpc(peer, text).await;
            });
            Ok(Vec::new())
        }
        network::LINK_GONE | network::LINK_ERROR => {
            let peer = peer_of(d)?;
            let text = String::from_utf8(d.payload()).unwrap_or_default();
            control::handle_link_event(channel, &peer, text).await;
            Ok(Vec::new())
        }
        other => streams::handle(other, d).await,
    }
}

fn peer_of(d: &Delivery) -> Result<String, String> {
    d.meta()
        .peer
        .filter(|p| !p.is_empty())
        .ok_or_else(|| "missing `peer` in delivery meta".to_string())
}

export!(ProviderComponent);
