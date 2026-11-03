//! A stateful agent that runs on its own. It is a task, the one writer of
//! its state, driven through an [`Agent`] handle. Its host plugs in where it
//! keeps the history, a [`Store`], which the agent hands each change before
//! the change takes effect; and what hears everything that happens, an
//! [`Observer`]. Without either it keeps and tells nothing, and runs all the
//! same.

mod agent;
mod entry;
mod error;
mod event;
mod slot;
mod tool;

pub use agent::{Agent, AgentConfig, CompactionConfig, PlaceImage, ResolveImage, Status, View};
pub use entry::{Body, Compaction, Control, ControlAction, Entry, Notice, State, render};
pub use error::AgentError;
pub use event::{Ask, Change, Event, Queued};
pub use slot::{Observer, Store};
pub use tool::{Answer, Tool};
