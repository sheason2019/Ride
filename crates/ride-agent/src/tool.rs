//! What the model can call.

use futures::future::BoxFuture;
use ride_ai::ContentBlock;
use serde_json::Value;
use std::error::Error;

/// What a call answers: what the model reads, or the failure whose message it
/// reads instead.
pub type Answer = Result<Vec<ContentBlock>, Box<dyn Error + Send + Sync>>;

pub trait Tool: Send + Sync {
    /// The tool as the model sees it.
    fn spec(&self) -> ride_ai::Tool;

    /// Runs the call `id`.
    fn call(&self, id: &str, input: Value) -> BoxFuture<'_, Answer>;
}
