//! Pure WIT/Wasm Ride standard library (`ride-std`) hosted by `ride-kernel`.

pub mod ai;
pub mod channel_dispatch;
pub mod client;
pub mod lifecycle;
pub mod machine;
pub mod network;
pub mod onion;
pub mod platform;
pub mod server;
pub mod sources;
pub mod view;
pub mod workspace;

wit_bindgen::generate!({
    path: "wit",
    world: "std-guest",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

pub use ride::kernel::types::BusError;

pub use ride::std::view::{
    AgentSelf, AgentState, AgentView, ChatPart, CommandScope, ContentPart, FilePart,
    ImageAttachment, ImageDimension, ImportSummary, ImportedAgent, MessageDraft, ModelView,
    NoticePart, PersonaView, PromptRole, PromptStatus, PromptView, SenderView, SlashCommand,
    ThinkingPart, TokenMeter, ToolPart, ToolStatus, VideoPart,
};

impl BusError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status: None,
            detail: None,
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new("internal", message)
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_request", message).with_status(400)
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new("unauthorized", message).with_status(401)
    }

    pub fn not_found(target: impl AsRef<str>) -> Self {
        Self::new(
            "not_found",
            format!("no module handles `{}`", target.as_ref()),
        )
        .with_status(404)
    }

    pub fn trapped(module_name: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new("module_trapped", message)
            .with_status(500)
            .with_detail(module_name)
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn status(&self) -> Option<u16> {
        self.status
    }

    pub fn reason(&self) -> String {
        self.message.clone()
    }

    pub fn is_unreachable(&self) -> bool {
        self.code == "daemon_unreachable"
    }
}

impl From<String> for BusError {
    fn from(message: String) -> Self {
        Self::internal(message)
    }
}

impl From<&str> for BusError {
    fn from(message: &str) -> Self {
        Self::internal(message)
    }
}

pub struct StdComponent;

impl exports::ride::kernel::ride_network_guest::Guest for StdComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        // Slice channels are module-internal: dispatch straight to a `core_*`.
        if channel_dispatch::is_slice(&channel) {
            return channel_dispatch::dispatch(&channel, ctx).await;
        }
        // Real network channels (models/agents/rpc/peer/...) keep their route.
        network::handle(&channel, ctx).await;
        Ok(())
    }
}

export!(StdComponent);
