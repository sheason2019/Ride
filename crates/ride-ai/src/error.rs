use reqwest_eventsource::Error as EventSourceError;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum ProviderError {
    /// The request failed, was refused, or its stream broke. A refusal carries
    /// the response, whose status and body are the caller's to read.
    #[error(transparent)]
    Sse(#[from] Box<EventSourceError>),

    /// An event of the reply did not parse.
    #[error("unparsable event: {0}")]
    Parse(#[from] serde_json::Error),

    /// The provider reported an error inside the reply.
    #[error("{kind}: {message}")]
    Api { kind: String, message: String },
}
