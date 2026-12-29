//! Host extensions (`ride:ratatui@0.1.2`), route registry, DOM resource host,
//! and clipboard/router command types.

mod dom_host;
pub mod extension;
mod extension_conv;
pub mod proxy;

pub use dom_host::{HostNode, HostSurface};
pub(crate) use extension::fast_ack_budget;
pub use extension::{
    DispatchOutcome, InFlightAck, RegisteredRouteEntry, RouteHandle, SurfaceSession,
    TuiHostExtension, TuiRouteRegistry, create_tui_extension,
};
pub use proxy::{HostServices, RouterCommand, SandboxLimits};
