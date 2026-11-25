//! Provider streaming over the kernel bus: the provider client the turn loop
//! runs on, implemented on top of `ride_std_provider.wasm`.
//!
//! [`AiProvider::stream`] opens a stream on `ride-std::provider::stream`,
//! registers a local reader under the stream id, and hands the caller a
//! channel-fed stream. The packets travel the other way: the provider
//! module pushes `ProviderStreamEvent` envelopes onto
//! `ride-std::workspace::provider-delta`, the listener here routes them into
//! the reader by stream id, and the loop folds deltas exactly as it did when
//! the HTTP was in this crate. Dropping the stream cancels the turn: the guard
//! spawns a fire-and-forget `ride-std::provider::cancel`.

use std::collections::HashMap;
use std::error::Error;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use crate::ride::std_protocol::provider::{
    ProviderCancelRequest, ProviderError, ProviderStreamEvent,
};
use futures::stream::BoxStream;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use uuid::Uuid;

use crate::ride::kernel::ride_network_host::{self, Context};

// The pure DTOs live in `ride-std-core`; these re-exports keep every
// `crate::ai::*` name the rest of this crate spells.
use ride_std_conversation::wit::ride::std_protocol::types::{
    ModelConfig, Prompt, PromptDelta, ProviderConfig, ToolSpec,
};

/// Ask the provider module for one stream.
const STREAM_CHANNEL: &str = ride_std_core::channels::PROVIDER_STREAM;
/// Give one back: the drop of a stream is the cancel of a turn.
const CANCEL_CHANNEL: &str = ride_std_core::channels::PROVIDER_CANCEL;
/// Where a stream's packets come back: this module's own listener.
const DELTA_CHANNEL: &str = ride_std_core::channels::PROVIDER_DELTA;

/// The frame keys, the host's own, spelled once here.
const FRAME: &str = "frame";

/// One open stream: the sender the delta listener feeds, and whether the
/// stream has said its goodbye (a done packet, or the failure that ended
/// it). The receiver is the engine's stream.
struct StreamSink {
    tx: UnboundedSender<Result<PromptDelta, String>>,
    done: Arc<AtomicBool>,
}

/// A stream that ends — done packet, refusal, or the stream handler's EOF —
/// takes its entry with it.
type StreamReaders = HashMap<String, StreamSink>;

static STREAMS: LazyLock<Mutex<StreamReaders>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub struct AiProvider {
    endpoint: ProviderConfig,
}

/// The `ride-std::provider::stream` frame as the provider reads it, built
/// from borrows: the turn's messages and tools travel from the request into
/// the frame as they stand, so no round clones the conversation to ask for a
/// stream.
#[derive(serde::Serialize)]
struct StreamFrame<'a> {
    stream_id: &'a str,
    session_id: &'a str,
    provider: &'a ProviderConfig,
    model: &'a ModelConfig,
    prompts: &'a [Prompt],
    tools: &'a [ToolSpec],
    disable_tools: bool,
    sink_channel: &'a str,
}

impl AiProvider {
    pub fn new(endpoint: ProviderConfig) -> Self {
        Self { endpoint }
    }
}

