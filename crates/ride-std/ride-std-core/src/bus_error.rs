//! The `BusError` every module of the split carries, defined once.
//!
//! The type is generated per crate: each wasm module has its own binding of
//! the kernel's `bus-error` record (and the kernel has the WIT one), so no
//! `impl` block can be shared by name. The shape and the constructors are
//! the same in all of them, so they are written here once and expanded where
//! the type is — a fourth copy of "what a not-found refusal looks like" is
//! exactly the copy that drifts from the other three.

/// Everything `BusError` can be built from and asked, for one crate's
/// binding of the record. `nocode` skips `not_found`'s message shape for a
/// caller whose notion of a target is spelled differently.
#[macro_export]
macro_rules! impl_bus_error {
    ($ty:ty) => {
        impl $ty {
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

        impl From<String> for $ty {
            fn from(message: String) -> Self {
                Self::internal(message)
            }
        }

        impl From<&str> for $ty {
            fn from(message: &str) -> Self {
                Self::internal(message)
            }
        }
    };
}

/// The `ride:std/view` names every module re-exports, written once.
///
/// The records are generated per crate (each has its own binding of the same
/// WIT package), so no `use` can be shared — but the list of names every
/// module re-exports is the same, and a module that quietly stopped
/// re-exporting one would compile while its callers stopped seeing it.
#[macro_export]
macro_rules! export_view_types {
    () => {
        pub use ride::std::view::{
            AgentSelf, AgentState, AgentView, ChatPart, CommandAction, CommandScope, ContentPart,
            FilePart, ImageAttachment, ImageDimension, ImportSummary, ImportedAgent, MessageDraft,
            ModelView, NoticePart, PersonaView, PromptRole, PromptStatus, PromptView, SenderView,
            SlashCommand, ThinkingPart, TokenMeter, ToolDisplayStyle, ToolPart, ToolStatus,
            VideoPart,
        };
    };
}
