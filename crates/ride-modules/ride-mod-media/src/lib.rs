//! Media settings, attachments and portable bundles. The `MediaInput` and
//! `AttachInput` schemas are the ones from the workspace's original tools;
//! the noisy third-party vision note was replaced by a generic one.

use crate::ride::std_protocol::ext::{
    AgentOpsRequest, AgentOpsResponse, ConfigValidateFrame, ExtConfigPatch, ExtConfigRequest,
    ExtConfigResponse, InstructionFrame, InstructionSection, MediaStoreOp, ToolCatalogFrame,
    ToolExecuteFrame,
};
use crate::ride::std_protocol::types::{ContentBlock, ToolDisplayMeta, ToolDisplayStyle, ToolSpec};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

wit_bindgen::generate!({
    path: ["../../ride-kernel/wit", "../../ride-std/wit/protocol.wit", "../../ride-std/wit/wasi/clocks.wit", "wit"],
    world: "ride:mod-media/media-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

pub struct MediaComponent;

const MAX_MEDIA_BYTES: usize = 32 * 1024 * 1024;
const VISION_NOTE: &str = "This model cannot view images directly; inspect the image file path using an available vision tool if needed.";

/// A caller-named attachment path stays inside the host mount: no drive
/// prefix, no NUL, no absolute path and no step above its own directory.
fn safe_relative(path: &str) -> bool {
    let flat = path.trim().replace('\\', "/");
    if flat.is_empty() || flat.starts_with('/') || flat.contains('\0') || flat.contains(':') {
        return false;
    }
    flat.split('/')
        .all(|part| !part.is_empty() && part != "." && part != "..")
}

impl exports::ride::kernel::ride_network_guest::Guest for MediaComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        match channel.as_str() {
            "ride-std::ext::tool-catalog" => catalog(ctx).await,
            "ride-std::ext::tool-execute" => execute(ctx).await,
            "ride-std::ext::instruction" => instruction(ctx).await,
            "ride-std::ext::config-validate" => validate(ctx).await,
            "ride-std::ext::http" => http(ctx).await,
            other => Err(format!("ride-mod-media does not listen on `{other}`")),
        }
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for MediaComponent {
    async fn init() -> Result<(), String> {
        Ok(())
    }
    async fn teardown() -> Result<(), String> {
        Ok(())
    }
}

export!(MediaComponent);

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MediaInput {
    /// 打开或关闭媒体生成；省略则保持不变。
    #[serde(default)]
    enabled: Option<bool>,
    /// 完整的生成流程；省略则保持不变，传空字符串则清空。
    #[serde(default)]
    flow: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AttachInput {
    /// 要发布的文件，绝对路径或基于 `root` 的相对路径。
    /// 文件必须在运行 daemon 的机器上，且不超过 32MB。
    path: String,
}

const MEDIA_DESC: &str = "读取或更新工作区的全局媒体生成设置，以及这个会话的媒体根目录。用户要求生成图片或其他媒体时，先读取 `enabled`、`flow` 和 \
    `root`；`root` 是应用给出的绝对路径，生成文件只写在其中，绝不要自己发明或拼接目录，也不要用仓库或相对根。没有资产导入工具：\
    流程里的导入步骤跳过，文件相对 root 的路径就是句柄。`enabled`/`flow` 也可以修改，但媒体设置通常只读，\
    只有用户明确要求时才写。只有 `enabled` 为 true 且 `flow` 非空时才按流程执行；未配置时让用户先启用并写入流程，\
    不要直接编辑 `config.json`，也不要猜测命令、端点或安装生成器。生成视频时输出 MP4。";

const ATTACH_DESC: &str = "把一个你已写好的文件发布成聊天附件：校验文件存在且不超过 32MB，\
    按内容哈希拷入这个会话的媒体目录，返回 `asset:` 引用和大小。文件必须在运行 daemon 的机器上\
    （这个工具不接受 `machine`，总在服务器上执行）。相同内容重复发布返回同一 handle。";

fn spec(
    name: &str,
    verb: &str,
    description: &str,
    input: schemars::schema::RootSchema,
) -> ToolSpec {
    ToolSpec {
        name: name.to_string(),
        description: description.to_string(),
        input_schema_json: serde_json::to_string(&schemars::schema::Schema::Object(input.schema))
            .expect("a JSON schema is serializable"),
        display: Some(ToolDisplayMeta {
            verb: Some(verb.into()),
            style: ToolDisplayStyle::Prose,
            tail_preview: false,
            summary_key: None,
            location_key: None,
        }),
    }
}

async fn config(request: ExtConfigRequest) -> Result<ExtConfigResponse, String> {
    use crate::ride::kernel::ride_network_host::{self, Context};
    let channel = "ride-std::core::ext-config";
    let frame = serde_json::to_vec(&request).map_err(|err| err.to_string())?;
    let ctx = Context::new();
    ctx.set_value("frame", &frame);
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    let raw = ctx
        .get_value("response")
        .ok_or_else(|| format!("channel `{channel}` wrote no response"))?;
    serde_json::from_slice(&raw).map_err(|err| err.to_string())
}

async fn catalog(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    ctx.next().await?;
    let payload = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut frame: ToolCatalogFrame =
        serde_json::from_slice(&payload).map_err(|err| err.to_string())?;
    if !frame.subagent {
        frame.specs.push(spec(
            "media",
            "media",
            MEDIA_DESC,
            schemars::schema_for!(MediaInput),
        ));
        frame.specs.push(spec(
            "attach",
            "attach",
            ATTACH_DESC,
            schemars::schema_for!(AttachInput),
        ));
    }
    let out_bytes = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", out_bytes.as_slice());
    Ok(())
}

async fn execute(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    let payload = ctx.get_value("frame").unwrap_or_default();
    let mut frame: ToolExecuteFrame =
        serde_json::from_slice(&payload).map_err(|err| err.to_string())?;
    let done = match frame.tool_name.as_str() {
        "media" => {
            let input: MediaInput = serde_json::from_str(&frame.arguments_json)
                .map_err(|err| format!("invalid media arguments: {err}"))?;
            run_media(&frame.agent_id, input).await
        }
        "attach" => {
            let input: AttachInput = serde_json::from_str(&frame.arguments_json)
                .map_err(|err| format!("invalid attach arguments: {err}"))?;
            run_attach(&frame.agent_id, input).await
        }
        _ => return ctx.next().await,
    };
    match done {
        Ok(text) => {
            frame.content_json = serde_json::to_string(&vec![ContentBlock::Text(text)])
                .map_err(|err| err.to_string())?;
            frame.handled = true;
        }
        Err(err) => {
            frame.is_error = true;
            frame.content_json = serde_json::to_string(&vec![ContentBlock::Text(err)])
                .map_err(|err| err.to_string())?;
            frame.handled = true;
        }
    }
    let out_bytes = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", out_bytes.as_slice());
    Ok(())
}

async fn run_media(agent_id: &str, input: MediaInput) -> Result<String, String> {
    let changed = input.enabled.is_some() || input.flow.is_some();
    let mut current: Value = config(ExtConfigRequest::Get("media".into()))
        .await?
        .value_json
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(json!({ "enabled": false, "flow": "" }));
    if let Some(enabled) = input.enabled {
        current["enabled"] = Value::Bool(enabled);
    }
    if let Some(flow) = input.flow {
        current["flow"] = Value::String(flow);
    }
    let enabled = current
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let flow = current.get("flow").and_then(Value::as_str).unwrap_or("");
    if enabled && flow.trim().is_empty() {
        return Err("media generation is on but has no flow".into());
    }
    if changed {
        config(ExtConfigRequest::Patch(ExtConfigPatch {
            namespace: "media".into(),
            value_json: serde_json::to_string(&current).map_err(|err| err.to_string())?,
        }))
        .await?;
    }
    let root = core_op(AgentOpsRequest::MediaRoot(agent_id.to_string()))
        .await?
        .get("root")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    current["root"] = Value::String(root);
    serde_json::to_string_pretty(&current).map_err(|err| err.to_string())
}

/// One controlled agent operation over `CORE_AGENT_OPS`.
async fn core_op(request: AgentOpsRequest) -> Result<Value, String> {
    use crate::ride::kernel::ride_network_host::{self, Context};
    let ctx = Context::new();
    let frame = serde_json::to_vec(&request).map_err(|err| err.to_string())?;
    ctx.set_value("frame", frame.as_slice());
    ride_network_host::emit("ride-std::core::agent-ops".to_string(), &ctx).await?;
    match ctx.get_value("response") {
        Some(raw) => {
            let answer: AgentOpsResponse =
                serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
            match answer.value_json {
                Some(text) => serde_json::from_str(&text).map_err(|err| err.to_string()),
                None => Ok(Value::Null),
            }
        }
        None => Ok(Value::Null),
    }
}

async fn run_attach(agent_id: &str, input: AttachInput) -> Result<String, String> {
    // Never let a caller-supplied path escape the host mount with `..` or an
    // absolute guest path; the host filesystem is mounted under /host.
    if !safe_relative(&input.path) && !input.path.starts_with("/host/") {
        return Err("an attachment path must stay inside the host mount".into());
    }
    let source = std::path::PathBuf::from(crate::ride::kernel::sys::host_fs_path(&input.path));
    let meta = std::fs::metadata(&source)
        .map_err(|err| format!("cannot read {}: {err}", source.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a file", source.display()));
    }
    if meta.len() > MAX_MEDIA_BYTES as u64 {
        return Err(format!(
            "a file is at most {MAX_MEDIA_BYTES} bytes; {} holds {}",
            source.display(),
            meta.len()
        ));
    }
    let bytes = std::fs::read(&source).map_err(|err| err.to_string())?;
    // The workspace owns the media directory: it derives the stored path
    // from the bytes, so this bundle neither names nor creates it.
    let stored = core_op(AgentOpsRequest::MediaStore(MediaStoreOp {
        agent_id: agent_id.to_string(),
        relative: None,
        bytes,
    }))
    .await?;
    let asset = stored
        .get("asset")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Ok(serde_json::json!({ "asset": asset, "bytes": meta.len() }).to_string())
}

async fn instruction(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    ctx.next().await?;
    let payload = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut frame: InstructionFrame =
        serde_json::from_slice(&payload).map_err(|err| err.to_string())?;
    if !frame.subagent {
        frame.sections.push(InstructionSection {
            id: "media-vision".into(),
            priority: 80,
            content: VISION_NOTE.into(),
        });
    }
    let out_bytes = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", out_bytes.as_slice());
    Ok(())
}

async fn validate(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    ctx.next().await?;
    let payload = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut frame: ConfigValidateFrame =
        serde_json::from_slice(&payload).map_err(|err| err.to_string())?;
    let extensions: BTreeMap<String, Value> =
        serde_json::from_str(&frame.extensions_json).unwrap_or_default();
    if let Some(media) = extensions.get("media") {
        let enabled = media
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let flow = media
            .get("flow")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if enabled && flow.is_empty() {
            frame
                .issues
                .push("media generation is on but has no flow".into());
        }
        if flow.chars().count() > 64 * 1024 {
            frame.issues.push("a media flow is too long".into());
        }
    }
    let out_bytes = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", out_bytes.as_slice());
    Ok(())
}

async fn http(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    // Media bytes are served by `workspace/server/media.rs` under its own
    // authenticated routes; this bundle only owns settings and tools.
    ctx.next().await
}
