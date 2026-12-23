//! Bash: delegates command execution to the kernel host's `process.spawn` stream
//! capability, forwarding real-time stdout/stderr increments and exit/cut status.

use crate::ride::kernel::process;
use crate::ride::std_agent::ext::{ToolOutputDelta, ToolOutputEvent};
use crate::ride::std_provider::types::ContentBlock;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct BashInput {
    pub command: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

const MAX_STREAM_BYTES: usize = 64 * 1024;
/// The longest a command may name for itself.
pub const MAX_TIMEOUT: Duration = Duration::from_secs(300);

/// What a command did: its exit code and both streams.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct BashOutcome {
    /// -1 for a command that was cut.
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    /// Cut at its budget.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

fn truncate(text: String) -> String {
    const MAX_STREAM_CHARS: usize = 16_000;
    let total = text.chars().count();
    if total <= MAX_STREAM_CHARS {
        return text;
    }
    let cut = text
        .char_indices()
        .nth(MAX_STREAM_CHARS)
        .map_or(text.len(), |(at, _)| at);
    format!(
        "{}\n\n[... {} more characters truncated]",
        &text[..cut],
        total - MAX_STREAM_CHARS
    )
}

fn shell_for(command: &str) -> (&'static str, Vec<String>) {
    #[cfg(target_arch = "wasm32")]
    let windows = crate::ride::kernel::sys::env().os == "windows";
    #[cfg(not(target_arch = "wasm32"))]
    let windows = cfg!(target_os = "windows");
    if windows {
        (
            "powershell",
            vec![
                "-NoProfile".to_string(),
                "-NoLogo".to_string(),
                "-Command".to_string(),
                command.to_string(),
            ],
        )
    } else {
        ("sh", vec!["-c".to_string(), command.to_string()])
    }
}

/// One `bash` call: spawn the shell on the host, stream every increment as
/// it happens, then answer with the whole outcome — read directly off the
/// host's event stream on this one task, no intermediate handoffs.
pub(crate) async fn execute(
    cwd: Option<std::path::PathBuf>,
    input: BashInput,
    agent_id: &str,
    call_id: &str,
    output_sink: Option<&str>,
    on_output: Option<&dyn Fn(ToolOutputEvent) -> bool>,
    cancel_delivery: Option<&crate::ride::kernel::bus::Delivery>,
) -> Result<Vec<ContentBlock>, String> {
    let fs_cwd = cwd.as_deref().map(super::host_fs_path);
    if let Some(fs_cwd) = &fs_cwd
        && !fs_cwd.is_dir()
    {
        let shown = super::tools_files::unmap_host_path(fs_cwd.as_path())
            .display()
            .to_string();
        return Err(format!("directory {shown} does not exist"));
    }
    let budget = input
        .timeout_ms
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(10))
        .clamp(Duration::from_millis(1), MAX_TIMEOUT);
    let (shell, args) = shell_for(&input.command);
    let req = process::SpawnRequest {
        command: shell.to_string(),
        args,
        env: std::collections::BTreeMap::new(),
        cwd: cwd.as_deref().map(|cwd| {
            super::tools_files::unmap_host_path(cwd)
                .display()
                .to_string()
        }),
    };
    let mut stream = process::spawn(req, None).await.map_err(|err| match err {
        process::SpawnError::Forbidden(message) | process::SpawnError::Failed(message) => message,
    })?;
    let started = std::time::Instant::now();
    let mut stdout = String::new();
    let mut stderr = String::new();
    let mut out_kept = 0usize;
    let mut err_kept = 0usize;
    let mut exit_code: Option<i32> = None;
    let mut cancelled = std::pin::pin!(async {
        match cancel_delivery {
            Some(d) => d.wait_cancelled().await,
            None => std::future::pending::<()>().await,
        }
    });
    loop {
        let remaining = budget.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            break;
        }
        let next = std::pin::pin!(stream.next());
        let timer = std::pin::pin!(crate::wasi::clocks::monotonic_clock::wait_for(
            u64::try_from(remaining.as_nanos()).unwrap_or(u64::MAX)
        ));
        let item =
            match futures::future::select(futures::future::select(next, timer), cancelled.as_mut())
                .await
            {
                futures::future::Either::Left((
                    futures::future::Either::Left((Some(item), _)),
                    _,
                )) => item,
                _ => break,
            };
        match item {
            process::ProcessEvent::Stdout(text) => {
                if out_kept < MAX_STREAM_BYTES {
                    out_kept += text.len();
                    stdout.push_str(&text);
                    emit_delta(
                        agent_id,
                        call_id,
                        output_sink,
                        on_output,
                        ToolOutputDelta::Stdout(text),
                    )
                    .await;
                }
            }
            process::ProcessEvent::Stderr(text) => {
                if err_kept < MAX_STREAM_BYTES {
                    err_kept += text.len();
                    stderr.push_str(&text);
                    emit_delta(
                        agent_id,
                        call_id,
                        output_sink,
                        on_output,
                        ToolOutputDelta::Stderr(text),
                    )
                    .await;
                }
            }
            process::ProcessEvent::Exit(code) => {
                exit_code = Some(code);
                break;
            }
        }
    }
    let outcome = BashOutcome {
        exit_code: exit_code.unwrap_or(-1),
        cut: exit_code.is_none(),
        stdout: truncate(stdout),
        stderr: truncate(stderr),
    };
    let envelope = serde_json::to_string(&outcome).unwrap_or_else(|_| "[]".into());
    if outcome.exit_code == 0 && !outcome.cut {
        Ok(vec![ContentBlock::Text(envelope)])
    } else {
        Err(envelope)
    }
}

async fn emit_delta(
    agent_id: &str,
    call_id: &str,
    output_sink: Option<&str>,
    on_output: Option<&dyn Fn(ToolOutputEvent) -> bool>,
    delta: ToolOutputDelta,
) {
    let Some(sink) = output_sink else {
        return;
    };
    let event = ToolOutputEvent {
        agent_id: agent_id.to_string(),
        call_id: call_id.to_string(),
        delta,
    };
    if let Some(cb) = on_output {
        let _ = cb(event);
    } else {
        crate::tool_types::emit_tool_output(sink, &event).await;
    }
}
