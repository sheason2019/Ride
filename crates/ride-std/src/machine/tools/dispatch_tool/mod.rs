//! The tools any machine runs: bash and the file tools. A tool whose answer
//! can grow without bound cuts it itself.

mod bash;
mod files;
mod instructions;

pub(crate) use instructions::INSTRUCTIONS_TOOL;

use crate::ai::{ContentBlock, ImageSource};
use crate::platform::fs::host_fs_path;
use crate::workspace::engine::Answer;
use crate::workspace::tools::{Caller, Tool, ToolEvent, ToolOutputDelta, TypedTool};
use bash::{BashInput, Exit};
use files::{
    EditInput, FileError, GlobInput, GrepInput, ImagePayload, ReadInput, ReadOutcome, WriteInput,
};
use futures::stream::{self, BoxStream, StreamExt};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::time::Duration;
use tokio::sync::mpsc::unbounded_channel;

/// How long a command runs when its call names no budget, and the longest it
/// may name.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_TIMEOUT: Duration = Duration::from_secs(300);

/// The longest stream output kept inside a `BashOutcome` field, in characters.
const MAX_STREAM_CHARS: usize = 16_000;

/// What `read` tells a model without image input in place of the image.
const TEXT_ONLY_IMAGE_NOTE: &str =
    "this model has no image input; inspect the file with shell tools (e.g. `file`, OCR) instead";

/// A tool that answers once, with no output before.
fn once<'a>(answer: impl Future<Output = Answer> + Send + 'a) -> BoxStream<'a, ToolEvent> {
    stream::once(async move { ToolEvent::Done(answer.await) }).boxed()
}

fn text(text: String) -> Vec<ContentBlock> {
    vec![ContentBlock::Text { text }]
}

/// The text, cut to [`MAX_STREAM_CHARS`] characters so JSON envelopes remain valid.
fn truncate(text: String) -> String {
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

fn whole(pending: &mut Vec<u8>) -> String {
    let end = match std::str::from_utf8(pending) {
        Err(err) if err.error_len().is_none() => err.valid_up_to(),
        _ => pending.len(),
    };
    let rest = pending.split_off(end);
    let text = String::from_utf8_lossy(pending).into_owned();
    *pending = rest;
    text
}

/// The outcome serialized as JSON.
fn json_answer(outcome: impl Serialize) -> Answer {
    Ok(text(serde_json::to_string(&outcome)?))
}

async fn blocking<T: Send + 'static>(
    call: impl FnOnce() -> Result<T, FileError> + Send + 'static,
) -> Result<T, Box<dyn std::error::Error + Send + Sync>> {
    Ok(call()?)
}

/// The dispatch tools, made for `caller`.
pub fn tools(caller: &Caller) -> Vec<Box<dyn Tool>> {
    let cwd = caller.cwd.clone();
    vec![
        Box::new(Bash { cwd: cwd.clone() }),
        Box::new(Read {
            vision: caller.vision,
            cwd: cwd.clone(),
        }),
        Box::new(Write { cwd: cwd.clone() }),
        Box::new(Edit { cwd: cwd.clone() }),
        Box::new(Grep { cwd: cwd.clone() }),
        Box::new(Glob { cwd: cwd.clone() }),
        Box::new(instructions::Instructions { cwd }),
    ]
}

/// What a command did: its exit code and both streams.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BashOutcome {
    /// -1 for a command that was cut.
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    /// Cut at its budget.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

/// What the model reads about an image, next to the image itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageOutcome {
    pub path: String,
    pub media_type: String,
    pub bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub note: Option<String>,
}

struct Bash {
    /// Where a server-side command starts; a client-dispatched one keeps its
    /// own directory.
    cwd: Option<std::path::PathBuf>,
}

impl Bash {
    fn budget(input: &BashInput) -> Duration {
        input
            .timeout_ms
            .map_or(DEFAULT_TIMEOUT, Duration::from_millis)
            .clamp(Duration::from_millis(1), MAX_TIMEOUT)
    }
}

