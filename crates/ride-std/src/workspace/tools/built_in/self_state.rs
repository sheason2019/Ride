//! `persona` and `memory`: an ordinary agent's own state. Every write goes
//! into the conversation document, so the state follows it: a rewind takes
//! back what a discarded answer wrote, and a fork carries what it can reach.

use crate::ai::{ContentBlock, ImageSource, Role};
use crate::workspace::conversation::{AgentRuntime, Prompt};
use crate::workspace::engine::Answer;
use crate::workspace::ride::Ride;
use crate::workspace::ride::self_state::{
    MEMORY_DIR, MEMORY_LOG, MemoryNode, memory_children, memory_find, memory_path,
};
use crate::workspace::tools::{Context, ToolEvent, TypedTool, json, once};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures::stream::BoxStream;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PersonaInput {
    /// 你公开使用的名字。
    #[serde(default)]
    name: Option<String>,
    /// 公开的简短工作简介。
    #[serde(default)]
    description: Option<String>,
    /// 你想成为谁：身份、说话方式、看重的事、边界，以及你想和用户保持的关系。完整替换旧版本。
    #[serde(default)]
    text: Option<String>,
    /// 最近一条带图片的用户消息中的图片索引（从 0 开始），设为你的展示头像。
    #[serde(default)]
    avatar: Option<usize>,
    /// 一个 `asset:<相对路径>` 句柄：媒体流程生成或已有的头像文件，设为你的展示头像。
    #[serde(default)]
    avatar_asset: Option<String>,
}

pub(in crate::workspace::tools) struct Persona(pub Arc<Context>);

impl TypedTool for Persona {
    const NAME: &'static str = "persona";
    const DESCRIPTION: &'static str = "获取或更新你对自己的定义。`name`/`description` 是公开名字与\
        简介，`text` 是完整人设（身份、说话方式、价值观、边界、与用户的关系），`avatar`/\
        `avatar_asset` 用最近用户图片的索引或 `asset:<路径>` 设置展示头像（1:1 脸部特写）。传入\
        字段会更新，未传保持不变；返回当前资料、人设与头像。名字、简介和头像全局；人设随分支。";
    type Input = PersonaInput;

