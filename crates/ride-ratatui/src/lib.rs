//! Declarative Terminal DOM engine and two-tier Ratatui/taffy host shell
//! for Ride (`ride:ratatui@0.3.0`).

pub mod app;
pub mod engine;
pub mod platform;
pub mod runtime;
pub mod screens;
pub mod shell;
pub mod terminal;
pub mod types;

pub use app::{TuiAppHost, run_connect};
pub use platform::{ClipboardProvider, MemoryClipboard, SystemClipboard};
pub use runtime::SandboxLimits;
pub use terminal::HostInput;
