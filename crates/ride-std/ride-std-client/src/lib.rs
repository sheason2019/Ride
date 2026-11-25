//! The ride client wasm module: the daemon client a screen drives through the
//! native `ride:std-client/{view,session,api}` contract. It owns the replica
//! of the conversation, the slash catalog, the display formatting and the
//! session streams; it keeps no host paths and speaks no JSON slice channel.

pub mod client;
pub mod network;
pub mod platform;
pub mod view;

wit_bindgen::generate!({
    path: ["../../ride-kernel/wit", "../wit/protocol.wit", "../wit/wasi/clocks.wit", "wit"],
    world: "ride:std-client/client-guest@0.1.0",
    with: { "ride:std-protocol/types@0.1.0": ride_std_conversation::wit::ride::std_protocol::types },
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

pub use crate::exports::ride::std_client::view::{
    ApiError as ClientApiError, ClientError, ExternalError,
};

/// Re-export the view records this module's binding generated.
macro_rules! export_view_types {
    ($view:path) => {
        pub use $view::{
            AgentSelf, AgentState, AgentView, ChatPart, CommandAction, CommandScope, ContentPart,
            FilePart, ImageAttachment, ImageDimension, ImportSummary, ImportedAgent, MessageDraft,
            ModelView, NoticePart, PersonaView, PromptRole, PromptStatus, PromptView, SenderView,
            SlashCommand, ThinkingPart, TokenMeter, ToolDisplayStyle, ToolPart, ToolStatus,
            VideoPart,
        };
    };
}

// The view vocabulary is generated here, from the native client contract, and
// re-exported at the crate root so the projection macro can place rows into it.
export_view_types!(crate::exports::ride::std_client::view);

// The chain this crate's generated context is. Client calls are typed WIT
// exports and carry `ClientError`; the generic bus still uses `String`.
ride_std_core::impl_frame_chain!(
    crate::ride::kernel::ride_network_host::Context,
    crate::ride::kernel::ride_network_host::emit
);

pub struct ClientComponent;

impl exports::ride::kernel::ride_network_guest::Guest for ClientComponent {
    /// Client calls no longer travel over network channels. The only channels
    /// this instance handles are the daemon streams it listens to (`models`,
    /// `agents`, `rpc`, `link-up`, ...), which the session gateway consumes.
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        network::handle(&channel, ctx).await;
        Ok(())
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for ClientComponent {
    /// A client rebuilds nothing: its routing tables refill as subscribers
    /// ask again, and everything it knows of the workspace arrives over the
    /// link. The pump and the host environment are all it needs — a client
    /// keeps no host paths, and must not read the daemon's own.
    async fn init() -> Result<(), String> {
        crate::platform::rt::ensure_pump_started();
        crate::platform::rt::refresh_host_env().await;
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
        Ok(())
    }
}

export!(ClientComponent);
