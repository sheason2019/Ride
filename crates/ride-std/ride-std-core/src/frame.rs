//! The frame a slice channel speaks: the request under [`FRAME`], the reply
//! under [`RESPONSE`], and the moves every module makes on them.
//!
//! What is deliberately *not* here is the chain itself. A module's context and
//! its `emit` are generated from its own WIT bindings, so each crate supplies
//! them through [`Chain`] — one impl, written by [`impl_frame_chain!`] — and
//! the shapes and the rules stay here: what a reply looks like on the wire,
//! what an unanswered call means, and which bytes a caller's type is read
//! from. Two modules that spelled those separately would be two answers
//! waiting to disagree.
//!
//! Failures travel on the same path as replies: `emit` returns `Result<_,
//! String>` and that error is propagated to the caller verbatim. There is no
//! second error key on the chain to read back.

use serde::Serialize;
use serde::de::DeserializeOwned;
use std::future::Future;

/// Where a slice call's request rides on the chain.
pub const FRAME: &str = "frame";

/// Where an answer rides: the bytes a listener wrote back.
pub const RESPONSE: &str = "response";

/// Marks an emit as an event delivery rather than a call: a streaming event
/// pushed to a caller-named sink, never answered on the emitting chain. The
/// host reads this to keep routing the frame to the instance whose stream it
/// belongs to.
pub const CALLBACK: &str = "callback";

/// Marks a request that continues a conversation an instance now draining
/// opened, so the `next` chain also reaches the instance that can answer it.
pub const CONTINUE: &str = "continue";

/// Who a frame came from, when the host names the link it arrived on.
pub const PEER: &str = "peer";

/// Who a frame is for, when it names a peer rather than every live link.
pub const TO: &str = "to";

/// The channel only a host's socket transport listens on: where a module sends
/// a frame that has to leave the process.
pub const EGRESS: &str = "egress";

/// Marks an emit as an optional hook: when nobody declared the channel, the
/// host completes it as a no-op and leaves no `RESPONSE` on the chain.
pub const OPTIONAL: &str = "optional";

/// Where raw bytes ride alongside a JSON frame, for payloads that must not be
/// written through a temporary file to cross the guest boundary.
pub const BYTES: &str = "bytes";

/// One crate's chain: its own context, holding the values a frame is made of,
/// and the emit that sends them out.
///
/// The three methods are the whole of what a context does here, so the moves
/// built on them — [`emit_slice`] and [`emit_via`] — are written once. Which
/// context it is belongs to the crate: `wit-bindgen` generates one per module,
/// and [`impl_frame_chain!`] writes this impl over it.
pub trait Chain {
    /// Put one value of the frame on the context.
    fn set(&self, key: &str, value: &[u8]);

    /// Read one value back off it, when the chain wrote one.
    fn get(&self, key: &str) -> Option<Vec<u8>>;

    /// Emit what the context holds on `channel`. The future is `Send` because
    /// a caller may hand a frame out from a spawned task. An error here is the
    /// call's failure — there is nothing further to read off the chain.
    fn emit(&self, channel: String) -> impl Future<Output = Result<(), String>> + Send;

    /// Pass this frame down the onion to the next listener. A listener that
    /// contributes to a chain (an `unwind_chain`) starts here.
    fn next(&self) -> impl Future<Output = Result<(), String>> + Send;
}

/// One frame as its type: what every slice call starts with.
pub fn decode<C: DeserializeOwned>(frame: &[u8]) -> Result<C, String> {
    serde_json::from_slice(frame).map_err(|e| e.to_string())
}

/// One answer as the bytes the chain carries.
pub fn encode<C: Serialize>(value: &C) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|e| e.to_string())
}

/// Deserialize one request, await its core function, serialize the reply.
pub async fn call<C, F, Fut>(request: Vec<u8>, core: F) -> Result<Vec<u8>, String>
where
    C: DeserializeOwned + Serialize,
    F: FnOnce(C) -> Fut,
    Fut: Future<Output = Result<C, String>>,
{
    let input: C = decode(&request)?;
    encode(&core(input).await?)
}

