//! DTOs for `ride-std-workspace` (`/workspace`: top-level sessions + dispatch summary).

use serde::Deserialize;

pub const CLIENT_TARGET: &str = "interface:ghcr.io/sheason2019/ride-api/client";
pub const DISPATCH_TARGET: &str = "interface:ghcr.io/sheason2019/ride-api/dispatch";
pub const CHAT_ROUTE: &str = "/m/interface:ghcr.io/sheason2019/ride-api/chat/chat";
pub const TOPIC_ACTIVE_AGENT: &str = "ride-std.active-agent";
pub const TOPIC_PENDING_MODEL: &str = "ride-std.pending-model";

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct WorkspaceAgent {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct MachineEntry {
    pub machine: String,
    pub id: String,
    pub name: String,
    pub host: String,
    pub os: String,
    pub arch: String,
    pub status: String,
    pub online: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MachinesReply {
    pub machines: Vec<MachineEntry>,
}

pub fn translate_state(label: &str) -> &str {
    match label {
        "idle" => "空闲",
        "answering" => "回复中",
        "compacting" => "压缩中",
        "interrupted" => "已中断",
        "failed" => "失败",
        other => other,
    }
}
