//! The ride client wasm module: the daemon client a screen drives through the
//! native `ride:std-client/{view,session,api}` contract. It owns the rows it
//! reads of the conversation through the persistence module, the slash
//! catalog, the display formatting and the session streams; it keeps no host
//! paths and speaks no JSON slice channel.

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

pub use crate::exports::ride::std_client::view::{
    AgentState, AgentView, ApiError as ClientApiError, BadgeTone, ChatPart, ChromeSlotItem,
    ClientError, CommandAction, CommandScope, ContentPart, ExtHttpCall, ExtHttpReply,
    ExternalError, FilePart, FoldedPart, I18nLabel, ImageAttachment, ImageDimension, MessageDraft,
    ModelView, NoticePart, PanelKeyBinding, PanelSlotRow, PromptRole, PromptStatus, PromptView,
    SlashCommand, SlotBadge, ThinkingPart, TokenMeter, ToolDisplayStyle, ToolPart, ToolSection,
    ToolStatus, VideoPart,
};

use crate::ride::kernel::bus::{Delivery, ModuleContext};
use crate::ride::kernel::sys::NodeRole;
use wit_bindgen::rt::async_support::spawn_local;

pub struct ClientComponent;

impl exports::ride::kernel::module_guest::Guest for ClientComponent {
    /// Dormant on center nodes; on peers, subscribes to daemon broadcast and
    /// RPC bridge channels until teardown.
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Peer {
            return Ok(());
        }
        let channels = [
            client::domains::MODELS_CHANNEL,
            client::domains::AGENTS_CHANNEL,
            protocol::wire::RPC_CHANNEL,
            protocol::wire::AGENT_RPC_CHANNEL,
            network::LINK_GONE,
            network::LINK_ERROR,
            network::LINK_UP_CH,
            "host/kernel#module/rpc",
            client::rpc_bridge::CLIENT_RPC_CHANNEL,
            "host/kernel#ext/http",
            client::rpc_bridge::STREAM_CHANNEL,
            sync::AGENT_EVENTS,
            view::slots::CHAT_EXT_CHANGED,
        ];
        for ch in channels {
            let mut sub = ctx.subscribe(ch.to_string()).await?;
            let concurrent = matches!(
                ch,
                "host/kernel#module/rpc"
                    | client::rpc_bridge::CLIENT_RPC_CHANNEL
                    | "host/kernel#ext/http"
                    | client::rpc_bridge::STREAM_CHANNEL
            );
            spawn_local(async move {
                while let Some(d) = sub.next().await {
                    if concurrent {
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
        client::rpc_bridge::cancel_all_subscriptions();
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
        "host/kernel#module/rpc" | client::rpc_bridge::CLIENT_RPC_CHANNEL => {
            client::rpc_bridge::handle_rpc(d).await
        }
        "host/kernel#ext/http" => client::rpc_bridge::handle_ext_http(d).await,
        client::rpc_bridge::STREAM_CHANNEL => client::rpc_bridge::handle_stream(d).await,
        view::slots::CHAT_EXT_CHANGED => {
            view::slots::notify_ext_changed();
            Ok(Vec::new())
        }
        _ => {
            network::handle(channel, d).await;
            Ok(Vec::new())
        }
    }
}

export!(ClientComponent);