impl TypedTool for Bash {
    const NAME: &'static str = "bash";
    const DESCRIPTION: &'static str = "在 `machine` 指定的机器与目录下运行一条 shell 命令（Unix 上为 sh，Windows 上为 PowerShell）。`timeout_ms` 默认 10000，最大 300000。";
    type Input = BashInput;

    /// Streams the command's output, then answers with the whole outcome. A
    /// command that failed answers with it as its failure.
    fn execute(&self, input: BashInput) -> BoxStream<'_, ToolEvent> {
        async_stream::stream! {
            let fs_cwd = self.cwd.as_deref().map(host_fs_path);
            if let Some(cwd) = &fs_cwd
                && !cwd.is_dir()
            {
                let shown = crate::platform::fs::unmap_host_path(self.cwd.as_deref().unwrap_or(cwd));
                yield ToolEvent::Done(Err(format!("directory {} does not exist", shown.display()).into()));
                return;
            }
            let budget = Self::budget(&input);
            let (out, mut outputs) = unbounded_channel();
            let run = bash::run(&input.command, budget, out, self.cwd.clone());
            tokio::pin!(run);
            let (mut stdout, mut stderr) = (String::new(), String::new());
            let mut ended = None;
            loop {
                let output = tokio::select! {
                    Some(output) = outputs.recv() => output,
                    exit = &mut run, if ended.is_none() => {
                        ended = Some(exit);
                        continue;
                    }
                    else => break,
                };
                match &output {
                    ToolOutputDelta::Stdout(chunk) => stdout.push_str(chunk),
                    ToolOutputDelta::Stderr(chunk) => stderr.push_str(chunk),
                }
                yield ToolEvent::OutputDelta(output);
            }
            let exit = match ended.expect("the output closes only once the run returns") {
                Ok(exit) => exit,
                Err(err) => {
                    yield ToolEvent::Done(Err(err.into()));
                    return;
                }
            };
            let outcome = BashOutcome {
                exit_code: match exit {
                    Exit::Code(code) => code,
                    Exit::Cut => -1,
                },
                cut: exit == Exit::Cut,
                stdout: truncate(stdout),
                stderr: truncate(stderr),
            };
            yield ToolEvent::Done(bash_answer(&outcome));
        }
        .boxed()
    }
}

fn bash_answer(outcome: &BashOutcome) -> Answer {
    let envelope = serde_json::to_string(outcome)?;
    if outcome.exit_code == 0 && !outcome.cut {
        Ok(text(envelope))
    } else {
        Err(envelope.into())
    }
}

/// `read`: a page of a text file, cut by [`files::read`] at whole lines, so it
/// is not cut again here; or an image, answered with where it is and how
/// big — never its pixels. The model's input stays text: a picture is for
/// the answer to show, not for the model to hold.
struct Read {
    vision: bool,
    cwd: Option<std::path::PathBuf>,
}

impl TypedTool for Read {
    const NAME: &'static str = "read";
    const DESCRIPTION: &'static str = "读取文件。相对路径基于 `machine` 里的目录。文本文件返回带行号的文本行（`LINE|TEXT`），从 `offset` 指定的行开始（从 1 计数，默认 1），最多 `limit` 行（默认 500，最大 2000）；内容被截断时会带上 `[N lines before]` / `[N lines after]` 标记。图片（png/jpeg/gif/webp，最大 4MB）会作为可查看的图片返回。";
    type Input = ReadInput;

