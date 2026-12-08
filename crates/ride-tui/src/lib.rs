//! Pure Rust two-tier thin router TUI host shell + Wasmtime 51 cell compositor.

pub mod app;
pub mod platform;
pub mod runtime;
pub mod screens;
pub mod shell;
pub mod terminal;

pub use app::{TuiAppHost, run_connect};
pub use platform::{ClipboardProvider, MemoryClipboard, SystemClipboard};
pub use runtime::SandboxLimits;
pub use terminal::HostInput;