/// One request of type `Q`, run through `core`, answered as `R`. The two are
/// separate types because an agent frame answers with something other than
/// what it was asked — a notice with an ack, an ask with the data it wanted.
pub async fn call_as<Q, R, F, Fut>(request: Vec<u8>, core: F) -> Result<Vec<u8>, String>
where
    Q: DeserializeOwned,
    R: Serialize,
    F: FnOnce(Q) -> Fut,
    Fut: Future<Output = Result<R, String>>,
{
    let input: Q = decode(&request)?;
    encode(&core(input).await?)
}

/// The frame a chain just delivered, and the link it arrived on: what every
/// module's `handle` reads before it routes.
///
/// Both are text the host wrote; a chain that wrote neither reads as empty,
/// which routes nothing rather than refusing a frame nobody sent.
pub fn arrived(chain: &impl Chain) -> (String, String) {
    let text = text_of(chain, FRAME);
    let peer = text_of(chain, PEER);
    (text, peer)
}

/// One value of the frame as the string it carries, when it carries one.
fn text_of(chain: &impl Chain, key: &str) -> String {
    chain
        .get(key)
        .and_then(|value| String::from_utf8(value).ok())
        .unwrap_or_default()
}

/// What a chain answered, read back as the caller's type.
///
/// A chain that wrote no reply is an unanswered call, not a successful empty
/// one — except on an optional hook, where no reply means no listener and the
/// caller's own value stands (see [`emit_optional_slice`]).
pub fn answer<C: DeserializeOwned>(channel: &str, response: Option<Vec<u8>>) -> Result<C, String> {
    let raw = response.ok_or_else(|| format!("channel `{channel}` wrote no response"))?;
    decode(&raw)
}

/// Ask a module's own slice, over the bus.
///
/// The frame goes out through the chain and the answer is read back off the
/// same one, so every listener between here and the slice sees it — which is
/// the point: an interceptor that patches a turn's model, or the prompt a turn
/// carries, can only patch what travels. A call made in process would open no
/// chain and reach no middleware.
pub async fn emit_slice<C>(channel: &str, request: &C, chain: &impl Chain) -> Result<C, String>
where
    C: Serialize + DeserializeOwned,
{
    let frame = encode(request)?;
    chain.set(FRAME, &frame);
    chain.emit(channel.to_string()).await?;
    answer(channel, chain.get(RESPONSE))
}

/// One request of type `Q` answered as a possibly different type `R`, over a
/// module's chain. The bare-JSON counterpart to [`emit_slice`] for callers
/// whose reply shape differs from the request's.
pub async fn call_channel<Q, R>(channel: &str, request: &Q, chain: &impl Chain) -> Result<R, String>
where
    Q: Serialize,
    R: DeserializeOwned,
{
    let frame = encode(request)?;
    chain.set(FRAME, &frame);
    chain.emit(channel.to_string()).await?;
    answer(channel, chain.get(RESPONSE))
}

/// Ask the optional extension hooks on `channel` to contribute to `payload`.
///
/// An extension point nobody subscribed to is not an error: the host sees the
/// [`OPTIONAL`] mark and completes the emit without a response, in which case
/// the caller's own value stands. When listeners answer, the accumulated value
/// comes back from `RESPONSE` — the same symmetric unwind every other
/// contributing channel uses.
pub async fn emit_optional_slice<T>(
    channel: &str,
    payload: &T,
    chain: &impl Chain,
) -> Result<T, String>
where
    T: Serialize + DeserializeOwned + Clone,
{
    let frame = encode(payload)?;
    chain.set(FRAME, &frame);
    chain.set(OPTIONAL, b"1");
    chain.emit(channel.to_string()).await?;
    match chain.get(RESPONSE) {
        Some(raw) => decode(&raw),
        None => Ok(payload.clone()),
    }
}

/// The same optional hook, with a response type different from the request's
/// and a caller-supplied fallback for the no-listener case. Used where the
/// reply carries a `handled` flag (an HTTP route a bundle may claim).
pub async fn emit_optional_as<Q, R>(
    channel: &str,
    request: &Q,
    fallback: R,
    chain: &impl Chain,
) -> Result<R, String>
where
    Q: Serialize,
    R: DeserializeOwned,
{
    let frame = encode(request)?;
    chain.set(FRAME, &frame);
    chain.set(OPTIONAL, b"1");
    chain.emit(channel.to_string()).await?;
    match chain.get(RESPONSE) {
        Some(raw) => decode(&raw),
        None => Ok(fallback),
    }
}

