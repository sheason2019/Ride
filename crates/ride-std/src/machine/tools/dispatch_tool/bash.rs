//! Bash: delegates command execution to the kernel host's `process.spawn` stream
//! capability, forwarding real-time stdout/stderr increments and exit/cut status.

use crate::ride::kernel::process;
use crate::workspace::tools::ToolOutputDelta;
use futures::StreamExt;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

/// Whether a POSIX `sh` is installed on the host: the script the model writes
/// is sh syntax, so it is the shell of choice wherever it exists. Resolved
/// once from the PATH and kept.
fn sh_available() -> bool {
    // The wasm guest always runs on a host that provides `sh` through its
    // preopened filesystem; probing the PATH there would touch the guest's
    // unsupported current_dir. Only the native test runtime needs to look.
    #[cfg(target_arch = "wasm32")]
    {
        true
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        static SH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *SH.get_or_init(|| {
            let Some(path) = std::env::var_os("PATH") else {
                return false;
            };
            std::env::split_paths(&path).any(|dir| {
                let dir = crate::platform::fs::host_fs_path(&dir);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    Cut,
}

/// The most output kept per stream: a runaway command must not flood the UI
/// or grow the outcome without bound. The caller owns this policy, not the host.
const MAX_STREAM_BYTES: usize = 64 * 1024;

pub async fn run(
    command: &str,
    budget: Duration,
    out: UnboundedSender<ToolOutputDelta>,
    cwd: Option<std::path::PathBuf>,
) -> std::io::Result<Exit> {
    // The model hands us a shell script; run it through the host's shell. The
    // kernel only spawns argv, so invoking a shell is our choice, made here.
    // The script is POSIX sh syntax; prefer `sh` wherever it is installed
    // (on Windows it ships with git), and only fall back to PowerShell when
    // no sh is present.
    let (shell, args) = if sh_available() {
        ("sh", vec!["-c".to_string(), command.to_string()])
    } else if crate::machine::dispatch::host_os_arch().0 == "windows" {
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
    };
    let mut stream = crate::platform::rt::spawn_process(
        process::SpawnRequest {
            command: shell.to_string(),
            args,
            env: Vec::new(),
            cwd: cwd.map(|cwd| {
                crate::platform::fs::unmap_host_path(&cwd)
                    .display()
                    .to_string()
            }),
        },
        None,
    )
    .await
    .map_err(std::io::Error::other)?;
    // The budget is the caller's: race the output against it, and dropping the
    // stream on expiry kills the process group.
    let consumed = crate::platform::rt::timeout(budget, async {
        let mut exit = Exit::Cut;
        let (mut out_kept, mut err_kept) = (0usize, 0usize);
        while let Some(item) = stream.next().await {
            match item {
                process::ProcessEvent::Stdout(text) => {
                    if out_kept < MAX_STREAM_BYTES {
                        out_kept += text.len();
                        let _ = out.send(ToolOutputDelta::Stdout(text));
                    }
                }
                process::ProcessEvent::Stderr(text) => {
                    if err_kept < MAX_STREAM_BYTES {
                        err_kept += text.len();
                        let _ = out.send(ToolOutputDelta::Stderr(text));
                    }
                }
                process::ProcessEvent::Exit(code) => {
                    exit = Exit::Code(code);
                }
            }
        }
        exit
    })
    .await;
    drop(stream);
    Ok(consumed.unwrap_or(Exit::Cut))
}
