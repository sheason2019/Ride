//! Read and append the save's logs: one plot-level timeline, one per
//! character. Logs never enter a prompt; the threads query them here.

use crate::runtime::ride::Ride;
use crate::runtime::ride::logs::{LogFilter, LogKind, LogScope, LogSource};
use crate::runtime::tools::{Context, ToolEvent, TypedTool, json, once};
use futures::stream::BoxStream;
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Arc;

/// A title longer than this many characters is refused; the story log's
/// titles are short labels, not prose.
const MAX_TITLE: usize = 80;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogsInput {
    /// 要读取其日志的角色 id；省略则读取剧情日志。
    #[serde(default)]
    character_id: Option<String>,
    #[serde(default)]
    kind: Option<LogKind>,
    /// 标题或正文中不区分大小写的子串。
    #[serde(default)]
    query: Option<String>,
    /// 上一页 next_before 返回的游标。
    #[serde(default)]
    before: Option<String>,
    /// 默认 20，最多 50。
    #[serde(default)]
    limit: Option<usize>,
}

pub(in crate::runtime::tools) struct Logs(pub Arc<Context>);

impl TypedTool for Logs {
    const NAME: &'static str = "logs";
    const DESCRIPTION: &'static str = "读取这个存档的日志。不传 character_id 时读取剧情日志；\
        传入则读取该角色的日志。可以按 kind 或 query 过滤，最新的在前，并用上一页 next_before \
        返回的 before 翻看更早的条目。玩家的选择会自动记录；在动笔前用它回顾决定、揭示和状态变化。";
    type Input = LogsInput;

    fn execute(&self, input: LogsInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            let scope = match input.character_id {
                Some(id) => LogScope::Character(id),
                None => LogScope::Story,
            };
            let page = self
                .0
                .ride()?
                .logs(
                    &self.0.agent_id,
                    LogFilter {
                        scope,
                        kind: input.kind,
                        query: input.query,
                        before: input.before,
                        limit: input.limit.unwrap_or(20).clamp(1, 50),
                    },
                )
                .await?;
            json(&page)
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogInput {
    kind: LogKind,
    /// 标题，最多 80 个字符。
    title: String,
    /// 发生了什么，以及后续轮次必须记住的内容。
    body: String,
    /// 角色卡的确切名称或 id；留空记录一条剧情级条目，否则为每个角色各记一条。
    #[serde(default)]
    characters: Vec<String>,
}

pub(in crate::runtime::tools) struct Log(pub Arc<Context>);

impl TypedTool for Log {
    const NAME: &'static str = "log";
    const DESCRIPTION: &'static str = "向这个存档的日志追加一个重要进展。省略 characters 表示 \
        剧情级事件；传入角色卡的确切名称（id 也可以）可把该进展记入这些角色的日志。记录选择与\
        后果、揭示、不可逆的变化，以及这一轮为角色带来的改变：他们做了什么、得知了什么、决定了什么，\
        或现在的感受；他们的关系或处境如何变化；以及他们的身体、状态或外貌的任何变化。角色的首次\
        登场或可见变化应带上具体外表：体型、面容、头发、眼睛、肤色、年龄、声音、衣着和辨识特征。\
        不要记录日常旁白。";
    type Input = LogInput;

    fn execute(&self, input: LogInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            let ride = self.0.ride()?;
            let narrator = &self.0.agent_id;
            // The runtime owns the remaining validation: the wrong scope, too
            // many characters, or an empty title or body.
            if input.title.chars().count() > MAX_TITLE {
                return Err(format!("a log title is at most {MAX_TITLE} characters").into());
            }
            let entries = if input.characters.is_empty() {
                vec![
                    ride.append_story_log(
                        narrator,
                        input.kind,
                        &input.title,
                        &input.body,
                        LogSource::Narrator,
                    )
                    .await?,
                ]
            } else {
                let ids = character_ids(&ride, narrator, &input.characters).await?;
                ride.append_character_logs(
                    narrator,
                    &ids,
                    input.kind,
                    &input.title,
                    &input.body,
                    LogSource::Narrator,
                )
                .await?
            };
            json(&entries)
        })
    }
}

/// The ids `append_character_logs` wants, resolved from card names or ids, so
/// the Narrator can name a character the way the story does.
async fn character_ids(
    ride: &Ride,
    narrator: &str,
    characters: &[String],
) -> Result<Vec<String>, String> {
    let cast = ride
        .narrator_characters(narrator)
        .await
        .map_err(|err| err.to_string())?;
    let mut ids = Vec::with_capacity(characters.len());
    for reference in characters {
        let reference = reference.trim();
        if reference.is_empty() {
            continue;
        }
        let card = cast
            .iter()
            .find(|card| card.id == reference || card.name == reference)
            .or_else(|| {
                let mut folded = cast
                    .iter()
                    .filter(|card| card.name.eq_ignore_ascii_case(reference));
                match (folded.next(), folded.next()) {
                    (Some(card), None) => Some(card),
                    _ => None,
                }
            });
        let Some(card) = card else {
            let known = if cast.is_empty() {
                "no cards yet".to_string()
            } else {
                cast.iter()
                    .map(|card| card.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            return Err(format!(
                "no character named `{reference}`; the cast is: {known}"
            ));
        };
        ids.push(card.id.clone());
    }
    if ids.is_empty() {
        return Err(
            "characters must name at least one card, or be omitted for a story-level entry".into(),
        );
    }
    Ok(ids)
}
