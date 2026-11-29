//! The loop's one question about what to say: it asks the instructions
//! module for the prompt a turn runs on, and knows nothing of how the prompt
//! is made — which files are read, who adds a paragraph, what order they
//! stand in.

use crate::ride::kernel::ride_network_host::{self, Context};
use crate::ride::std_protocol::ext::MakeInstructionFrame;
use ride_std_conversation::wit::ride::std_protocol::types::{ContentBlock, Prompt, Role};

/// Where the host reads what a call carries, and writes what answers it.
const FRAME: &str = "frame";
const RESPONSE: &str = "response";
const MAKE_INSTRUCTION: &str = "ride-std::agent::make-instruction";

/// The system prompt for this agent, as the one `Role::System` prompt the
/// model is handed.
pub(crate) async fn system_prompt(
    agent_id: &str,
    subagent: bool,
    context_window: Option<u32>,
) -> Result<Prompt, String> {
    let request = MakeInstructionFrame {
        agent_id: agent_id.to_string(),
        subagent,
        context_window,
        sections: Vec::new(),
        prompt: String::new(),
    };
    let bytes = serde_json::to_vec(&request).map_err(|err| err.to_string())?;
    let ctx = Context::new();
    ctx.set_value(FRAME, bytes.as_slice());
    ride_network_host::emit(MAKE_INSTRUCTION.to_string(), &ctx).await?;
    let reply = ctx
        .get_value(RESPONSE)
        .ok_or_else(|| "the instructions module wrote no response".to_string())?;
    let frame: MakeInstructionFrame = serde_json::from_slice(&reply)
        .map_err(|err| format!("the instructions did not parse: {err}"))?;
    if frame.prompt.is_empty() {
        return Err("the instructions module answered without a prompt".to_string());
    }
    Ok(Prompt::new(
        Role::System,
        vec![ContentBlock::Text(frame.prompt)],
    ))
}
