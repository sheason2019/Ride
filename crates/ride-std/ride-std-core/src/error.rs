//! Provider errors, as the wire translation layer reports them.

use thiserror::Error;

#[derive(Error, Debug)]
pub enum ProviderError {
    /// A transport error reported across the kernel bus.
    #[error("{0}")]
    Transport(String),

    /// An event of the reply did not parse.
    #[error("unparsable event: {0}")]
    Parse(#[from] serde_json::Error),

    /// The provider reported an error inside the reply.
    #[error("{kind}: {message}")]
    Api { kind: String, message: String },
}
