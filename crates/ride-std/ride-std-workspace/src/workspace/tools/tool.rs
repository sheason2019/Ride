//! A tool as it runs, wherever that is, and what a call streams back. The
//! contract lives in `ride-std-core`, shared with the machine module; these
//! re-exports keep every path this crate spells.

pub use ride_std_core::tools::{Caller, Tool, ToolEvent, ToolOutputDelta, TypedTool};