impl AiProvider {
    pub fn stream(
        &self,
        model: &ModelConfig,
        session: &str,
        prompts: &[Prompt],
        tools: &[ToolSpec],
        disable_tools: bool,
    ) -> BoxStream<'static, Result<PromptDelta, Box<dyn Error + Send + Sync>>> {
        let stream_id = Uuid::now_v7().to_string();
        let (tx, mut rx) = unbounded_channel();
        let done = Arc::new(AtomicBool::new(false));
        STREAMS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                stream_id.clone(),
                StreamSink {
                    tx,
                    done: done.clone(),
                },
            );
        let request = StreamFrame {
            stream_id: &stream_id,
            session_id: session,
            provider: &self.endpoint,
            model,
            prompts,
            tools,
            disable_tools,
            // Where this module reads the stream: its own listener, named
            // here so the provider needs no opinion about who its consumer is.
            sink_channel: DELTA_CHANNEL,
        };
        let frame = match serde_json::to_vec(&request) {
            Ok(frame) => frame,
            Err(err) => {
                // These DTOs cannot fail to serialize; if one ever does, the
                // reader learns of it and the stream is over before it began.
                if let Some(sink) = STREAMS
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .get(&stream_id)
                {
                    let _ = sink.tx.send(Err(err.to_string()));
                }
                return Box::pin(async_stream::try_stream! {
                    let _cancel = CancelOnDrop(stream_id, done);
                    while let Some(item) = rx.recv().await {
                        match item {
                            Ok(delta) => yield delta,
                            Err(err) => Err(Box::new(StreamFailure(err)) as Box<dyn Error + Send + Sync>)?,
                        }
                    }
                });
            }
        };
        let opened = stream_id.clone();
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            let ctx = Context::new();
            ctx.set_value(FRAME, frame.as_slice());
            // The emit returns when the provider's stream handler does —
            // the EOF of this stream, whatever became of it. A goodbye
            // already reached the reader (done or failure); without one the
            // stream was cut off — a cancel, a dying module — and the turn
            // must hear that as the failure it is, never as a completed
            // answer.
            let _ = ride_network_host::emit(STREAM_CHANNEL.to_string(), &ctx).await;
            let sink = STREAMS
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&opened);
            if let Some(sink) = sink
                && !sink.done.swap(true, Ordering::SeqCst)
            {
                let _ = sink.tx.send(Err(
                    "the provider stream ended without its goodbye".to_string()
                ));
            }
        }));
        Box::pin(async_stream::try_stream! {
            let _cancel = CancelOnDrop(stream_id, done);
            while let Some(item) = rx.recv().await {
                match item {
                    Ok(delta) => yield delta,
                    Err(err) => Err(Box::new(StreamFailure(err)) as Box<dyn Error + Send + Sync>)?,
                }
            }
        })
    }
}

/// A stream refusal, as the engine's error type: the provider's message,
/// boxed under the trait object the turn loop reads.
#[derive(Debug)]
struct StreamFailure(String);
impl std::fmt::Display for StreamFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

/// The provider's own error vocabulary has no `Display`; the turn loop only
/// reads text, so flatten it here, once, without dropping a variant's message.
fn provider_error_message(error: ProviderError) -> String {
    match error {
        ProviderError::InvalidRequest(message)
        | ProviderError::Upstream(message)
        | ProviderError::Refused(message)
        | ProviderError::Internal(message) => message,
        ProviderError::CutOff => "the provider stream ended without its goodbye".to_string(),
    }
}

impl std::error::Error for StreamFailure {}

/// Cancels the stream when the loop drops it mid-turn — the interrupt path —
/// by telling the provider module to stop between frames. A stream that said
/// its goodbye (`done`) needs no cancel: sending one after the provider has
/// already closed would only disturb the next turn's work.
struct CancelOnDrop(String, Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.1.load(Ordering::Acquire) {
            return;
        }
        let request = ProviderCancelRequest {
            stream_id: self.0.clone(),
        };
        let Ok(frame) = serde_json::to_vec(&request) else {
            return;
        };
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            let ctx = Context::new();
            ctx.set_value(FRAME, frame.as_slice());
            let _ = ride_network_host::emit(CANCEL_CHANNEL.to_string(), &ctx).await;
        }));
    }
}

