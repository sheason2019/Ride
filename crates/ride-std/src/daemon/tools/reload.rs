//! `reload`: re-read `config.json` into the running workspace, the same
//! thing the client's `reload` does, so an agent can pick up changes on disk
//! itself.

use super::NoInput;
use crate::agent::Answer;
use crate::daemon::config::DaemonConfig;
use crate::kernel_types::ContentBlock;
use crate::runtime::Ride;
use crate::runtime::tools::{ToolEvent, TypedTool};
use futures::stream::{self, BoxStream, StreamExt};
use std::sync::Weak;

pub(in crate::daemon::tools) struct Reload {
    ride: Weak<Ride>,
}

impl Reload {
    pub(in crate::daemon::tools) fn new(ride: Weak<Ride>) -> Self {
        Self { ride }
    }
}

impl TypedTool for Reload {
    const NAME: &'static str = "reload";
    const DESCRIPTION: &'static str = "重新从磁盘的 config.json 读取工作区配置并立即生效：模型、供应商、\
        系统提示、信息源与命令都会换成文件里的最新内容。只有当你确实需要让磁盘上的改动生效时才调用。\
        注意：重载可能会改变系统提示、模型或工具集，从而作废 provider 的提示前缀缓存，让接下来的请求变慢、\
        多花 token，因此仅在必要时使用。";
    type Input = NoInput;

    fn execute(&self, _: NoInput) -> BoxStream<'_, ToolEvent> {
        let ride = self.ride.clone();
        stream::once(async move { ToolEvent::Done(reload(ride).await) }).boxed()
    }
}

async fn reload(ride: Weak<Ride>) -> Answer {
    let ride = ride.upgrade().ok_or("the workspace is closed")?;
    let loaded = DaemonConfig::load(ride.root.clone()).map_err(|err| err.to_string())?;
    ride.reload(loaded.config);
    Ok(vec![ContentBlock::Text {
        text: "已重新加载 config.json：模型、供应商、系统提示、信息源与命令都已从磁盘更新。".into(),
    }])
}