    fn execute(&self, input: PersonaInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            let given = |field: Option<String>| {
                field
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
            };
            let ride = self.0.ride()?;
            let me = ride.agent(&self.0.agent_id).await?;
            let avatar = match (given(input.avatar_asset), input.avatar) {
                (None, None) => None,
                (Some(asset), None) => Some(ride.set_avatar(&self.0.agent_id, &asset).await?),
                (None, Some(index)) => {
                    let runtime = self.0.runtime().await?;
                    let picked = picked_images(&runtime, &[index]).await?;
                    let owner = self.0.owner().await?;
                    let asset = store_media(&ride, &owner, picked, "avatar")
                        .await?
                        .into_iter()
                        .next()
                        .ok_or("no image at that index")?;
                    Some(ride.set_avatar(&self.0.agent_id, &asset).await?)
                }
                (Some(_), Some(_)) => {
                    return Err("persona takes one of avatar or avatar_asset".into());
                }
            };
            if let Some(name) = given(input.name) {
                me.rename(&name).await?;
            }
            if let Some(description) = given(input.description) {
                me.set_description(&description).await?;
            }
            let persona = match given(input.text) {
                Some(text) => Some(ride.set_persona(&self.0.agent_id, &text).await?),
                None => None,
            };
            let record = me.record().await?;
            let current = match persona {
                Some(persona) => Some(persona),
                None => ride.agent_self(&self.0.agent_id).await?.persona,
            };
            json(&serde_json::json!({
                "name": record.name,
                "description": record.description,
                "persona": current,
                "avatar": avatar.or(record.avatar),
            }))
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MemoryAction {
    /// 浏览记忆目录树。
    Tree,
    /// 按关键词搜索目录摘要和记录正文。
    Search,
    /// 读取一个目录（摘要和子节点）或一条记录。
    Read,
    /// 读取 [record:UUID] 引用的原始提示词或更早的检查点。
    Record,
    /// 新建或更新一条记录。
    Log,
    /// 新建或更新一个目录。
    Dir,
    /// 移动一个目录或记录。
    Move,
    /// 删除一条记录或一个空目录。
    Forget,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryInput {
    action: MemoryAction,
    /// 节点的完整路径，用 `/` 连接各级目录名，例如 `/项目/Ride/某次排查`。
    /// `log`/`dir` 写这个路径（父目录不存在会自动建好）；`read`/`move`/`forget`
    /// 指的就是它；`tree` 从它开始展开。
    #[serde(default)]
    node: Option<String>,
    /// 只有 `move` 用它：搬到的目标目录；搬回顶层省略。
    #[serde(default)]
    parent: Option<String>,
    /// 目录或记录的名字；新建时填写。
    #[serde(default)]
    name: Option<String>,
    /// 记录正文（来龙去脉、结果、后续），或目录摘要（这个聚类最重要的信息）。
    #[serde(default)]
    text: Option<String>,
    /// `tree` 最多向下展开几层，默认 3，最大 10。
    #[serde(default)]
    depth: Option<usize>,
    /// `search` 的关键词；匹配目录名、摘要和记录正文。
    #[serde(default)]
    query: Option<String>,
    /// `record` 要读的提示词或检查点 UUID，来自 [record:UUID]。
    #[serde(default)]
    record: Option<String>,
    /// `record` 的 Unicode 字符偏移量，或上一次响应返回的 next_offset。
    #[serde(default)]
    offset: usize,
    /// `record` 默认 4000，最多 8000 个字符。
    #[serde(default = "record_limit")]
    max_chars: usize,
}

fn record_limit() -> usize {
    4000
}

pub(in crate::workspace::tools) struct Memory(pub Arc<Context>);

impl TypedTool for Memory {
    const NAME: &'static str = "memory";
    const DESCRIPTION: &'static str = "长期记忆是你提炼后的权威结论，权重高于原始记录：\
        行动前先 `search`/`tree`/`read` 记忆树，再按需要回看历史。\n\
        - `log`：记一件事，`node` 给完整路径，如 `/项目/Ride/某次排查`；路径上缺的目录会\
        自动建好，不需要先 `dir`。`text` 写来龙去脉、结果、后续。\n\
        - `dir`：建一个分类，`node` 给完整路径，`text` 写这个分类最重要的信息（摘要）。\n\
        - 同名同父的节点会被更新（`log` 同名即追加改写），不是重复创建。\n\
        - `tree`/`search`/`read` 看已有的；`move` 改父（`node` + `parent`）；`forget` 删除。\n\
        - `record` 读 [record:UUID] 引用的原始提示词，只在核对引用细节时用。\n\
        sub-agent 没有记忆树，只用 `record`。只记值得以后回看的事件与结论，\
        不记过程噪音。";
    type Input = MemoryInput;

    fn execute(&self, input: MemoryInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            let ride = self.0.ride()?;
            let personal = !self.0.subagent;
            match input.action {
                MemoryAction::Record => {
                    let record = input
                        .record
                        .as_deref()
                        .map(str::trim)
                        .filter(|record| !record.is_empty())
                        .ok_or("record needs a record UUID")?;
                    let id = Uuid::parse_str(record)?;
                    let runtime = self.0.runtime().await?;
                    json(
                        &runtime
                            .history()
                            .memory_read(id, input.offset, input.max_chars)
                            .await?,
                    )
                }
                _ if !personal => {
                    Err("only a top-level agent has a memory tree; use `record` instead".into())
                }
                MemoryAction::Tree => {
                    let state = ride.agent_self(&self.0.agent_id).await?;
                    let start = input
                        .node
                        .as_deref()
                        .map(str::trim)
                        .filter(|node| !node.is_empty());
                    let parent = match start {
                        Some(path) => {
                            let node = memory_find(&state.memory, path)
                                .ok_or_else(|| format!("no reachable memory node at `{path}`"))?;
                            if node.kind != MEMORY_DIR {
                                return Err(format!("`{path}` is not a dir").into());
                            }
                            Some(node.id.clone())
                        }
                        None => None,
                    };
                    let depth = input.depth.unwrap_or(3).clamp(1, 10);
                    let mut lines = Vec::new();
                    tree_lines(&state.memory, parent.as_deref(), 0, depth, &mut lines);
                    json(&serde_json::json!({"tree": lines.join("\n")}))
                }
                MemoryAction::Search => {
                    let query = input
                        .query
                        .as_deref()
                        .map(str::trim)
                        .filter(|query| !query.is_empty())
                        .ok_or("search needs a query")?
                        .to_lowercase();
                    let state = ride.agent_self(&self.0.agent_id).await?;
                    let mut matches: Vec<&MemoryNode> = state
                        .memory
                        .iter()
                        .filter(|node| {
                            node.name.to_lowercase().contains(&query)
                                || node.text.to_lowercase().contains(&query)
                        })
                        .collect();
                    matches.sort_by(|a, b| {
                        (a.kind != MEMORY_DIR)
                            .cmp(&(b.kind != MEMORY_DIR))
                            .then_with(|| b.updated_at.cmp(&a.updated_at))
                            .then_with(|| a.name.cmp(&b.name))
                    });
                    matches.truncate(20);
                    let matches: Vec<_> = matches
                        .into_iter()
                        .map(|node| {
                            serde_json::json!({
                                "path": memory_path(&state.memory, node),
                                "kind": node.kind,
                                "name": node.name,
                            })
                        })
                        .collect();
                    json(&serde_json::json!({"matches": matches}))
                }
                MemoryAction::Read => {
                    let path = input
                        .node
                        .as_deref()
                        .map(str::trim)
                        .filter(|node| !node.is_empty())
                        .ok_or("read needs a node path")?;
                    let state = ride.agent_self(&self.0.agent_id).await?;
                    let node = memory_find(&state.memory, path)
                        .ok_or_else(|| format!("no reachable memory node at `{path}`"))?;
                    let mut value = serde_json::json!({
                        "node": {
                            "path": memory_path(&state.memory, node),
                            "kind": node.kind,
                            "name": node.name,
                            "text": node.text,
                            "created_at": node.created_at,
                            "updated_at": node.updated_at,
                        }
                    });
                    if node.kind == MEMORY_DIR {
                        let children: Vec<_> =
                            memory_children(&state.memory, Some(node.id.as_str()))
                                .into_iter()
                                .map(|child| {
                                    serde_json::json!({
                                        "path": memory_path(&state.memory, child),
                                        "kind": child.kind,
                                        "name": child.name,
                                    })
                                })
                                .collect();
                        value["node"]["children"] = serde_json::json!(children);
                    }
                    json(&value)
                }
                MemoryAction::Log | MemoryAction::Dir => {
                    let kind = if input.action == MemoryAction::Log {
                        MEMORY_LOG
                    } else {
                        MEMORY_DIR
                    };
                    // One path says where it goes: `/项目/Ride/某次排查` is
                    // a log named last, under the dirs before it, and the
                    // dirs that are not there are made on the way down. The
                    // path is settled here, so `write_memory` is asked for one
                    // shape of the answer rather than three.
                    let named = input
                        .node
                        .as_deref()
                        .map(str::trim)
                        .filter(|node| !node.is_empty());
                    let given_name = input
                        .name
                        .as_deref()
                        .map(str::trim)
                        .filter(|name| !name.is_empty());
                    // The path a node is written at, split into the dirs above
                    // it and its own name; none when the call names the parts
                    // itself.
                    let split = match (given_name, named) {
                        (Some(_), _) | (None, None) => None,
                        (None, Some(path)) => {
                            let there = ride.agent_self(&self.0.agent_id).await?;
                            if memory_find(&there.memory, path).is_some() {
                                // A node that is there is updated by its path.
                                None
                            } else {
                                match path.rsplit_once('/') {
                                    Some((above, name)) => {
                                        let above = above.trim();
                                        Some((
                                            (!above.is_empty()).then(|| above.to_string()),
                                            name.to_string(),
                                        ))
                                    }
                                    None => None,
                                }
                            }
                        }
                    };
                    let (node_path, parent, name) = match &split {
                        // A full path: the dirs above it and the name it ends
                        // with, the dirs made where they are missing.
                        Some((above, name)) => (None, above.as_deref(), Some(name.as_str())),
                        // A path that is already there, or one given as a
                        // parent and a name apart.
                        None => (named, input.parent.as_deref(), given_name),
                    };
                    let node = ride
                        .write_memory(
                            &self.0.agent_id,
                            kind,
                            node_path,
                            parent,
                            name,
                            input.text.as_deref(),
                        )
                        .await?;
                    let state = ride.agent_self(&self.0.agent_id).await?;
                    node_json(&state.memory, &node.id)
                }
                MemoryAction::Move => {
                    let path = input
                        .node
                        .as_deref()
                        .map(str::trim)
                        .filter(|node| !node.is_empty())
                        .ok_or("move needs a node path")?;
                    let node = ride
                        .move_memory(&self.0.agent_id, path, input.parent.as_deref())
                        .await?;
                    let state = ride.agent_self(&self.0.agent_id).await?;
                    node_json(&state.memory, &node.id)
                }
                MemoryAction::Forget => {
                    let path = input
                        .node
                        .as_deref()
                        .map(str::trim)
                        .filter(|node| !node.is_empty())
                        .ok_or("forget needs a node path")?;
                    ride.forget_memory(&self.0.agent_id, path).await?;
                    json(&serde_json::json!({"forgotten": path}))
                }
            }
        })
    }
}

fn tree_lines(
    nodes: &[MemoryNode],
    parent: Option<&str>,
    depth: usize,
    max_depth: usize,
    lines: &mut Vec<String>,
) {
    if depth >= max_depth {
        return;
    }
    for node in memory_children(nodes, parent) {
        let indent = "  ".repeat(depth);
        if node.kind == MEMORY_DIR {
            let count = memory_children(nodes, Some(node.id.as_str())).len();
            lines.push(format!("{indent}- {} ({count})", node.name));
            tree_lines(nodes, Some(node.id.as_str()), depth + 1, max_depth, lines);
        } else {
            lines.push(format!("{indent}- {} [log]", node.name));
        }
    }
}

fn node_json(nodes: &[MemoryNode], id: &str) -> Answer {
    let node = nodes
        .iter()
        .find(|node| node.id == id)
        .ok_or("the memory node is no longer reachable")?;
    json(&serde_json::json!({
        "node": {
            "path": memory_path(nodes, node),
            "kind": node.kind,
            "name": node.name,
        }
    }))
}

/// Writes picked data URLs into the owner's media directory, so cards and the
/// script hold handles instead of full images; a handle is kept as it is.
pub(super) async fn store_media(
    ride: &Ride,
    owner: &str,
    urls: Vec<String>,
    kind: &str,
) -> Result<Vec<String>, String> {
    let mut stored = Vec::with_capacity(urls.len());
    for url in urls {
        if url.starts_with("asset:") {
            stored.push(url);
            continue;
        }
        let Some((media_type, bytes)) = data_url(&url) else {
            stored.push(url);
            continue;
        };
        let ext = match media_type {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/webp" => "webp",
            "image/gif" => "gif",
            _ => {
                stored.push(url);
                continue;
            }
        };
        let folder = if kind == "avatar" {
            "avatars"
        } else {
            "attachments"
        };
        let relative = format!("{folder}/{}.{ext}", Uuid::new_v4());
        ride.media_write(owner, &relative, &bytes)
            .await
            .map_err(|err| err.to_string())?;
        stored.push(format!("asset:{relative}"));
    }
    Ok(stored)
}

/// The images `picks` names from the thread's latest message that carried
/// any, as stored.
pub(super) async fn picked_images(
    runtime: &AgentRuntime,
    picks: &[usize],
) -> Result<Vec<String>, String> {
    if picks.is_empty() {
        return Ok(Vec::new());
    }
    let images = latest_images(runtime).await?;
    if images.is_empty() {
        return Err("the user has not sent an image to attach".into());
    }
    picks
        .iter()
        .map(|&at| {
            images.get(at).cloned().ok_or_else(|| {
                format!(
                    "image index {at} is out of range: the latest image message has {} image(s)",
                    images.len()
                )
            })
        })
        .collect()
}

/// How far back a thread looks for the message that carried the images it is
/// asked to attach.
const LATEST_IMAGES_PAGE: u32 = 50;

/// The images of the most recent user message that carried any, as stored.
async fn latest_images(runtime: &AgentRuntime) -> Result<Vec<String>, String> {
    let page = runtime
        .history()
        .page(None, LATEST_IMAGES_PAGE)
        .await
        .map_err(|err| err.to_string())?;
    Ok(page
        .iter()
        .rev()
        .filter(|row| row.sender.is_some())
        .filter_map(|row| match &row.prompt {
            Prompt::Provider(prompt) if prompt.role == Role::User => Some(&prompt.content),
            _ => None,
        })
        .map(|content| content.iter().filter_map(image_url).collect::<Vec<_>>())
        .find(|images| !images.is_empty())
        .unwrap_or_default())
}

/// One image block as the URL a card keeps.
fn image_url(block: &ContentBlock) -> Option<String> {
    match block {
        ContentBlock::Image {
            source: ImageSource::Base64 { media_type, data },
        } => Some(format!("data:{media_type};base64,{data}")),
        ContentBlock::Image {
            source: ImageSource::Url { url },
        } => Some(url.clone()),
        _ => None,
    }
}

/// The media type and bytes of a base64 data URL.
fn data_url(url: &str) -> Option<(&str, Vec<u8>)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let media_type = meta.strip_suffix(";base64")?;
    Some((media_type, STANDARD.decode(data).ok()?))
}
