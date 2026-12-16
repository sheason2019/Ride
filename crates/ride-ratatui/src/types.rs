//! Host protocol types matching WIT `ride:ratatui@0.3.0`.

use serde::{Deserialize, Serialize};

pub const MOD_SHIFT: u8 = 1 << 0;
pub const MOD_CTRL: u8 = 1 << 1;
pub const MOD_ALT: u8 = 1 << 2;
pub const MOD_SUPER: u8 = 1 << 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutePlacement {
    TopBar,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presentation {
    Page,
    Modal,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteMode {
    #[default]
    Page,
    Modal,
    SplitPane,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostAction {
    OpenManager,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Size {
    pub width: u16,
    pub height: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountInfo {
    pub route_path: String,
    pub params_json: Option<String>,
    pub mode: RouteMode,
    pub size: Size,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewportRange {
    pub id: String,
    pub start: u32,
    pub end: u32,
    pub total: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyEvent {
    pub code: String,
    pub modifiers: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MouseEvent {
    pub kind: String,
    pub button: String,
    pub x: u16,
    pub y: u16,
    pub modifiers: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiEvent {
    Mount(MountInfo),
    Activate(Option<String>),
    Deactivate,
    Resize(Size),
    Key(KeyEvent),
    Paste(String),
    Mouse(MouseEvent),
    Change { id: String, value: String },
    Submit { id: String, value: String },
    Select { id: String, index: u32 },
    ActivateItem { id: String, index: u32 },
    Toggle { id: String, collapsed: bool },
    ViewportChanged(ViewportRange),
    StreamData { sub_id: u64, payload_json: String },
    TopicChanged { topic: String, payload_json: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteSpec {
    pub path: String,
    pub label: String,
    pub placement: RoutePlacement,
    pub presentation: Presentation,
    pub order: i32,
    pub is_default: bool,
    pub hide_chrome: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSpec {
    pub id: String,
    pub label: String,
    pub route_path: String,
    pub presentation: Presentation,
}
