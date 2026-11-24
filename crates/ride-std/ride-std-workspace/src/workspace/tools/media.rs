//! `media`: the workspace's media generation setting, read or updated.

use crate::workspace::Ride;
use crate::workspace::config::MediaConfig;
use crate::workspace::engine::Answer;
use crate::workspace::tools::{ToolEvent, TypedTool};
use futures::stream::{self, BoxStream, StreamExt};
use ride_std_core::types::ContentBlock;
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Weak;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaInput {
    /// 打开或关闭媒体生成；省略则保持不变。
    #[serde(default)]
    enabled: Option<bool>,
    /// 完整的生成流程；省略则保持不变，传空字符串则清空。
    #[serde(default)]
    flow: Option<String>,
}

pub(crate) struct Media {
    ride: Weak<Ride>,
    agent_id: String,
    writable: bool,
}

impl Media {
    pub fn new(ride: Weak<Ride>, agent_id: String, writable: bool) -> Self {
        Self {
            ride,
            agent_id,
            writable,
        }
    }
}

impl TypedTool for Media {
    const NAME: &'static str = "media";
    const DESCRIPTION: &'static str = "读取或更新工作区的全局媒体生成设置，以及这个会话的媒体根目录。\
        用户要求生成图片或其他媒体时，先读取 `enabled`、`flow` 和 `root`；`root` 是应用给出的绝对\
        路径，生成的文件直接写在其中，绝不要自己发明或拼接目录。`enabled`/`flow` 也可以修改，但\
        媒体设置通常只读；只有用户明确要求修改时才用 `enabled` 开关、用 `flow` 写入完整流程，凭据\
        可以明文写入。只有 `enabled` 为 true 且 `flow` 非空时才按流程执行。顶层 Agent 可以修改；\
        不要直接编辑 `config.json`。生成视频时输出 MP4（H.264 视频 + AAC \
        音频），聊天会内联播放它。";
    type Input = MediaInput;

    fn execute(&self, input: MediaInput) -> BoxStream<'_, ToolEvent> {
        let ride = self.ride.clone();
        let agent_id = self.agent_id.clone();
        let writable = self.writable;
        stream::once(async move {
            ToolEvent::Done(read_or_update(ride, &agent_id, writable, input).await)
        })
        .boxed()
    }
}

async fn read_or_update(
    ride: Weak<Ride>,
    agent_id: &str,
    writable: bool,
    input: MediaInput,
) -> Answer {
    let ride = ride.upgrade().ok_or("the workspace is closed")?;
    let changing = input.enabled.is_some() || input.flow.is_some();
    if changing && !writable {
        return Err("only a top-level agent can change the media setting".into());
    }

    let mut config = (*ride.settings.config()).clone();
    let mut media: MediaConfig = config.extension("media");
    if let Some(enabled) = input.enabled {
        media.enabled = enabled;
    }
    if let Some(flow) = input.flow {
        let flow = flow.trim();
        media.flow = (!flow.is_empty()).then(|| flow.to_string());
    }
    if changing {
        media
            .check()
            .map_err(|err| -> Box<dyn std::error::Error + Send + Sync> { err.into() })?;
        config
            .set_extension("media", &media)
            .map_err(|err| err.to_string())?;
        crate::platform::config::save_config(&config)
            .await
            .map_err(|err| err.to_string())?;
        ride.reload(config);
    }

    let owner = ride
        .media_owner(agent_id)
        .await
        .map_err(|err| err.to_string())?;
    let root = ride
        .media_dir(&owner)
        .await
        .map_err(|err| err.to_string())?;
    std::fs::create_dir_all(&root).map_err(|err| err.to_string())?;

    let config = ride.settings.config();
    let media: MediaConfig = config.extension("media");
    let root = crate::platform::fs::bundle_host_path(&root);
    media_answer(media.enabled, media.flow.clone(), &root)
}

fn media_answer(enabled: bool, flow: Option<String>, root: &std::path::Path) -> Answer {
    let flow = flow
        .as_deref()
        .map(str::trim)
        .filter(|flow| !flow.is_empty());
    let text = serde_json::to_string(&serde_json::json!({
        "enabled": enabled,
        "flow": flow,
        "root": root,
    }))?;
    Ok(vec![ContentBlock::Text { text }])
}
