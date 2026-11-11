//! Bash: delegates command execution to the kernel host's `"sys.bash"` stream
//! capability, forwarding real-time stdout/stderr increments and exit/cut status.

use crate::host_io::WireBashRequest;
use crate::runtime::tools::ToolOutputDelta;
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
    let mut stream = crate::rt::bash_stream(WireBashRequest {
        command: command.to_string(),
        timeout_ms: u64::try_from(budget.as_millis()).unwrap_or(u64::MAX),
        cwd,
    });
    let mut exit = Exit::Cut;
    while let Some(item) = stream.next().await {
        let frame = item.map_err(std::io::Error::other)?;
        match frame.head.as_str() {
            "stdout" => {
                let _ = out.send(ToolOutputDelta::Stdout(
                    String::from_utf8_lossy(&frame.body).into_owned(),
                ));
            }
            "stderr" => {
                let _ = out.send(ToolOutputDelta::Stderr(
                    String::from_utf8_lossy(&frame.body).into_owned(),
                ));
            }
            "exit" => {
                let code = std::str::from_utf8(&frame.body)
                    .ok()
                    .and_then(|s| s.parse::<i32>().ok())
                    .unwrap_or(-1);
                exit = Exit::Code(code);
            }
            "cut" => {
                exit = Exit::Cut;
            }
            _ => {}
        }
    }
    Ok(exit)
}
