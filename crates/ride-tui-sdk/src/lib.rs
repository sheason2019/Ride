//! Ride TUI Guest SDK: build WASM Ratatui views backed by `ride:ratatui@0.2.0`.

pub mod backend;
pub mod host_api;
pub mod types;
pub mod view;
pub mod wit_guest;

pub use backend::VirtualBackend;
pub use ratatui;
pub use types::{
    CellUpdate, CommandSpec, FramePatch, HostAction, KeyEvent, LogLevel, MouseEvent, Presentation,
    RouteMode, RoutePlacement, RouteSpec, Size, ThemePalette, TuiEvent,
};
pub use view::{RenderContext, TuiApp, TuiView};
pub use wit_guest::{register_command, register_topics};

#[cfg(target_arch = "wasm32")]
pub use wit_bindgen::rt::async_support::spawn_local;
#[cfg(target_arch = "wasm32")]
pub use wit_guest::{register_route, run_route_stream};
