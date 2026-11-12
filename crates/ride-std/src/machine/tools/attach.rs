//! `attach`: a file the agent already wrote, published into the conversation's
//! media so a chat shows it as an attachment the reader can download.

use crate::ai::ContentBlock;
use crate::workspace::Ride;
use crate::workspace::engine::Answer;
use crate::workspace::tools::{ToolEvent, TypedTool};
use futures::stream::{self, BoxStream, StreamExt};
use schemars::JsonSchema;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Weak;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttachInput {
    /// 要发布的文件，绝对路径或基于 `root` 的相对路径。
    /// 文件必须在运行 daemon 的机器上，且不超过 32MB。
    pub path: String,
}

pub(in crate::machine::tools) struct Attach {
    ride: Weak<Ride>,
    agent_id: String,
    cwd: Option<PathBuf>,
}

impl Attach {
    pub(in crate::machine::tools) fn new(
        ride: Weak<Ride>,
        agent_id: String,
        cwd: Option<PathBuf>,
    ) -> Self {
        Self {
            ride,
            agent_id,
            cwd,
        }
    }
}

impl TypedTool for Attach {
    const NAME: &'static str = "attach";
    const DESCRIPTION: &'static str = "把一个你已写好的文件发布成聊天附件：校验文件存在且不超过 \
        32MB，按内容哈希拷入这个会话的媒体目录，返回 `asset:` 引用和大小。文件必须在运行 \
        daemon 的服务器机器上（这个工具不接受 `machine`，总在服务器上执行）。要让用户看到附件卡片\
        并能下载，把返回的 handle 写成 Markdown 链接放在回答里，例如 \
        `[季度报告](asset:files/xxxx.zip)`；链接文字就是附件显示名。图片和视频通常不用此工具\
        （`asset:` 图片引用直接内联显示），但需要用户下载文件时同样适用。发布不修改原文件；\
        相同内容重复发布返回同一 handle。";
    type Input = AttachInput;

    fn execute(&self, input: AttachInput) -> BoxStream<'_, ToolEvent> {
        let ride = self.ride.clone();
        let agent_id = self.agent_id.clone();
        let cwd = self.cwd.clone();
        stream::once(async move { ToolEvent::Done(publish(ride, &agent_id, cwd, input).await) })
            .boxed()
    }
}

async fn publish(
    ride: Weak<Ride>,
    agent_id: &str,
    cwd: Option<PathBuf>,
    input: AttachInput,
) -> Answer {
    let ride = ride.upgrade().ok_or("the workspace is closed")?;
    let source = crate::platform::fs::host_fs_path(&resolve(cwd.as_deref(), &input.path)?);
    let meta = std::fs::metadata(&source)
        .map_err(|err| format!("cannot read {}: {err}", source.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a file", source.display()).into());
    }
    if meta.len() > crate::workspace::MAX_MEDIA_BYTES as u64 {
        return Err(format!(
            "a file is at most {} bytes; {} holds {}",
            crate::workspace::MAX_MEDIA_BYTES,
            source.display(),
            meta.len()
        )
        .into());
    }
    let bytes =
        std::fs::read(&source).map_err(|err| format!("cannot read {}: {err}", source.display()))?;
    if bytes.is_empty() {
        return Err(format!("{} is empty", source.display()).into());
    }
    let owner = ride
        .media_owner(agent_id)
        .await
        .map_err(|err| err.to_string())?;
    let relative = content_path(&bytes, &source);
    ride.media_write(&owner, &relative, &bytes)
        .await
        .map_err(|err| err.to_string())?;
    let text = serde_json::to_string(&serde_json::json!({
        "handle": format!("asset:{relative}"),
        "name": source.file_name().map(|name| name.to_string_lossy()),
        "size": bytes.len(),
    }))?;
    Ok(vec![ContentBlock::Text { text }])
}

/// The file `path` names: an absolute path as it is, a relative one under the
/// calling context's working directory.
fn resolve(
    cwd: Option<&std::path::Path>,
    path: &str,
) -> Result<PathBuf, Box<dyn std::error::Error + Send + Sync>> {
    let path = std::path::Path::new(path);
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    let Some(cwd) = cwd else {
        return Ok(path.to_path_buf());
    };
    Ok(cwd.join(path))
}

/// The path a file's bytes are kept at under its owner: its content hash with
/// the name it came with, so the same bytes are one file, written once.
fn content_path(bytes: &[u8], source: &std::path::Path) -> String {
    let hash = Sha256::digest(bytes);
    let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    let extension = source
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|extension| {
            !extension.is_empty()
                && extension.len() <= 8
                && extension.chars().all(|c| c.is_ascii_alphanumeric())
        })
        .map(|extension| format!(".{extension}"))
        .unwrap_or_default();
    format!("files/{hex}{extension}")
}