/// Write one listener's answer onto the chain. Every slice terminus ends this
/// way; spelling the bytes once keeps the reply shape identical across modules.
pub fn write_response<T: Serialize>(chain: &impl Chain, answer: &T) -> Result<(), String> {
    let bytes = serde_json::to_vec(answer).map_err(|e| e.to_string())?;
    chain.set(RESPONSE, &bytes);
    Ok(())
}

/// Push one event onto a caller-named sink, marked [`CALLBACK`] so the host
/// keeps routing it to the instance whose stream it belongs to. A callback is
/// delivered, never answered.
pub async fn emit_event<T: Serialize>(
    channel: &str,
    event: &T,
    chain: &impl Chain,
) -> Result<(), String> {
    let frame = serde_json::to_vec(event).map_err(|e| e.to_string())?;
    chain.set(FRAME, &frame);
    chain.set(CALLBACK, b"1");
    chain.emit(channel.to_string()).await
}

/// Pass a frame down the onion, then let this listener add its part to what
/// the inner listeners answered. Every contributing listener uses this same
/// symmetric shape: `next` first, read the accumulated value from `RESPONSE`
/// (or the original `FRAME` when nobody inner wrote one), change it, write it
/// back. That symmetry is what keeps a chain from overwriting its inner half,
/// the way the old tool-catalog listener could.
pub async fn unwind_chain<T, F>(chain: &impl Chain, mutate: F) -> Result<(), String>
where
    T: serde::Serialize + DeserializeOwned,
    F: FnOnce(&mut T),
{
    chain.next().await?;
    let raw = chain
        .get(RESPONSE)
        .or_else(|| chain.get(FRAME))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut value: T = serde_json::from_slice(&raw)
        .map_err(|e| format!("an onion frame was not its value: {e}"))?;
    mutate(&mut value);
    let bytes = serde_json::to_vec(&value)
        .map_err(|e| format!("an onion value could not be written back: {e}"))?;
    chain.set(RESPONSE, &bytes);
    Ok(())
}

/// Write a frame out of the process: `channel` and `frame` on the chain,
/// addressed to `to` when it names a peer, and answer whether it reached a
/// wire.
///
/// A peer that is gone says `false`, which is how the stream serving it learns
/// to stop.
pub async fn emit_via(channel: &str, to: Option<&str>, frame: &str, chain: &impl Chain) -> bool {
    chain.set(CHANNEL, channel.as_bytes());
    chain.set(FRAME, frame.as_bytes());
    if let Some(to) = to {
        chain.set(TO, to.as_bytes());
    }
    chain.emit(EGRESS.to_string()).await.is_ok()
}

/// The channel key of a frame that leaves the process: [`emit_via`] sets it
/// beside the frame, and a host's socket transport reads it to know where the
/// frame goes.
const CHANNEL: &str = "channel";

