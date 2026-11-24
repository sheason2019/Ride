//! The agent engine's contracts, as the workspace spells them. The
//! vocabulary and the recovery helpers live in `ride-std-core`; the loop that
//! runs them is now part of this crate, and what the workspace owns of the
//! engine is the store side — the entries' row conversions and the hosts the
//! turn's events land on.

pub use ride_std_core::engine::{
    AgentError, Ask, Body, BootMode, Change, ChangeRecord, Compaction, CompactionConfig, Entry,
    Event, Notice, PlaceImage, Queued, RecoveryAction, ResolveImage, State, Status, any_read,
    interrupted, interrupted_preserving_output, last_prompt, owed, owed_after_tool_results, render,
};
