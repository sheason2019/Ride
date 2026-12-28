//! The provider module: shared config (`config.json["providers"]`), official
//! Coding Plan integrations, write-only provider management RPCs, catalog &
//! live `models/live` broadcast, wire protocols, and streaming WASI HTTP SSE.

mod config;
mod control;
mod http;
mod integrations;
mod protocol;
mod streams;
mod types_ext;

pub(crate) mod contract {
    ride_contract::generate!("module.json");
}

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-provider/provider-guest@0.1.0",
    generate_all,
});

use exports::ride::kernel::module_guest::Guest;
use ride::kernel::bus::{Delivery, ModuleContext};
use ride::kernel::sys::NodeRole;
use wit_bindgen::rt::async_support::spawn_local;

pub struct ProviderComponent;

impl Guest for ProviderComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        match ctx.node_info().role {
            NodeRole::Central => start_central(ctx).await,
            NodeRole::Peer => Ok(()),
        }
    }
}

async fn start_central(ctx: ModuleContext) -> Result<(), String> {
    control::open_provider().await?;

    let channels = [
        control::RELOAD_CHANNEL,
        control::CONFIG_CHANGED_CHANNEL,
        control::CATALOG_CHANNEL,
        control::PROVIDERS_CHANNEL,
        streams::STREAM_CHANNEL,
        crate::contract::channels::KERNEL_EXT_LICENSES,
    ];
    let mut subs = Vec::with_capacity(channels.len());
    for ch in channels {
        subs.push((ch, ctx.subscribe(ch.to_string()).await?));
    }
    for (ch, mut sub) in subs {
        spawn_local(async move {
            while let Some(d) = sub.next().await {
                spawn_local(async move {
                    if ch == streams::STREAM_CHANNEL {
                        streams::handle_stream(d).await;
                        return;
                    }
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
    streams::cancel_all();
    control::retire();
    Ok(())
}

async fn dispatch(channel: &str, d: &Delivery) -> Result<Vec<u8>, String> {
    match channel {
        control::RELOAD_CHANNEL => control::handle_reload().await,
        control::CATALOG_CHANNEL => control::handle_catalog(),
        control::PROVIDERS_CHANNEL => control::handle_providers(d).await,
        control::CONFIG_CHANGED_CHANNEL => {
            control::handle_config_changed(&d.payload()).await?;
            Ok(Vec::new())
        }
        crate::contract::channels::KERNEL_EXT_LICENSES => {
            Ok(include_bytes!(concat!(env!("OUT_DIR"), "/licenses.json")).to_vec())
        }
        other => Err(format!("ride-std-provider does not listen on `{other}`")),
    }
}

export!(ProviderComponent);
