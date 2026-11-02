//! Bash: a shell command, its output streamed as it comes, under its budget.

use ride_runtime::tools::ToolOutputDelta;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct BashInput {
    pub command: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// How a command ended. A cut command has no exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    /// Still running at the budget, or exited while something it started held
    /// its output open.
    Cut,
}

/// How long the output pipes may stay open once the command has exited.
const PIPE_DRAIN: Duration = Duration::from_millis(500);

/// The most of each stream a command keeps. What comes after is read, so the
/// command never blocks on a full pipe, and dropped.
const MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// Runs `command` in the platform's shell, sending its output to `out` as it
/// is read. A command still running at the budget is killed, with everything
/// it started; so is one whose run is dropped, and, on unix, whatever it left
/// once this process is gone. A pipe still open past the drain is abandoned,
/// so `out` closes soon after the run returns.
pub async fn run(
    command: &str,
    budget: Duration,
    out: UnboundedSender<ToolOutputDelta>,
    cwd: Option<std::path::PathBuf>,
) -> std::io::Result<Exit> {
    let mut shell = if cfg!(windows) {
        let mut shell = tokio::process::Command::new("powershell");
        shell.args(["-NoProfile", "-NoLogo", "-Command", command]);
        shell
    } else {
        let mut shell = tokio::process::Command::new("sh");
        shell.args(["-c", command]);
        #[cfg(unix)]
        shell.process_group(0);
        shell
    };
    if let Some(cwd) = cwd {
        shell.current_dir(cwd);
    }
    shell
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = shell.spawn()?;
    #[cfg(unix)]
    if let Some(group) = child.id().and_then(|pid| i32::try_from(pid).ok()) {
        super::stub::watch(group);
    }
    let mut group = Group(child.id());
    let mut stdout = pump(child.stdout.take(), out.clone(), ToolOutputDelta::Stdout);
    let mut stderr = pump(child.stderr.take(), out.clone(), ToolOutputDelta::Stderr);

    let exit = match tokio::time::timeout(budget, child.wait()).await {
        Ok(Ok(status)) => Exit::Code(status.code().unwrap_or(-1)),
        Ok(Err(err)) => {
            let _ = out.send(ToolOutputDelta::Stderr(format!("wait failed: {err}")));
            Exit::Code(-1)
        }
        Err(_) => {
            group.kill();
            let _ = child.kill().await;
            Exit::Cut
        }
    };
    group.0 = None;
    let drained = tokio::time::timeout(PIPE_DRAIN, async {
        let _ = tokio::join!(&mut stdout, &mut stderr);
    })
    .await
    .is_ok();
    if drained {
        return Ok(exit);
    }
    stdout.abort();
    stderr.abort();
    Ok(Exit::Cut)
}

/// The process group a command runs in, by its shell's pid: killed when
/// dropped, until the shell has exited. A command that exits on its own
/// leaves what it started in the background running, until this process is
/// gone and the stub kills it.
struct Group(Option<u32>);

impl Group {
    fn kill(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.0.take().and_then(|pid| i32::try_from(pid).ok()) {
            // SAFETY: killpg only sends a signal. The shell is not reaped yet,
            // so its pid still names this group.
            unsafe {
                libc::killpg(pid, libc::SIGKILL);
            }
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Forwards a pipe's output as text as it is read, up to the cap. A character
/// split between two reads is sent once it is whole.
fn pump(
    pipe: Option<impl AsyncRead + Unpin + Send + 'static>,
    out: UnboundedSender<ToolOutputDelta>,
    output: fn(String) -> ToolOutputDelta,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let Some(mut pipe) = pipe else {
            return;
        };
        let mut buf = vec![0u8; 8192];
        let mut pending = Vec::new();
        let mut kept = 0;
        while let Ok(n) = pipe.read(&mut buf).await
            && n > 0
        {
            if kept == MAX_OUTPUT_BYTES {
                continue;
            }
            let take = n.min(MAX_OUTPUT_BYTES - kept);
            kept += take;
            pending.extend_from_slice(&buf[..take]);
            let mut text = super::whole(&mut pending);
            if kept == MAX_OUTPUT_BYTES {
                pending.clear();
                text.push_str(&format!(
                    "\n[output past {} KB dropped]\n",
                    MAX_OUTPUT_BYTES / 1024
                ));
            }
            if !text.is_empty() {
                let _ = out.send(output(text));
            }
        }
        if !pending.is_empty() {
            let _ = out.send(output(String::from_utf8_lossy(&pending).into_owned()));
        }
    })
}
