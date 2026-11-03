//! The tools any machine runs: bash and the file tools. A tool whose answer
//! can grow without bound cuts it itself.

mod bash;
mod files;
mod instructions;

pub(crate) use instructions::INSTRUCTIONS_TOOL;
#[cfg(unix)]
mod stub;

use bash::{BashInput, Exit};
use files::{
    EditInput, FileError, GlobInput, GrepInput, ImagePayload, ReadInput, ReadOutcome, WriteInput,
};
use futures::stream::{self, BoxStream, StreamExt};
use ride_agent::Answer;
use ride_ai::{ContentBlock, ImageSource};
use ride_runtime::tools::{Caller, Tool, ToolEvent, ToolOutputDelta, TypedTool};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::Path;
use std::time::Duration;
use tokio::sync::mpsc::unbounded_channel;

/// How long a command runs when its call names no budget, and the longest it
/// may name.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_TIMEOUT: Duration = Duration::from_secs(300);

/// How long a file call may run.
const FILE_TIMEOUT: Duration = Duration::from_secs(10);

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

/// The text `pending` holds whole. A character cut short at its end stays
/// there for the rest to arrive.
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

/// The internal tool `dispatch_anchors` uses to ask a machine about a path
/// before it sets an anchor there. It is not offered to agents; a client runs
/// it through the same dispatch feed.
pub const STAT_TOOL: &str = "stat";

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
        Box::new(Stat),
    ]
}