/// The listener half, behind the `ride-std::workspace::provider-delta` channel:
/// route one event envelope into the reader its stream id names. A `done`
/// event ends the stream after its last delta; a failure ends it with the
/// error.
pub(crate) async fn provider_delta(frame: &[u8]) {
    let event: ProviderStreamEvent = match serde_json::from_slice(frame) {
        Ok(event) => event,
        Err(_) => return,
    };
    // One frame's deltas folded in the order the frame carried them, so a
    // batch and the single packets it replaces read the same way downstream.
    let (stream_id, items, done) = match event {
        ProviderStreamEvent::Delta(packet) => {
            let done = packet.done;
            (packet.stream_id, vec![Ok(packet.delta)], done)
        }
        ProviderStreamEvent::Batch(packets) => {
            let stream_id = packets
                .first()
                .map_or_else(String::new, |packet| packet.stream_id.clone());
            let done = packets.iter().any(|packet| packet.done);
            let items = packets.into_iter().map(|packet| Ok(packet.delta)).collect();
            (stream_id, items, done)
        }
        ProviderStreamEvent::Failed(failure) => (
            failure.stream_id,
            vec![Err(provider_error_message(failure.error))],
            true,
        ),
    };
    {
        let mut streams = STREAMS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(sink) = streams.get(&stream_id) {
            for item in items {
                let _ = sink.tx.send(item);
            }
            if done {
                sink.done.store(true, Ordering::SeqCst);
            }
        }
        if done {
            streams.remove(&stream_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_protocol::provider::ProviderStreamRequest;
    use ride_std_conversation::wit::ride::std_protocol::types::{ApiType, Role};

    /// The borrowed frame is the request the provider reads: a field added to
    /// one side without the other would otherwise compile on both and be
    /// dropped on the wire.
    /// The provider and the workspace each generate their own binding of
    /// `ProviderStreamEvent`; a field or variant renamed on one side would
    /// otherwise compile and silently drop every stream failure.
    #[test]
    fn a_failed_stream_event_survives_the_wire() {
        for error in [
            ProviderError::Upstream("upstream went away".to_string()),
            ProviderError::Refused("no sink channel".to_string()),
        ] {
            let event = ProviderStreamEvent::Failed(
                crate::ride::std_protocol::provider::ProviderStreamFailure {
                    stream_id: "stream-7".to_string(),
                    error,
                },
            );
            let bytes = serde_json::to_vec(&event).unwrap();
            let decoded: ProviderStreamEvent = serde_json::from_slice(&bytes).unwrap();
            let ProviderStreamEvent::Failed(failure) = decoded else {
                panic!("the failure variant was read as a delta");
            };
            assert_eq!(failure.stream_id, "stream-7");
            assert!(!provider_error_message(failure.error).is_empty());
        }
    }

    #[test]
    fn the_borrowed_frame_reads_back_as_the_provider_request() {
        let endpoint = ProviderConfig {
            api_type: ApiType::AnthropicMessages,
            base_url: "http://example.invalid".into(),
            api_key: "key".into(),
            auth_style: ride_std_conversation::wit::ride::std_protocol::types::AuthStyle::default(),
        };
        let model = ModelConfig {
            id: "m".into(),
            max_output_tokens: 1024,
            effort: None,
        };
        let prompts = vec![Prompt::new(Role::User, Vec::new())];
        let tools: Vec<ToolSpec> = Vec::new();
        let frame = StreamFrame {
            stream_id: "stream",
            session_id: "agent",
            provider: &endpoint,
            model: &model,
            prompts: &prompts,
            tools: &tools,
            disable_tools: true,
            sink_channel: DELTA_CHANNEL,
        };
        let request: ProviderStreamRequest =
            serde_json::from_slice(&serde_json::to_vec(&frame).expect("the frame is JSON"))
                .expect("the provider reads the frame");
        assert_eq!(request.stream_id, "stream");
        assert_eq!(request.session_id, "agent");
        assert_eq!(request.provider, endpoint);
        assert_eq!(request.model, model);
        assert_eq!(request.prompts, prompts);
        assert!(request.tools.is_empty());
        assert!(request.disable_tools);
        assert_eq!(request.sink_channel, DELTA_CHANNEL);
    }
}
