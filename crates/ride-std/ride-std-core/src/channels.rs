//! The one spelling of every standard channel in `ride-std`.
//!
//! A channel name is a contract between a caller and a listener in two
//! different wasm components. Two crates that spelled one by hand would be two
//! contracts waiting to disagree, so every core module and every optional
//! bundle names these channels from here — never from a string literal.

// Client domain slices.
pub const CLIENT_SESSION: &str = "ride-std::client::session";
pub const CLIENT_SLASH: &str = "ride-std::client::slash";
pub const CLIENT_CHAT: &str = "ride-std::client::chat";
pub const CLIENT_AGENTS: &str = "ride-std::client::agents";
pub const CLIENT_SETTINGS: &str = "ride-std::client::settings";

// The core's own onion channels, kept under their historical names.
pub const CORE_TOOL_CATALOG: &str = "ride-std::core::tool-catalog";
pub const CORE_TOOL_EXECUTE: &str = "ride-std::core::tool-execute";
pub const CORE_PROMPT_INGEST: &str = "ride-std::core::prompt-ingest";
pub const CORE_PROMPT_EXTRA: &str = "ride-std::core::prompt-extra";
pub const CORE_TURN_PREPARE: &str = "ride-std::core::turn-prepare";
pub const CORE_MAKE_INSTRUCTION: &str = "ride-std::core::make-instruction";
pub const CORE_PROVIDER_REQUEST: &str = "ride-std::core::provider-request";

// Core internal channels.
pub const AGENT_RUN: &str = "ride-std::agent::run";
pub const AGENT_COMPACT: &str = "ride-std::agent::compact";
pub const AGENT_CANCEL: &str = "ride-std::agent::cancel";
pub const AGENT_PROVIDER_DELTA: &str = "ride-std::agent::provider-delta";
pub const PROVIDER_STREAM: &str = "ride-std::provider::stream";
pub const PROVIDER_CANCEL: &str = "ride-std::provider::cancel";
pub const WORKSPACE_AGENT_EVENT: &str = "ride-std::workspace::agent-event";
pub const WORKSPACE_TOOL_OUTPUT: &str = "ride-std::workspace::tool-output";

// Controlled host APIs for zero-permission optional bundles.
pub const CORE_EXT_STATE: &str = "ride-std::core::ext-state";
pub const CORE_EXT_CONFIG: &str = "ride-std::core::ext-config";
pub const CORE_AGENT_OPS: &str = "ride-std::core::agent-ops";

// Standard extension hooks. Every optional bundle uses `phase = "extension"`.
pub const EXT_PROMPT_EXTRA: &str = "ride-std::ext::prompt-extra";
pub const EXT_PROMPT_INGEST: &str = "ride-std::ext::prompt-ingest";
pub const EXT_INSTRUCTION: &str = "ride-std::ext::instruction";
pub const EXT_TURN_PREPARE: &str = "ride-std::ext::turn-prepare";
pub const EXT_PROVIDER_REQUEST: &str = "ride-std::ext::provider-request";
pub const EXT_TOOL_CATALOG: &str = "ride-std::ext::tool-catalog";
pub const EXT_TOOL_EXECUTE: &str = "ride-std::ext::tool-execute";
pub const EXT_COMPACTION_FACTS: &str = "ride-std::ext::compaction-facts";
pub const EXT_CONFIG_VALIDATE: &str = "ride-std::ext::config-validate";
pub const EXT_HTTP: &str = "ride-std::ext::http";
pub const EXT_SLASH_COMMANDS: &str = "ride-std::ext::slash-commands";
pub const EXT_SLASH_EXECUTE: &str = "ride-std::ext::slash-execute";
