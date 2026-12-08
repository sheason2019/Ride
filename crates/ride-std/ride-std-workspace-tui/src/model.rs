//! Minimal DTOs for `ride-std-workspace-tui` (agents + dispatch targets).

use serde::Deserialize;

pub const CLIENT_BUNDLE: &str = "ride-std";
pub const CLIENT_MODULE: &str = "ride-std-client";
pub const DISPATCH_MODULE: &str = "ride-std-dispatch-server";
pub const CHAT_ROUTE: &str = "/m/ride-std/ride-std-chat/chat";
pub const TOPIC_ACTIVE_AGENT: &str = "ride-std.active-agent";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct WorkspaceAgent {
    pub id: String,
    pub name: String,
    pub model: Option<String>,
    pub parent_id: Option<String>,
    pub state_label: String,
    pub time_label: String,
    pub context_label: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct WorkspaceSnapshot {
    pub agents: Vec<WorkspaceAgent>,
    pub selected: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MachineEntry {
    pub id: String,
    pub name: String,
    pub host: String,
    pub os: String,
    pub arch: String,
    pub status: String,
    pub online: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MachinesReply {
    pub machines: Vec<MachineEntry>,
}