/// The [`Chain`] a crate's generated context *is*, and its emit.
///
/// `wit-bindgen` generates one `Context` per module, so this impl cannot be
/// shared by name — but its body is the same three lines in every module that
/// speaks the chain, and a module that drifted from them would be a frame the
/// rest of the split reads differently. The first argument is the crate's own
/// `Context`, the second the `emit` the same bindings generate beside it —
/// `crate::ride::kernel::ride_network_host::{Context, emit}` in every module.
#[macro_export]
macro_rules! impl_frame_chain {
    ($ctx:ty, $emit:path) => {
        impl $crate::frame::Chain for $ctx {
            fn set(&self, key: &str, value: &[u8]) {
                self.set_value(key, value);
            }

            fn get(&self, key: &str) -> Option<Vec<u8>> {
                self.get_value(key)
            }

            async fn emit(&self, channel: String) -> Result<(), String> {
                $emit(channel, self).await
            }

            async fn next(&self) -> Result<(), String> {
                <$ctx>::next(self).await
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct TestChain {
        values: std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>,
        failure: std::sync::Mutex<Option<String>>,
    }

    impl TestChain {
        fn failing(message: &str) -> Self {
            let chain = Self::default();
            *chain.failure.lock().unwrap() = Some(message.to_string());
            chain
        }
    }

    impl Chain for TestChain {
        fn set(&self, key: &str, value: &[u8]) {
            self.values
                .lock()
                .unwrap()
                .insert(key.to_string(), value.to_vec());
        }
        fn get(&self, key: &str) -> Option<Vec<u8>> {
            self.values.lock().unwrap().get(key).cloned()
        }
        async fn emit(&self, _channel: String) -> Result<(), String> {
            match self.failure.lock().unwrap().clone() {
                Some(message) => Err(message),
                None => Ok(()),
            }
        }
        async fn next(&self) -> Result<(), String> {
            Ok(())
        }
    }

    #[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
    struct Frame {
        #[serde(default)]
        instructions: Vec<String>,
    }

    #[test]
    fn emit_slice_propagates_a_chain_failure_verbatim() {
        let chain = TestChain::failing("no listener took the frame");
        let outcome: Result<Frame, String> = futures::executor::block_on(emit_slice(
            "ride-std::core::thing",
            &Frame::default(),
            &chain,
        ));
        assert_eq!(outcome.unwrap_err(), "no listener took the frame");
    }

    #[test]
    fn emit_optional_slice_propagates_a_chain_failure_verbatim() {
        let chain = TestChain::failing("the onion refused the frame");
        let outcome: Result<Frame, String> = futures::executor::block_on(emit_optional_slice(
            "ride-std::ext::thing",
            &Frame::default(),
            &chain,
        ));
        assert_eq!(outcome.unwrap_err(), "the onion refused the frame");
    }

    #[test]
    fn emit_slice_needs_an_answer() {
        let chain = TestChain::default();
        let outcome: Result<Frame, String> = futures::executor::block_on(emit_slice(
            "ride-std::core::thing",
            &Frame::default(),
            &chain,
        ));
        assert_eq!(
            outcome.unwrap_err(),
            "channel `ride-std::core::thing` wrote no response"
        );
    }

    #[test]
    fn an_optional_slice_falls_back_when_nobody_answered() {
        let chain = TestChain::default();
        let payload = Frame {
            instructions: vec!["original".into()],
        };
        let outcome: Result<Frame, String> = futures::executor::block_on(emit_optional_slice(
            "ride-std::ext::thing",
            &payload,
            &chain,
        ));
        assert_eq!(outcome.unwrap().instructions, vec!["original"]);
    }

    #[test]
    fn unwind_starts_from_the_initial_frame_and_each_listener_appends() {
        let chain = TestChain::default();
        chain.set(
            FRAME,
            serde_json::to_vec(&Frame {
                instructions: vec![],
            })
            .unwrap()
            .as_slice(),
        );
        futures::executor::block_on(unwind_chain(&chain, |f: &mut Frame| {
            f.instructions.push("workspace".into())
        }))
        .unwrap();
        futures::executor::block_on(unwind_chain(&chain, |f: &mut Frame| {
            f.instructions.push("machine".into())
        }))
        .unwrap();
        let written = chain.get(RESPONSE).unwrap();
        let frame: Frame = serde_json::from_slice(&written).unwrap();
        assert_eq!(frame.instructions, vec!["workspace", "machine"]);
    }

    #[test]
    fn unwind_reads_the_inner_response_not_the_original_frame() {
        let chain = TestChain::default();
        chain.set(
            FRAME,
            serde_json::to_vec(&Frame {
                instructions: vec!["original".into()],
            })
            .unwrap()
            .as_slice(),
        );
        // An inner listener already wrote a response with its own contribution.
        chain.set(
            RESPONSE,
            serde_json::to_vec(&Frame {
                instructions: vec!["inner".into()],
            })
            .unwrap()
            .as_slice(),
        );
        futures::executor::block_on(unwind_chain(&chain, |f: &mut Frame| {
            f.instructions.push("outer".into())
        }))
        .unwrap();
        let frame: Frame = serde_json::from_slice(&chain.get(RESPONSE).unwrap()).unwrap();
        assert_eq!(
            frame.instructions,
            vec!["inner", "outer"],
            "the original frame is not used once a response exists"
        );
    }
}
