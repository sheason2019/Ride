//! The dispatch wire, both ends of it: a call leaves as the `ToolExecuteFrame`
//! itself, on the `dispatch` channel, addressed to the uid of the machine it
//! names; that machine runs it with the tools a local call gets and answers
//! with the frame as it ended. `call_id` is the task id. Who owes what — the
//! server's table of calls out to a machine — is the server's; what travels
//! is here.

use crate::ride::kernel::ride_network_host::{self, Context};
use crate::ride::std_agent::agent::ToolExecuteFrame;

/// The channel a dispatch travels on, in both directions.
pub const CHANNEL: &str = "dispatch";

/// Send `frame` to `to` on the dispatch channel; whether a wire took it.
pub async fn send(to: &str, frame: &ToolExecuteFrame) -> bool {
    let ctx = Context::new();
    ctx.set_value("channel", CHANNEL.as_bytes());
    ctx.set_value("to", to.as_bytes());
    ctx.set_value(
        "frame",
        serde_json::to_vec(frame).unwrap_or_default().as_slice(),
    );
    ride_network_host::emit("egress".to_string(), &ctx)
        .await
        .is_ok()
}

/// A call that reached this machine: run it here, with the tools a local call
/// gets, and send `peer` the frame it ended as.
pub async fn answer_call(peer: &str, frame: ToolExecuteFrame) {
    let answer = crate::run_local(frame).await;
    send(peer, &answer).await;
}
