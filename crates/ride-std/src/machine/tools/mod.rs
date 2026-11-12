//! Machine-local privileged tools (`host_fs` + `host_exec`).

mod dispatch_tool;

pub use dispatch_tool::{BashOutcome, ImageOutcome};
pub(crate) use dispatch_tool::{INSTRUCTIONS_TOOL, MAX_TIMEOUT, tools as dispatch_tools};
