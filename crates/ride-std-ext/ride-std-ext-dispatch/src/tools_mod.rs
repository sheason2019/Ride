//! The tools any machine runs: bash and the file tools. A tool whose answer
//! can grow without bound cuts it itself.

mod tools_bash;
mod tools_files;

use crate::contract::{Base64Image, ContentBlock, ImageSource, ToolSpec};
use crate::contract::{ToolExecuteRequest, ToolExecuteResponse};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tools_bash::BashInput;
pub(crate) use tools_files::vision_image_mime;
use tools_files::{
    EditInput, GlobInput, GrepInput, ImagePayload, ReadInput, ReadOutcome, WriteInput,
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

const BASH_DESC: &str = "在 `machine` 指定的机器与目录下运行一条 shell 命令（Unix 上为 sh，Windows 上为 PowerShell）。`timeout_ms` 默认 10000，最大 300000。";
const READ_DESC: &str = "读取文件。相对路径基于 `machine` 里的目录。文本文件返回带行号的文本行（`LINE|TEXT`），从 `offset` 指定的行开始（从 1 计数，默认 1），最多 `limit` 行（默认 500，最大 2000）；内容被截断时会带上 `[N lines before]` / `[N lines after]` 标记。图片（png/jpeg/gif/webp，最大 4MB）会作为可查看的图片返回。";
const WRITE_DESC: &str =
    "创建或覆盖一个文本文件（会自动创建父目录）。相对路径基于 `machine` 里的目录。";
const EDIT_DESC: &str = "替换文件中的一段精确字符串。相对路径基于 `machine` 里的目录。`old_string` 必须唯一匹配，除非 `replace_all: true`。";
const GREP_DESC: &str = "在 `path`（默认 `machine` 里的目录）下的文件中做正则搜索。`output_mode`：`content` | `files_with_matches` | `count`。";
const GLOB_DESC: &str =
    "在 `path`（默认 `machine` 里的目录）下查找匹配 glob 模式的文件（例如 `**/*.rs`）。";
const INSTRUCTIONS_DESC: &str = "读取 `machine` 指定机器与目录适用的规则文件和技能清单：该目录及其上级（到 git 根为止）的 `AGENTS.md`、`CLAUDE.md`、`GEMINI.md`（含机器主目录下的同类全局文件），以及沿目录向上到仓库根与主目录的技能清单（`SKILL.md`）。首次在某个机器目录工作或进入子目录修改文件前调用；技能正文再用 `read` 打开返回的路径。";

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstructionsInput {}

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

fn json_answer(outcome: impl Serialize) -> Result<Vec<ContentBlock>, String> {
    serde_json::to_string(&outcome)
        .map(text)
        .map_err(|err| err.to_string())
}

fn schema_spec<T: JsonSchema>(name: &str, description: &str) -> ToolSpec {
    let root = SchemaSettings::draft07()
        .with(|settings| settings.inline_subschemas = true)
        .into_generator()
        .into_root_schema_for::<T>();
    ToolSpec {
        name: name.into(),
        description: description.into(),
        input_schema_json: serde_json::to_string(&root).unwrap_or_else(|_| "{}".into()),
        display: None,
    }
}

/// The seven tools' specs as the catalog offers them, before the machine URL is
/// placed in each.
pub fn specs() -> Vec<ToolSpec> {
    vec![
        schema_spec::<BashInput>("bash", BASH_DESC),
        schema_spec::<ReadInput>("read", READ_DESC),
        schema_spec::<WriteInput>("write", WRITE_DESC),
        schema_spec::<EditInput>("edit", EDIT_DESC),
        schema_spec::<GrepInput>("grep", GREP_DESC),
        schema_spec::<GlobInput>("glob", GLOB_DESC),
        schema_spec::<InstructionsInput>("instructions", INSTRUCTIONS_DESC),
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

fn parse_input<T: DeserializeOwned>(name: &str, raw: &str) -> Result<T, String> {
    let value: serde_json::Value = serde_json::from_str(raw).unwrap_or(serde_json::Value::Null);
    serde_json::from_value(value)
        .map_err(|err| format!("参数格式错误，工具 `{name}` 没有执行：{err}\n请修正后重新调用。"))
}

fn resolve_host(cwd: Option<&Path>, raw: &str) -> Result<PathBuf, String> {
    let default_cwd = default_home_dir();
    let effective_cwd = cwd.or(default_cwd.as_deref());
    let fs_cwd = effective_cwd.map(host_fs_path);
    let mapped = host_fs_path(Path::new(raw));
    tools_files::resolve(fs_cwd.as_deref(), &mapped.to_string_lossy())
        .map_err(|err| err.to_string())
}

fn default_home_dir() -> Option<PathBuf> {
    #[cfg(target_arch = "wasm32")]
    {
        let home = crate::ride::kernel::sys::info().home_dir;
        (!home.trim().is_empty()).then(|| PathBuf::from(home))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        None
    }
}

async fn ensure_host_fs(tool_name: &str) -> Result<(), String> {
    #[cfg(target_arch = "wasm32")]
    {
        use crate::ride::kernel::bus::{self, RequestNode, RequestOptions};
        let payload = serde_json::to_vec(&serde_json::json!({
            "permission": "kernel/host/fs",
            "mode": "ensure",
            "detail": format!("dispatch.{tool_name}"),
            "guide": true,
        }))
        .map_err(|err| err.to_string())?;
        let raw = bus::request(
            "kernel/permissions/ensure".to_string(),
            payload,
            RequestOptions {
                node: RequestNode::Local,
                allow_draining: false,
                target: None,
                timeout_ms: Some(130_000),
                trace_id: None,
            },
        )
        .await?;
        #[derive(Deserialize)]
        struct EnsureResp {
            granted: bool,
            #[serde(default)]
            settings_route: String,
        }
        let resp: EnsureResp = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
        if !resp.granted {
            return Err(format!(
                "缺少 `kernel/host/fs`（宿主机文件访问）权限，无法执行 `{tool_name}`。请在 Ride 宿主「扩展管理 → ride-std-ext-dispatch → 权限」中开启后重试（{}）。",
                resp.settings_route
            ));
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = tool_name;
    Ok(())
}

pub async fn execute(
    request: ToolExecuteRequest,
    cwd: Option<PathBuf>,
    on_output: Option<&dyn Fn(crate::contract::ToolOutputEvent) -> bool>,
    cancel_delivery: Option<&crate::ride::kernel::bus::Delivery>,
) -> ToolExecuteResponse {
    let answer = match request.tool_name.as_str() {
        "bash" => match parse_input::<BashInput>("bash", &request.arguments_json) {
            Ok(input) => {
                tools_bash::execute(
                    cwd,
                    input,
                    &request.agent_id,
                    &request.call_id,
                    request.output_sink.as_deref(),
                    on_output,
                    cancel_delivery,
                )
                .await
            }
            Err(err) => Err(err),
        },
        "read" => match ensure_host_fs("read").await {
            Ok(()) => run_read(request.vision, cwd.as_deref(), &request.arguments_json),
            Err(err) => Err(err),
        },
        "write" => match ensure_host_fs("write").await {
            Ok(()) => {
                parse_input::<WriteInput>("write", &request.arguments_json).and_then(|mut i| {
                    i.path = resolve_host(cwd.as_deref(), &i.path)?.display().to_string();
                    tools_files::write(&i)
                        .map_err(|e| e.to_string())
                        .and_then(json_answer)
                })
            }
            Err(err) => Err(err),
        },
        "edit" => match ensure_host_fs("edit").await {
            Ok(()) => {
                parse_input::<EditInput>("edit", &request.arguments_json).and_then(|mut i| {
                    i.path = resolve_host(cwd.as_deref(), &i.path)?.display().to_string();
                    tools_files::edit(&i)
                        .map_err(|e| e.to_string())
                        .and_then(json_answer)
                })
            }
            Err(err) => Err(err),
        },
        "grep" => match ensure_host_fs("grep").await {
            Ok(()) => {
                parse_input::<GrepInput>("grep", &request.arguments_json).and_then(|mut i| {
                    let root = i.path.as_deref().unwrap_or(".");
                    i.path = Some(resolve_host(cwd.as_deref(), root)?.display().to_string());
                    tools_files::grep(&i)
                        .map_err(|e| e.to_string())
                        .and_then(json_answer)
                })
            }
            Err(err) => Err(err),
        },
        "glob" => match ensure_host_fs("glob").await {
            Ok(()) => {
                parse_input::<GlobInput>("glob", &request.arguments_json).and_then(|mut i| {
                    let root = i.path.as_deref().unwrap_or(".");
                    i.path = Some(resolve_host(cwd.as_deref(), root)?.display().to_string());
                    tools_files::glob(&i)
                        .map_err(|e| e.to_string())
                        .and_then(json_answer)
                })
            }
            Err(err) => Err(err),
        },
        "instructions" => match ensure_host_fs("instructions").await {
            Ok(()) => parse_input::<InstructionsInput>("instructions", &request.arguments_json)
                .and_then(|_| crate::instructions_host::render(cwd.as_deref()))
                .map(text),
            Err(err) => Err(err),
        },
        other => Err(format!("this machine has no tool `{other}`")),
    };
    crate::tool_types::answered(answer)
}

/// Run one of the tools locally; the response comes back as it ended.
pub(crate) async fn run_local(
    request: ToolExecuteRequest,
    cwd: Option<String>,
) -> ToolExecuteResponse {
    execute(request, cwd.map(PathBuf::from), None, None).await
}

fn run_read(vision: bool, cwd: Option<&Path>, raw: &str) -> Result<Vec<ContentBlock>, String> {
    let mut input: ReadInput = parse_input("read", raw)?;
    let resolved = resolve_host(cwd, &input.path)?;
    let path = tools_files::unmap_host_path(&resolved)
        .display()
        .to_string();
    input.path = resolved.display().to_string();
    let ImagePayload {
        media_type,
        data,
        bytes,
    } = match tools_files::read(&input).map_err(|e| e.to_string())? {
        ReadOutcome::Text(page) => return Ok(text(page.to_string())),
        ReadOutcome::Image(image) => image,
    };
    let outcome = ImageOutcome {
        path,
        media_type: media_type.clone(),
        bytes,
        note: (!vision).then(|| TEXT_ONLY_IMAGE_NOTE.to_string()),
    };
    let mut answer = json_answer(&outcome)?;
    if vision {
        answer.push(ContentBlock::Image(ImageSource::Base64(Base64Image {
            media_type,
            data,
        })));
    }
    Ok(answer)
}
