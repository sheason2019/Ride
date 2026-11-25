//! The tools any machine runs: bash and the file tools. A tool whose answer
//! can grow without bound cuts it itself.

mod tools_bash;
mod tools_files;

use crate::ride::std_protocol::types::{Base64Image, ContentBlock, ImageSource};
use crate::tools_contract::{Answer, Tool, ToolEvent, TypedTool};
use futures::stream::{self, BoxStream, StreamExt};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::{Path, PathBuf};
use tools_bash::BashInput;
use tools_files::{
    EditInput, FileError, GlobInput, GrepInput, ImagePayload, ReadInput, ReadOutcome, WriteInput,
};

/// A host path as this guest names it, under `/host`.
fn host_fs_path(path: &Path) -> PathBuf {
    PathBuf::from(crate::ride::kernel::sys::host_fs_path(
        &path.to_string_lossy(),
    ))
}

/// What `read` tells a model without image input in place of the image.
const TEXT_ONLY_IMAGE_NOTE: &str =
    "this model has no image input; inspect the file with shell tools (e.g. `file`, OCR) instead";

/// A tool that answers once, with no output before.
fn once<'a>(answer: impl Future<Output = Answer> + Send + 'a) -> BoxStream<'a, ToolEvent> {
    stream::once(async move { ToolEvent::Done(answer.await) }).boxed()
}

fn text(text: String) -> Vec<ContentBlock> {
    vec![ContentBlock::Text(text)]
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

/// The six tools, made for this call's model and directory.
pub fn tools(vision: bool, cwd: Option<std::path::PathBuf>) -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(Bash { cwd: cwd.clone() }),
        Box::new(Read {
            vision,
            cwd: cwd.clone(),
        }),
        Box::new(Write { cwd: cwd.clone() }),
        Box::new(Edit { cwd: cwd.clone() }),
        Box::new(Grep { cwd: cwd.clone() }),
        Box::new(Glob { cwd }),
    ]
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

impl TypedTool for Bash {
    const NAME: &'static str = "bash";
    const DESCRIPTION: &'static str = "在 `machine` 指定的机器与目录下运行一条 shell 命令（Unix 上为 sh，Windows 上为 PowerShell）。`timeout_ms` 默认 10000，最大 300000。";
    type Input = BashInput;

    /// Streams the command's output, then answers with the whole outcome. A
    /// command that failed answers with it as its failure.
    fn execute(&self, input: BashInput) -> BoxStream<'_, ToolEvent> {
        tools_bash::execute(self.cwd.clone(), input)
    }
}

/// `read`: a page of a text file, cut by [`tools_files::read`] at whole lines, so it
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
            let resolved = tools_files::resolve(cwd.as_deref(), &input.path)?;
            let path = tools_files::unmap_host_path(&resolved)
                .display()
                .to_string();
            input.path = host_fs_path(&resolved).display().to_string();
            let ImagePayload { media_type, data } =
                match blocking(move || tools_files::read(&input)).await? {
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
                answer.push(ContentBlock::Image(ImageSource::Base64(Base64Image {
                    media_type,
                    data,
                })));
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
            input.path = host_fs_path(&tools_files::resolve(cwd.as_deref(), &input.path)?)
                .display()
                .to_string();
            json_answer(blocking(move || tools_files::write(&input)).await?)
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
            input.path = host_fs_path(&tools_files::resolve(cwd.as_deref(), &input.path)?)
                .display()
                .to_string();
            json_answer(blocking(move || tools_files::edit(&input)).await?)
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
                host_fs_path(&tools_files::resolve(cwd.as_deref(), root)?)
                    .display()
                    .to_string(),
            );
            json_answer(blocking(move || tools_files::grep(&input)).await?)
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
                host_fs_path(&tools_files::resolve(cwd.as_deref(), root)?)
                    .display()
                    .to_string(),
            );
            json_answer(blocking(move || tools_files::glob(&input)).await?)
        })
    }
}
