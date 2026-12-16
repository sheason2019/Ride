//! Host extensions (`ride:ratatui@0.3.0`), route registry, DOM resource host,
//! host-API proxy helpers, and shared topic bus.

mod dom_host;
pub mod extension;
mod extension_conv;
pub mod proxy;
pub mod topics;

pub use dom_host::{HostNode, HostSurface};
pub use extension::{
    RegisteredCommandEntry, RegisteredRouteEntry, RouteHandle, SurfaceSession, TuiHostExtension,
    TuiRouteRegistry, create_tui_extension,
};
pub use proxy::{HostServices, RouterCommand, SandboxLimits, StreamWake, check_topic_cap};
pub use topics::TopicBus;
