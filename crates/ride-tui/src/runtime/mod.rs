//! Host extensions (`ride:ratatui@0.2.0`), route registry, host-API proxy helpers,
//! offscreen compositor, and shared topic bus.

pub mod compositor;
pub mod extension;
mod extension_conv;
pub mod proxy;
pub mod topics;

pub use compositor::{apply_frame_patch, composite_into, place_cursor, render_error_pane};
pub use extension::{
    RatatuiHostExtension, RegisteredCommandEntry, RegisteredRouteEntry, RouteHandle,
    TuiRouteRegistry, create_tui_extension,
};
pub use proxy::{HostServices, RouterCommand, SandboxLimits, StreamWake, check_topic_cap};
pub use topics::TopicBus;
