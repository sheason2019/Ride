//! Bash: delegates command execution to the kernel host's `process.spawn` stream
//! capability, forwarding real-time stdout/stderr increments and exit/cut status.

use crate::ride::kernel::process;
use crate::ride::kernel::ride_network_host::{self, Context};
use crate::ride::std_provider::types::ContentBlock;
use crate::ride::std_workspace::ext::{ToolOutputDelta, ToolOutputEvent};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Whether a POSIX `sh` is installed on the host: the script the model writes
/// is sh syntax, so it is the shell of choice wherever it exists. Resolved
/// once from the PATH and kept.
fn sh_available() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        crate::ride::kernel::sys::env().os != "windows"
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        static SH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *SH.get_or_init(|| {
            let Some(path) = std::env::var_os("PATH") else {
                return false;
            };
            std::env::split_paths(&path).any(|dir| {
                if !dir.is_absolute() {
                    return false;
                }
                dir.join("sh").is_file() || dir.join("sh.exe").is_file()
            })
        })
    }
}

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
    if sh_available() {
        ("sh", vec!["-c".to_string(), command.to_string()])
    } else if crate::ride::kernel::sys::env().os == "windows" {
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
        env: Vec::new(),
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
    loop {
        let remaining = budget.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            break;
        }
        let next = std::pin::pin!(stream.next());
        let timer = std::pin::pin!(crate::wasi::clocks::monotonic_clock::wait_for(
            u64::try_from(remaining.as_nanos()).unwrap_or(u64::MAX)
        ));
        let item = match futures::future::select(next, timer).await {
            futures::future::Either::Left((Some(item), _)) => item,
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
    delta: ToolOutputDelta,
) {
    let Some(sink) = output_sink else {
        return;
    };
    let Ok(bytes) = serde_json::to_vec(&ToolOutputEvent {
        agent_id: agent_id.to_string(),
        call_id: call_id.to_string(),
        delta,
    }) else {
        return;
    };
    let out = Context::new();
    out.set_value("request", &bytes);
    out.set_value("callback", b"1".as_slice());
    let _ = ride_network_host::emit(sink.to_string(), &out).await;
}
