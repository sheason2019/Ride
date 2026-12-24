//! Spawning a host process on a guest's behalf (`sys.bash` / `sys.stdio`) and
//! pumping its pipes into the streams the guest reads.
//!
//! A process the guest starts is killed when its handle drops, not leaked:
//! [`ProcessGroup`] is the only path to the child, and it kills the group on
//! the way out. That is what makes a module that crashes mid-command leave no
//! orphan behind.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSpawnRequest {
    pub command: String,
    pub args: Vec<String>,
    pub env: std::collections::BTreeMap<String, String>,
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostProcessEvent {
    Stdout(String),
    Stderr(String),
    Exit(i32),
}

use futures::stream::{BoxStream, StreamExt};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::foundation::KernelError;

#[cfg(test)]
mod tests;

struct ProcessGroup(Option<u32>);

impl ProcessGroup {
    fn kill(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.0.take().and_then(|pid| i32::try_from(pid).ok()) {
            // SAFETY: `pid` is the process group this guard started and has
            // not yet given up; `killpg` takes no pointers and only signals it.
            unsafe {
                libc::killpg(pid, libc::SIGKILL);
            }
        }
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Streams the pipe as UTF-8 text chunks, carrying a split multi-byte char
/// over to the next read. Framing into lines and bounding the volume are the
/// caller's policy, not the host's.
fn pump_pipe(
    pipe: Option<impl AsyncRead + Unpin + Send + 'static>,
    stderr: bool,
    tx: mpsc::UnboundedSender<HostProcessEvent>,
) -> tokio::task::JoinHandle<()> {
    use HostProcessEvent;
    tokio::spawn(async move {
        let Some(mut pipe) = pipe else { return };
        let emit = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes).into_owned();
            if !text.is_empty() {
                let _ = tx.send(if stderr {
                    HostProcessEvent::Stderr(text)
                } else {
                    HostProcessEvent::Stdout(text)
                });
            }
        };
        let mut buf = [0u8; 4096];
        let mut pending = Vec::new();
        loop {
            match pipe.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    pending.extend_from_slice(&buf[..n]);
                    let end = match std::str::from_utf8(&pending) {
                        Err(e) if e.error_len().is_none() => e.valid_up_to(),
                        _ => pending.len(),
                    };
                    emit(&pending[..end]);
                    pending.drain(..end);
                }
            }
        }
        if !pending.is_empty() {
            emit(&pending);
        }
    })
}

fn pump_stdin<S>(mut stdin: tokio::process::ChildStdin, mut lines: S) -> tokio::task::JoinHandle<()>
where
    S: futures::Stream<Item = String> + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        while let Some(line) = lines.next().await {
            if stdin.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if stdin.write_all(b"\n").await.is_err() {
                break;
            }
            if stdin.flush().await.is_err() {
                break;
            }
        }
    })
}

pub fn spawn_process<S>(
    req: HostSpawnRequest,
    stdin: Option<S>,
) -> Result<BoxStream<'static, Result<HostProcessEvent, KernelError>>, KernelError>
where
    S: futures::Stream<Item = String> + Unpin + Send + 'static,
{
    use HostProcessEvent;
    let mut cmd = tokio::process::Command::new(&req.command);
    cmd.args(&req.args);
    // The process leads its own group, so a kill reaches the grandchildren a
    // wrapper (npx, uvx, a script) spawned, not just the direct child.
    #[cfg(unix)]
    cmd.process_group(0);
    cmd.envs(req.env);
    if let Some(cwd) = &req.cwd {
        cmd.current_dir(cwd);
    }
    if stdin.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .map_err(|err| KernelError::internal(format!("spawn `{}`: {err}", req.command)))?;
    let stdin_task = match stdin {
        Some(stream) => {
            let stdin = child.stdin.take().ok_or_else(|| {
                KernelError::internal(format!("process `{}` has no stdin", req.command))
            })?;
            Some(pump_stdin(stdin, stream))
        }
        None => None,
    };
    let stdin_abort = stdin_task.map(|task| task.abort_handle());

    let (tx, rx) = mpsc::unbounded_channel::<HostProcessEvent>();
    let mut out_task = pump_pipe(child.stdout.take(), false, tx.clone());
    let mut err_task = pump_pipe(child.stderr.take(), true, tx.clone());
    let out_abort = out_task.abort_handle();
    let err_abort = err_task.abort_handle();
    let abort = tokio::spawn(async move {
        let mut group = ProcessGroup(child.id());
        let code = match child.wait().await {
            Ok(status) => status.code().unwrap_or(-1),
            Err(err) => {
                let _ = tx.send(HostProcessEvent::Stderr(format!("wait failed: {err}")));
                -1
            }
        };
        group.0 = None;
        // Bound the post-exit drain: a child still holding the pipe must not
        // stall the exit we already know.
        if tokio::time::timeout(Duration::from_millis(500), async {
            let _ = tokio::join!(&mut out_task, &mut err_task);
        })
        .await
        .is_err()
        {
            out_task.abort();
            err_task.abort();
        }
        let _ = tx.send(HostProcessEvent::Exit(code));
    })
    .abort_handle();

    struct ProcessGuard {
        abort: tokio::task::AbortHandle,
        out: tokio::task::AbortHandle,
        err: tokio::task::AbortHandle,
        stdin: Option<tokio::task::AbortHandle>,
    }
    impl Drop for ProcessGuard {
        fn drop(&mut self) {
            // A dropped JoinHandle does not cancel its task: the pumps are
            // aborted here too, or a grandchild holding the pipe would keep
            // them reading long after the stream is gone.
            self.abort.abort();
            self.out.abort();
            self.err.abort();
            if let Some(stdin) = &self.stdin {
                stdin.abort();
            }
        }
    }
    let guard = ProcessGuard {
        abort,
        out: out_abort,
        err: err_abort,
        stdin: stdin_abort,
    };
    let stream = futures::stream::unfold((rx, guard), |(mut rx, guard)| async move {
        rx.recv().await.map(|event| (Ok(event), (rx, guard)))
    });
    Ok(stream.boxed())
}