    fn execute(&self, input: ReadInput) -> BoxStream<'_, ToolEvent> {
        let cwd = self.cwd.as_deref().map(host_fs_path);
        once(async move {
            let mut input = input;
            let resolved = files::resolve(cwd.as_deref(), &input.path)?;
            let path = crate::platform::fs::unmap_host_path(&resolved)
                .display()
                .to_string();
            input.path = host_fs_path(&resolved).display().to_string();
            let ImagePayload { media_type, data } =
                match blocking(move || files::read(&input)).await? {
                    ReadOutcome::Text(page) => return Ok(text(page.to_string())),
                    ReadOutcome::Image(image) => image,
                };
            let outcome = ImageOutcome {
                path,
                media_type: media_type.clone(),
                bytes: data.len() * 3 / 4,
                note: (!self.vision).then(|| TEXT_ONLY_IMAGE_NOTE.to_string()),
            };
            let mut answer = text(serde_json::to_string(&outcome)?);
            if self.vision {
                answer.push(ContentBlock::Image {
                    source: ImageSource::Base64 { media_type, data },
                });
            }
            Ok(answer)
        })
    }
}

struct Write {
    cwd: Option<std::path::PathBuf>,
}

impl TypedTool for Write {
    const NAME: &'static str = "write";
    const DESCRIPTION: &'static str =
        "创建或覆盖一个文本文件（会自动创建父目录）。相对路径基于 `machine` 里的目录。";
    type Input = WriteInput;

    fn execute(&self, input: WriteInput) -> BoxStream<'_, ToolEvent> {
        let cwd = self.cwd.as_deref().map(host_fs_path);
        once(async move {
            let mut input = input;
            input.path = host_fs_path(&files::resolve(cwd.as_deref(), &input.path)?)
                .display()
                .to_string();
            json_answer(blocking(move || files::write(&input)).await?)
        })
    }
}

struct Edit {
    cwd: Option<std::path::PathBuf>,
}

impl TypedTool for Edit {
    const NAME: &'static str = "edit";
    const DESCRIPTION: &'static str = "替换文件中的一段精确字符串。相对路径基于 `machine` 里的目录。`old_string` 必须唯一匹配，除非 `replace_all: true`。";
    type Input = EditInput;

    fn execute(&self, input: EditInput) -> BoxStream<'_, ToolEvent> {
        let cwd = self.cwd.as_deref().map(host_fs_path);
        once(async move {
            let mut input = input;
            input.path = host_fs_path(&files::resolve(cwd.as_deref(), &input.path)?)
                .display()
                .to_string();
            json_answer(blocking(move || files::edit(&input)).await?)
        })
    }
}

struct Grep {
    cwd: Option<std::path::PathBuf>,
}

impl TypedTool for Grep {
    const NAME: &'static str = "grep";
    const DESCRIPTION: &'static str = "在 `path`（默认 `machine` 里的目录）下的文件中做正则搜索。`output_mode`：`content` | `files_with_matches` | `count`。";
    type Input = GrepInput;

    fn execute(&self, input: GrepInput) -> BoxStream<'_, ToolEvent> {
        let cwd = self.cwd.as_deref().map(host_fs_path);
        once(async move {
            let mut input = input;
            let root = input.path.as_deref().unwrap_or(".");
            input.path = Some(
                host_fs_path(&files::resolve(cwd.as_deref(), root)?)
                    .display()
                    .to_string(),
            );
            json_answer(blocking(move || files::grep(&input)).await?)
        })
    }
}

struct Glob {
    cwd: Option<std::path::PathBuf>,
}

impl TypedTool for Glob {
    const NAME: &'static str = "glob";
    const DESCRIPTION: &'static str =
        "在 `path`（默认 `machine` 里的目录）下查找匹配 glob 模式的文件（例如 `**/*.rs`）。";
    type Input = GlobInput;

    fn execute(&self, input: GlobInput) -> BoxStream<'_, ToolEvent> {
        let cwd = self.cwd.as_deref().map(host_fs_path);
        once(async move {
            let mut input = input;
            let root = input.path.as_deref().unwrap_or(".");
            input.path = Some(
                host_fs_path(&files::resolve(cwd.as_deref(), root)?)
                    .display()
                    .to_string(),
            );
            json_answer(blocking(move || files::glob(&input)).await?)
        })
    }
}
