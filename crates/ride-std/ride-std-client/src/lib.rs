//! The ride client wasm module: the daemon client a screen drives through the
//! native `ride:std-client/{view,session,api}` contract. It owns the rows it
//! reads of the conversation through the persistence module, the slash
//! catalog, the display formatting and the session streams; it keeps no host
//! paths and speaks no JSON slice channel.

pub mod client;
pub mod network;
mod protocol;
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
    AgentState, AgentView, ApiError as ClientApiError, ChatPart, ClientError, CommandAction,
    CommandScope, ContentPart, ExtHttpCall, ExtHttpReply, ExternalError, FilePart, ImageAttachment,
    ImageDimension, ImportSummary, ImportedAgent, MessageDraft, ModelView, NoticePart, PromptRole,
    PromptStatus, PromptView, SenderView, SlashCommand, ThinkingPart, TokenMeter, ToolDisplayStyle,
    ToolPart, ToolStatus, VideoPart,
};

pub struct ClientComponent;

impl exports::ride::kernel::ride_network_guest::Guest for ClientComponent {
    /// Client calls no longer travel over network channels. The only channels
    /// this instance handles are the daemon streams it listens to (`models`,
    /// `agents`, `rpc`, `link-up`, ...), which the session gateway consumes.
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        match channel.as_str() {
            "kernel::module_rpc" => client::rpc_bridge::handle_rpc(ctx).await,
            "kernel::ext_http" => client::rpc_bridge::handle_ext_http(ctx).await,
            client::rpc_bridge::STREAM_CHANNEL => client::rpc_bridge::handle_stream(ctx).await,
            _ => {
                network::handle(&channel, ctx).await;
                Ok(())
            }
        }
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for ClientComponent {
    /// A client rebuilds nothing: its routing tables refill as subscribers
    /// ask again, and everything it knows of the workspace arrives over the
    /// link. A client keeps no host paths and must not read the daemon's own.
    async fn init() -> Result<(), String> {
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
        client::rpc_bridge::cancel_all_subscriptions();
        Ok(())
    }
}

export!(ClientComponent);
