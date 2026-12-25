//! The ride peer wasm module: the central peer a screen drives through the
//! native `ride:std-peer/{view,session,api}` contract.

pub mod network;
pub mod peer;
mod protocol;
pub(crate) mod sync;
pub mod view;

pub mod contract {
    ride_contract::generate!("module.json");
}

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-peer/peer-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
});

pub use crate::protocol::{
    AgentState, AgentView, BadgeTone, ChatPart, ChromeSlotItem, CommandAction, CommandScope,
    ContentPart, ConversationMove, ExternalError, FilePart, FoldedPart, ImageAttachment,
    ImageDimension, LiveState, MessageDraft, ModelView, NoticePart, PanelKeyBinding, PanelSlotRow,
    PeerApiError, PeerError, PeerSnapshot, PromptRole, PromptStatus, PromptView, RowsMove,
    SlashCommand, SlotBadge, ThinkingPart, TokenMeter, ToolDisplayStyle, ToolPart, ToolSection,
    ToolStatus, VideoPart,
};

use crate::ride::kernel::bus::{Delivery, ModuleContext};
use crate::ride::kernel::sys::NodeRole;
use wit_bindgen::rt::async_support::spawn_local;

pub const SESSION_READ_CHANNEL: &str = crate::contract::channels::PEER_SESSION_READ;
pub const SESSION_CONTROL_CHANNEL: &str = crate::contract::channels::PEER_SESSION_CONTROL;

pub struct PeerComponent;

impl exports::ride::kernel::module_guest::Guest for PeerComponent {
    /// Subscribes to link signals, read/control RPC, stream/media channels, and
    /// chat extension refresh events on Peer (serving both Web/HTTP and TUI).
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Peer {
            return Ok(());
        }
        let channels = [
            network::LINK_UP_CH,
            SESSION_READ_CHANNEL,
            SESSION_CONTROL_CHANNEL,
            peer::rpc_bridge::STREAM_CHANNEL,
            peer::rpc_bridge::MEDIA_CHANNEL,
            view::slots::CHAT_EXT_CHANGED,
        ];
        for ch in channels {
            let mut sub = ctx.subscribe(ch.to_string()).await?;
            let concurrent = ch == SESSION_READ_CHANNEL
                || ch == SESSION_CONTROL_CHANNEL
                || ch == peer::rpc_bridge::MEDIA_CHANNEL;
            spawn_local(async move {
                while let Some(d) = sub.next().await {
                    if ch == peer::rpc_bridge::STREAM_CHANNEL {
                        spawn_local(peer::rpc_bridge::serve_stream(d));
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
        SESSION_READ_CHANNEL => peer::rpc_bridge::handle_rpc(false, d).await,
        SESSION_CONTROL_CHANNEL => peer::rpc_bridge::handle_rpc(true, d).await,
        peer::rpc_bridge::MEDIA_CHANNEL => peer::rpc_bridge::handle_media(d).await,
        view::slots::CHAT_EXT_CHANGED => {
            view::slots::notify_ext_changed();
            Ok(Vec::new())
        }
        network::LINK_UP_CH => {
            network::notify_link_up();
            Ok(Vec::new())
        }
        other => Err(format!("ride-std-peer does not listen on `{other}`")),
    }
}

export!(PeerComponent);
