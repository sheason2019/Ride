//! The ride client wasm module: the daemon client a screen drives through the
//! native `ride:std-client/{view,session,api}` contract.

pub mod client;
pub mod network;
mod protocol;
pub(crate) mod sync;
pub mod view;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-client/client-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

pub use crate::protocol::{
    AgentState, AgentView, BadgeTone, ChatPart, ChromeSlotItem, ClientApiError, ClientError,
    ClientSnapshot, CommandAction, CommandScope, ContentPart, ConversationMove, ExternalError,
    FilePart, FoldedPart, ImageAttachment, ImageDimension, LiveState, MessageDraft, ModelView,
    NoticePart, PanelKeyBinding, PanelSlotRow, PromptRole, PromptStatus, PromptView, RowsMove,
    SlashCommand, SlotBadge, ThinkingPart, TokenMeter, ToolDisplayStyle, ToolPart, ToolSection,
    ToolStatus, VideoPart,
};

use crate::ride::kernel::bus::{Delivery, ModuleContext};
use wit_bindgen::rt::async_support::spawn_local;

pub const RPC_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/client#rpc";

pub struct ClientComponent;

impl exports::ride::kernel::module_guest::Guest for ClientComponent {
    /// Subscribes to link signals, RPC/stream/media channels, and chat extension
    /// refresh events on both Center (for Web/HTTP) and Peer (for TUI).
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        let channels = [
            network::LINK_UP_CH,
            RPC_CHANNEL,
            client::rpc_bridge::STREAM_CHANNEL,
            client::rpc_bridge::MEDIA_CHANNEL,
            view::slots::CHAT_EXT_CHANGED,
        ];
        for ch in channels {
            let mut sub = ctx.subscribe(ch.to_string()).await?;
            let concurrent = ch == RPC_CHANNEL || ch == client::rpc_bridge::MEDIA_CHANNEL;
            spawn_local(async move {
                while let Some(d) = sub.next().await {
                    if ch == client::rpc_bridge::STREAM_CHANNEL {
                        spawn_local(client::rpc_bridge::serve_stream(d));
                    } else if concurrent {
                        spawn_local(async move {
                            finish_channel(dispatch_channel(ch, &d).await, &d);
                        });
                    } else {
                        finish_channel(dispatch_channel(ch, &d).await, &d);
                    }
                }
            });
        }
        ctx.ready();
        ctx.wait_teardown().await;
        sync::teardown().await;
        Ok(())
    }
}

fn finish_channel(res: Result<Vec<u8>, String>, d: &Delivery) {
    match res {
        Ok(bytes) => d.reply(&bytes),
        Err(err) => d.fail(&err),
    }
}

async fn dispatch_channel(channel: &str, d: &Delivery) -> Result<Vec<u8>, String> {
    match channel {
        RPC_CHANNEL => client::rpc_bridge::handle_rpc(d).await,
        client::rpc_bridge::MEDIA_CHANNEL => client::rpc_bridge::handle_media(d).await,
        view::slots::CHAT_EXT_CHANGED => {
            view::slots::notify_ext_changed();
            Ok(Vec::new())
        }
        network::LINK_UP_CH => {
            network::notify_link_up();
            Ok(Vec::new())
        }
        other => Err(format!("ride-std-client does not listen on `{other}`")),
    }
}

export!(ClientComponent);
