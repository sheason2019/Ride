//! `sources`: read, add/update, or remove the workspace's external input
//! sources, applied through a config save and reload.

use crate::workspace::Ride;
use crate::workspace::config::SourceConfig;
use crate::workspace::engine::Answer;
use crate::workspace::tools::{ToolEvent, TypedTool};
use futures::stream::{self, BoxStream, StreamExt};
use ride_std_core::types::ContentBlock;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Weak;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourcesAction {
    /// Read the current sources.
    List,
    /// Add or update a source; only the fields given change.
    Set,
    /// Remove a source by name.
    Remove,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourcesInput {
    pub action: SourcesAction,
    /// The source's name (for set and remove).
    #[serde(default)]
    pub name: Option<String>,
    /// The agents every inbound message goes to.
    #[serde(default)]
    pub subscribers: Option<Vec<String>>,
    /// The command the workspace runs for the source.
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
    /// Environment for the source's command; merged by key with the current.
    #[serde(default)]
    pub env: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub enabled: Option<bool>,
    /// What to tell the agent about replying to this source, carried in the
    /// info line of a message from it.
    #[serde(default)]
    pub tips: Option<String>,
}

pub(crate) struct Sources {
    ride: Weak<Ride>,
    writable: bool,
}

impl Sources {
    pub(crate) fn new(ride: Weak<Ride>, writable: bool) -> Self {
        Self { ride, writable }
    }
}

impl TypedTool for Sources {
    const NAME: &'static str = "sources";
    const DESCRIPTION: &'static str = "读取、增加/修改或删除工作区的外部信息源（IM/其他来源的接入进程）。\
        `action=list` 列出当前来源（env 只给键名）；`action=set` 加或改一个来源，只有你给出的字段会变（env 按 key \
        合并，不会清掉已有的），必须最终有 `command` 和至少一个 `subscribers`；`tips` 是给 agent 的回信说明\
        （例如用哪个命令回信、注意事项），会随该来源的每条消息写进它的 info line；`action=remove` 按名字删除。\
        修改会写回 config.json 并立即 reload 生效，supervisor 会据此启动/停止对应进程。除非用户明确要接入或调整\
        信息源，否则不要改。注意：`command`/`args` 会被当成进程执行。";
    type Input = SourcesInput;

    fn execute(&self, input: SourcesInput) -> BoxStream<'_, ToolEvent> {
        let ride = self.ride.clone();
        let writable = self.writable;
        stream::once(async move { ToolEvent::Done(apply(ride, writable, input).await) }).boxed()
    }
}

async fn apply(ride: Weak<Ride>, writable: bool, input: SourcesInput) -> Answer {
    let ride = ride.upgrade().ok_or("the workspace is closed")?;
    let mut config = (*ride.settings.config()).clone();
    let mut sources: BTreeMap<String, SourceConfig> = config.extension("sources");
    match input.action {
        SourcesAction::List => return Ok(list(&sources)),
        SourcesAction::Remove => {
            if !writable {
                return Err("only a top-level agent can change sources".into());
            }
            let name = input.name.ok_or("remove needs a name")?;
            if sources.remove(&name).is_none() {
                return Err(format!("no source `{name}`").into());
            }
        }
        SourcesAction::Set => {
            if !writable {
                return Err("only a top-level agent can change sources".into());
            }
            let name = input.name.ok_or("set needs a name")?;
            if name.trim().is_empty() {
                return Err("a source needs a name".into());
            }
            let mut source = sources.get(&name).cloned().unwrap_or(SourceConfig {
                enabled: true,
                subscribers: Vec::new(),
                tips: None,
                command: String::new(),
                args: Vec::new(),
                env: BTreeMap::new(),
            });
            if let Some(subscribers) = input.subscribers {
                source.subscribers = subscribers;
            }
            if let Some(command) = input.command {
                source.command = command;
            }
            if let Some(args) = input.args {
                source.args = args;
            }
            if let Some(env) = input.env {
                for (key, value) in env {
                    source.env.insert(key, value);
                }
            }
            if let Some(enabled) = input.enabled {
                source.enabled = enabled;
            }
            if let Some(tips) = input.tips {
                source.tips = (!tips.trim().is_empty()).then_some(tips);
            }
            if source.command.trim().is_empty() {
                return Err(format!("source `{name}` needs a command").into());
            }
            if source.subscribers.iter().all(|sub| sub.trim().is_empty()) {
                return Err(format!("source `{name}` needs at least one subscriber").into());
            }
            sources.insert(name, source);
        }
    }
    config
        .set_extension("sources", &sources)
        .map_err(|err| err.to_string())?;
    crate::platform::config::save_config(&config)
        .await
        .map_err(|err| err.to_string())?;
    let answer = list(&sources);
    ride.reload(config);
    Ok(answer)
}

fn list(sources: &BTreeMap<String, SourceConfig>) -> Vec<ContentBlock> {
    let entries: Vec<Value> = sources
        .iter()
        .map(|(name, source)| {
            json!({
                "name": name,
                "enabled": source.enabled,
                "subscribers": source.subscribers,
                "command": source.command,
                "args": source.args,
                "env_keys": source.env.keys().collect::<Vec<_>>(),
                "tips": source.tips,
            })
        })
        .collect();
    let body = serde_json::to_string_pretty(&json!({ "sources": entries })).unwrap_or_default();
    vec![ContentBlock::Text { text: body }]
}
