//! Bash: delegates command execution to the kernel host's `process.bash` stream
//! capability, forwarding real-time stdout/stderr increments and exit/cut status.

use crate::ride::kernel::process;
use crate::workspace::tools::ToolOutputDelta;
use futures::StreamExt;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct BashInput {
    pub command: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    Cut,
}

pub async fn run(
    command: &str,
    budget: Duration,
    out: UnboundedSender<ToolOutputDelta>,
    cwd: Option<std::path::PathBuf>,
) -> std::io::Result<Exit> {
    let mut stream = crate::platform::rt::bash_stream(process::BashRequest {
        command: command.to_string(),
        timeout_ms: u64::try_from(budget.as_millis()).unwrap_or(u64::MAX),
        cwd: cwd.map(|cwd| cwd.display().to_string()),
    });
    let mut exit = Exit::Cut;
    while let Some(item) = stream.next().await {
        match item.map_err(std::io::Error::other)? {
            process::BashEvent::Stdout(text) => {
                let _ = out.send(ToolOutputDelta::Stdout(text));
            }
            process::BashEvent::Stderr(text) => {
                let _ = out.send(ToolOutputDelta::Stderr(text));
            }
            process::BashEvent::Exit(code) => {
                exit = Exit::Code(code);
            }
            process::BashEvent::TimedOut => {
                exit = Exit::Cut;
            }
        }
    }
    Ok(exit)
}