/// What a command did: its exit code and both streams.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BashOutcome {
    /// -1 for a command that was cut.
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    /// Cut at its budget, or exited while something it started held its
    /// output open.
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
    const DESCRIPTION: &'static str = "在 `dispatch_anchor` 名字所指的目录下运行一条 shell 命令（Unix 上为 sh，Windows 上为 PowerShell）。`timeout_ms` 默认 10000，最大 300000。";
    type Input = BashInput;

    /// Streams the command's output, then answers with the whole outcome. A
    /// command that failed answers with it as its failure.
    fn execute(&self, input: BashInput) -> BoxStream<'_, ToolEvent> {
        async_stream::stream! {
            if let Some(cwd) = &self.cwd
                && !cwd.is_dir()
            {
                yield ToolEvent::Done(Err(format!("directory {} does not exist", cwd.display()).into()));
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
    const DESCRIPTION: &'static str = "读取文件。相对路径基于 `dispatch_anchor` 所指的目录。文本文件返回带行号的文本行（`LINE|TEXT`），从 `offset` 指定的行开始（从 1 计数，默认 1），最多 `limit` 行（默认 500，最大 2000）；内容被截断时会带上 `[N lines before]` / `[N lines after]` 标记。图片（png/jpeg/gif/webp，最大 4MB）会作为可查看的图片返回。";
    type Input = ReadInput;

    fn execute(&self, input: ReadInput) -> BoxStream<'_, ToolEvent> {
        let cwd = self.cwd.clone();
        once(async move {
            let mut input = input;
            input.path = files::resolve(cwd.as_deref(), &input.path)?
                .display()
                .to_string();
            let path = input.path.clone();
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
        "创建或覆盖一个文本文件（会自动创建父目录）。相对路径基于 `dispatch_anchor` 所指的目录。";
    type Input = WriteInput;

    fn execute(&self, input: WriteInput) -> BoxStream<'_, ToolEvent> {
        let cwd = self.cwd.clone();
        once(async move {
            let mut input = input;
            input.path = files::resolve(cwd.as_deref(), &input.path)?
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
    const DESCRIPTION: &'static str = "替换文件中的一段精确字符串。相对路径基于 `dispatch_anchor` 所指的目录。`old_string` 必须唯一匹配，除非 `replace_all: true`。";
    type Input = EditInput;

    fn execute(&self, input: EditInput) -> BoxStream<'_, ToolEvent> {
        let cwd = self.cwd.clone();
        once(async move {
            let mut input = input;
            input.path = files::resolve(cwd.as_deref(), &input.path)?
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
    const DESCRIPTION: &'static str = "在 `path`（默认 `dispatch_anchor` 所指的目录）下的文件中做正则搜索。`output_mode`：`content` | `files_with_matches` | `count`。";
    type Input = GrepInput;

    fn execute(&self, input: GrepInput) -> BoxStream<'_, ToolEvent> {
        let cwd = self.cwd.clone();
        once(async move {
            let mut input = input;
            let root = input.path.as_deref().unwrap_or(".");
            input.path = Some(files::resolve(cwd.as_deref(), root)?.display().to_string());
            json_answer(blocking(move || files::grep(&input)).await?)
        })
    }
}

struct Glob {
    cwd: Option<std::path::PathBuf>,
}

impl TypedTool for Glob {
    const NAME: &'static str = "glob";
    const DESCRIPTION: &'static str = "在 `path`（默认 `dispatch_anchor` 所指的目录）下查找匹配 glob 模式的文件（例如 `**/*.rs`）。";
    type Input = GlobInput;

    fn execute(&self, input: GlobInput) -> BoxStream<'_, ToolEvent> {
        let cwd = self.cwd.clone();
        once(async move {
            let mut input = input;
            let root = input.path.as_deref().unwrap_or(".");
            input.path = Some(files::resolve(cwd.as_deref(), root)?.display().to_string());
            json_answer(blocking(move || files::glob(&input)).await?)
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StatInput {
    /// The path to inspect; an absolute path is used as it is.
    pub path: String,
    /// The directory a relative `path` is resolved against.
    #[serde(default)]
    pub base: Option<String>,
}

struct Stat;

impl TypedTool for Stat {
    const NAME: &'static str = STAT_TOOL;
    const DESCRIPTION: &'static str = "internal path probe";
    type Input = StatInput;

    fn execute(&self, input: StatInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            let path = Path::new(&input.path);
            let resolved = if path.is_absolute() {
                path.to_path_buf()
            } else {
                let Some(base) = input.base.as_deref() else {
                    return Err("a relative path needs a base".into());
                };
                let base = Path::new(base);
                if !base.is_dir() {
                    return Err(format!("directory {} does not exist", base.display()).into());
                }
                base.join(path)
            };
            let (exists, is_dir) = match std::fs::metadata(&resolved) {
                Ok(meta) => (true, meta.is_dir()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => (false, false),
                Err(err) => return Err(err.into()),
            };
            json_answer(serde_json::json!({
                "path": resolved.display().to_string(),
                "exists": exists,
                "is_dir": is_dir,
            }))
        })
    }
}

/// The outcome serialized as JSON.
fn json_answer(outcome: impl Serialize) -> Answer {
    Ok(text(serde_json::to_string(&outcome)?))
}

/// Runs a file call off the async threads, cut at its budget.
async fn blocking<T: Send + 'static>(
    call: impl FnOnce() -> Result<T, FileError> + Send + 'static,
) -> Result<T, Box<dyn std::error::Error + Send + Sync>> {
    match tokio::time::timeout(FILE_TIMEOUT, tokio::task::spawn_blocking(call)).await {
        Ok(Ok(outcome)) => Ok(outcome?),
        Ok(Err(panicked)) => Err(panicked.into()),
        Err(_) => Err("timed out".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn a_long_stream_is_cut_and_says_how_much_was_dropped() {
        assert_eq!(truncate("short".into()), "short");
        let cut = truncate("你".repeat(MAX_STREAM_CHARS + 5));
        assert!(cut.starts_with(&"你".repeat(MAX_STREAM_CHARS)));
        assert!(cut.ends_with("[... 5 more characters truncated]"));
    }

    /// Runs one call through the tool's `Tool` face: its streamed stdout, and
    /// its answer as text or its failure as the message.
    async fn call(tool: &dyn Tool, input: Value) -> (String, Result<String, String>) {
        let mut events = tool.call(input);
        let mut stdout = String::new();
        while let Some(event) = events.next().await {
            match event {
                ToolEvent::OutputDelta(ToolOutputDelta::Stdout(chunk)) => stdout.push_str(&chunk),
                ToolEvent::OutputDelta(ToolOutputDelta::Stderr(_)) => {}
                ToolEvent::Done(Ok(blocks)) => {
                    let text = blocks
                        .iter()
                        .filter_map(|block| match block {
                            ContentBlock::Text { text } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect();
                    return (stdout, Ok(text));
                }
                ToolEvent::Done(Err(err)) => return (stdout, Err(err.to_string())),
            }
        }
        panic!("the tool ended without an answer");
    }

    #[tokio::test]
    async fn bash_streams_stdout_then_answers_its_outcome() {
        let (stdout, answer) = call(&Bash { cwd: None }, json!({ "command": "echo hello" })).await;
        assert!(stdout.contains("hello"));
        let outcome: BashOutcome = serde_json::from_str(&answer.unwrap()).unwrap();
        assert_eq!(outcome.exit_code, 0);
        assert!(outcome.stdout.contains("hello"));
    }

    #[tokio::test]
    async fn a_failing_command_answers_its_outcome_as_the_failure() {
        let (_, answer) = call(
            &Bash { cwd: None },
            json!({ "command": "echo oops >&2; exit 3" }),
        )
        .await;
        let outcome: BashOutcome = serde_json::from_str(&answer.unwrap_err()).unwrap();
        assert_eq!(outcome.exit_code, 3);
        assert!(outcome.stderr.contains("oops"));
    }

    #[tokio::test]
    async fn an_over_budget_command_is_killed_and_reported_cut() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("survived.txt");
        let started = std::time::Instant::now();
        let command = format!("sleep 5; touch {}", marker.display());
        let (_, answer) = call(
            &Bash { cwd: None },
            json!({ "command": command, "timeout_ms": 300 }),
        )
        .await;
        assert!(started.elapsed() < Duration::from_secs(2));
        let outcome: BashOutcome = serde_json::from_str(&answer.unwrap_err()).unwrap();
        assert!(outcome.cut, "{outcome:?}");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(!marker.exists(), "the command outlived its budget");
    }

    #[test]
    fn the_bash_budget_is_clamped() {
        let bash = |timeout_ms| BashInput {
            command: String::new(),
            timeout_ms,
        };
        assert_eq!(Bash::budget(&bash(None)), DEFAULT_TIMEOUT);
        assert_eq!(Bash::budget(&bash(Some(30_000))), Duration::from_secs(30));
        assert_eq!(Bash::budget(&bash(Some(999_999_999))), MAX_TIMEOUT);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_a_running_command_kills_its_child() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let command = format!("echo $$ > {}; exec sleep 60", pid_file.display());
        let task = tokio::spawn(async move {
            let _ = call(
                &Bash { cwd: None },
                json!({ "command": command, "timeout_ms": 60_000 }),
            )
            .await;
        });

        let mut pid = None;
        for _ in 0..200 {
            if let Ok(text) = std::fs::read_to_string(&pid_file)
                && let Ok(p) = text.trim().parse::<i32>()
            {
                pid = Some(p);
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let pid = pid.expect("the bash child never started");
        task.abort();
        let _ = task.await;

        for _ in 0..200 {
            let alive = std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !alive {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("dropping the call left the bash child {pid} running");
    }

    #[tokio::test]
    async fn the_file_tools_run_and_mutate() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.rs");
        std::fs::write(&file, "fn main() {}\n").unwrap();
        let path = file.to_string_lossy().into_owned();
        let root = dir.path().to_string_lossy().into_owned();
        let read = Read {
            vision: false,
            cwd: None,
        };

        let (_, page) = call(&read, json!({ "path": path, "limit": 10 })).await;
        assert!(page.unwrap().contains("fn main"));

        let edit = json!({ "path": path, "old_string": "fn main", "new_string": "fn run" });
        call(&Edit { cwd: None }, edit).await.1.unwrap();
        assert!(std::fs::read_to_string(&file).unwrap().contains("fn run"));

        let (_, found) = call(
            &Grep { cwd: None },
            json!({ "pattern": "fn", "path": root }),
        )
        .await;
        assert!(found.unwrap().contains("a.rs"));

        let (_, globbed) = call(
            &Glob { cwd: None },
            json!({ "pattern": "**/*.rs", "path": root }),
        )
        .await;
        assert!(globbed.unwrap().contains("a.rs"));

        let nested = dir.path().join("sub/b.txt");
        let write = json!({ "path": nested.to_string_lossy(), "content": "hi" });
        call(&Write { cwd: None }, write).await.1.unwrap();
        assert_eq!(std::fs::read_to_string(&nested).unwrap(), "hi");
    }

    #[tokio::test]
    async fn file_tools_resolve_relative_paths_under_the_working_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
        let read = Read {
            vision: false,
            cwd: Some(dir.path().to_path_buf()),
        };
        let (_, page) = call(&read, json!({ "path": "a.txt" })).await;
        assert!(page.unwrap().contains("hello"));

        std::fs::create_dir(dir.path().join("missing")).unwrap();
        let missing = Read {
            vision: false,
            cwd: Some(dir.path().join("missing")),
        };
        let err = call(&missing, json!({ "path": "gone.txt" }))
            .await
            .1
            .unwrap_err();
        assert!(err.contains("does not exist"), "{err}");
    }

    #[tokio::test]
    async fn bash_refuses_a_missing_working_directory() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone");
        let bash = Bash { cwd: Some(gone) };
        let err = call(&bash, json!({ "command": "echo hi" }))
            .await
            .1
            .unwrap_err();
        assert!(err.contains("does not exist"), "{err}");
    }

    #[tokio::test]
    async fn an_ambiguous_edit_fails_and_touches_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("dup.txt");
        std::fs::write(&file, "x\nx\n").unwrap();
        let edit = json!({ "path": file.to_string_lossy(), "old_string": "x", "new_string": "y" });
        let err = call(&Edit { cwd: None }, edit).await.1.unwrap_err();
        assert!(err.contains("2 times"), "{err}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "x\nx\n");
    }

    #[tokio::test]
    async fn an_image_is_attached_only_for_a_model_that_sees() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("x.png");
        ::image::RgbaImage::from_pixel(1, 1, ::image::Rgba([9, 9, 9, 255]))
            .save(&png)
            .unwrap();
        let blocks = |vision| {
            let input = json!({ "path": png.to_string_lossy() });
            async move {
                let read = Read { vision, cwd: None };
                match read.call(input).next().await {
                    Some(ToolEvent::Done(Ok(blocks))) => blocks,
                    _ => panic!("read did not answer"),
                }
            }
        };
        // A model that sees gets the picture beside where it is.
        let seen = blocks(true).await;
        assert!(matches!(seen.last(), Some(ContentBlock::Image { .. })));
        let ContentBlock::Text { text } = &seen[0] else {
            panic!("the place is said in text");
        };
        let outcome: ImageOutcome = serde_json::from_str(text).unwrap();
        assert_eq!(outcome.media_type, "image/png");
        assert!(outcome.note.is_none(), "a seeing model needs no note");
        // A model that does not is told where the image is, with the note
        // saying what to do instead.
        let blind = blocks(false).await;
        assert_eq!(blind.len(), 1);
        let ContentBlock::Text { text } = &blind[0] else {
            panic!("a blind read answers in text");
        };
        let outcome: ImageOutcome = serde_json::from_str(text).unwrap();
        assert!(outcome.note.is_some());
    }
}
