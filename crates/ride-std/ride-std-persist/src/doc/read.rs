//! Reading half of the conversation document: record decoding, id lookup and
//! the metadata-only context slice a turn is prepared from.

use super::*;
use crate::ride::std_provider::types::{
    Base64Image, ContentBlock, ImageSource, Prompt as CorePrompt, Role, Thinking, ToolCall,
    ToolDisplayMeta, ToolDisplayStyle, ToolResult, ToolResultBlock,
};
use crate::types::{Compaction, Notice, Prompt};
use chrono::{DateTime, Utc};
use loro::{Container, LoroDoc, LoroList, LoroMap};
use uuid::Uuid;

impl Conversation {
    pub fn entries(&self) -> Vec<Record> {
        entries_of(&self.doc)
    }

    pub fn record_at(&self, at: usize) -> Option<Record> {
        record_of(&self.record_map_at(at)?)
    }

    pub fn row_count(&self) -> usize {
        self.doc.get_list(PROMPTS).len()
    }

    pub fn record_map_at(&self, at: usize) -> Option<LoroMap> {
        match self.doc.get_list(PROMPTS).get(at)? {
            loro::ValueOrContainer::Container(Container::Map(entry)) => Some(entry),
            _ => None,
        }
    }

    pub fn place_of(&self, id: Uuid) -> Option<usize> {
        let prompts = self.doc.get_list(PROMPTS);
        (0..prompts.len()).rev().find(|at| {
            self.record_map_at(*at)
                .is_some_and(|map| uuid_at(&map, ID) == Some(id))
        })
    }

    pub fn record_map_of(&self, id: Uuid) -> Option<LoroMap> {
        self.record_map_at(self.place_of(id)?)
    }

    pub fn record_by_id(&self, id: Uuid) -> Option<Record> {
        record_of(&self.record_map_of(id)?)
    }

    pub fn last_id(&self) -> Option<Uuid> {
        let at = self.row_count().checked_sub(1)?;
        self.record_at(at).map(|record| record.id)
    }

    pub fn last_created_at(&self) -> Option<DateTime<Utc>> {
        let at = self.row_count().checked_sub(1)?;
        self.record_at(at).map(|record| record.created_at)
    }

    /// The state a turn goes on from: its last summary, the tail that summary
    /// kept, then everything written after it, oldest first. The boundary is
    /// found from metadata alone, so the records folded away are never
    /// decoded.
    pub fn context_entries(&self) -> Vec<Record> {
        let prompts = self.doc.get_list(PROMPTS);
        let len = prompts.len();
        let Some(summary_at) = (0..len).rev().find(|at| {
            self.record_map_at(*at)
                .is_some_and(|entry| compacts_meta(&entry))
        }) else {
            return (0..len)
                .filter_map(|at| record_of(&self.record_map_at(at)?))
                .collect();
        };
        let Some(summary) = self.record_map_at(summary_at) else {
            return Vec::new();
        };
        let kept_from = map_at(&summary, "prompt")
            .and_then(|prompt| uuid_at(&prompt, "kept_from"))
            .and_then(|id| self.place_of(id))
            .filter(|kept| *kept < summary_at)
            .unwrap_or(summary_at);
        let mut context = Vec::new();
        context.extend(record_of(&summary));
        for at in kept_from..summary_at {
            let Some(entry) = self.record_map_at(at) else {
                continue;
            };
            if is_compaction_meta(&entry) {
                continue;
            }
            context.extend(record_of(&entry));
        }
        context.extend((summary_at + 1..len).filter_map(|at| record_of(&self.record_map_at(at)?)));
        context
    }

    /// At most `limit` records before `before` (or the last ones without it),
    /// oldest first: one page of a history a reader scrolls back through.
    pub fn page(&self, before: Option<Uuid>, limit: u32) -> Result<Vec<Record>, String> {
        let entries = self.entries();
        let end = match before {
            Some(record) => entries
                .iter()
                .position(|entry| entry.id == record)
                .ok_or_else(|| format!("record `{record}` is not in this history"))?,
            None => entries.len(),
        };
        let start = end.saturating_sub(limit as usize);
        Ok(entries[start..end].to_vec())
    }

    /// The results the calls in row `at` were answered with: the records just
    /// after it that name it as their caller, up to the next row of its own.
    pub fn results_of(&self, at: usize) -> Vec<Record> {
        let prompts = self.doc.get_list(PROMPTS);
        let mut results = Vec::new();
        for place in at + 1..prompts.len() {
            let Some(loro::ValueOrContainer::Container(Container::Map(entry))) = prompts.get(place)
            else {
                break;
            };
            if is_visible_row(&entry) || !belongs_to_call(&entry, at) {
                break;
            }
            if let Some(record) = record_of(&entry) {
                results.push(record);
            }
        }
        results
    }
}

fn is_compaction_meta(entry: &LoroMap) -> bool {
    map_at(entry, "prompt")
        .and_then(|prompt| string_at(&prompt, "kind"))
        .as_deref()
        == Some("compaction")
}

fn compacts_meta(entry: &LoroMap) -> bool {
    state_at(entry) == State::Done && is_compaction_meta(entry)
}

pub(crate) fn is_visible_row(entry: &LoroMap) -> bool {
    map_at(entry, "prompt")
        .and_then(|prompt| string_at(&prompt, "role"))
        .as_deref()
        != Some("tool_result")
}

fn belongs_to_call(entry: &LoroMap, at: usize) -> bool {
    !matches!(
        entry.get(RESULT),
        Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(named)))
            if usize::try_from(named).ok() != Some(at)
    )
}

pub(crate) fn row_at(entry: &LoroMap) -> bool {
    match map_at(entry, "prompt") {
        Some(prompt) => string_at(&prompt, "role").as_deref() != Some("tool_result"),
        None => true,
    }
}

pub(crate) fn tool_calls_of(entry: &LoroMap) -> Option<Vec<String>> {
    let blocks = list_at(entry, BLOCKS)?;
    let mut calls = Vec::new();
    for at in 0..blocks.len() {
        let Some(loro::ValueOrContainer::Container(Container::Map(block))) = blocks.get(at) else {
            continue;
        };
        if string_at(&block, "type").as_deref() != Some("tool_call") {
            continue;
        }
        if let Some(id) = string_at(&block, "id") {
            calls.push(id);
        }
    }
    Some(calls)
}

pub(crate) fn string_at(map: &LoroMap, key: &str) -> Option<String> {
    match map.get(key)? {
        loro::ValueOrContainer::Value(loro::LoroValue::String(text)) => Some(text.to_string()),
        loro::ValueOrContainer::Container(Container::Text(text)) => Some(text.to_string()),
        _ => None,
    }
}

pub(crate) fn u32_at(map: &LoroMap, key: &str) -> Option<u32> {
    match map.get(key)? {
        loro::ValueOrContainer::Value(loro::LoroValue::I64(n)) => u32::try_from(n).ok(),
        loro::ValueOrContainer::Value(loro::LoroValue::Double(n)) => {
            (n >= 0.0 && n <= u32::MAX as f64).then_some(n as u32)
        }
        _ => None,
    }
}

pub(crate) fn uuid_at(map: &LoroMap, key: &str) -> Option<Uuid> {
    Uuid::parse_str(&string_at(map, key)?).ok()
}

pub(crate) fn time_at(map: &LoroMap, key: &str) -> Option<DateTime<Utc>> {
    match map.get(key)? {
        loro::ValueOrContainer::Value(loro::LoroValue::String(text)) => {
            DateTime::parse_from_rfc3339(&text)
                .ok()
                .map(|at| at.with_timezone(&Utc))
        }
        loro::ValueOrContainer::Container(Container::Map(parts)) => {
            let seconds = u32_at(&parts, "secs")? as i64;
            let nanos = u32_at(&parts, "nanos").unwrap_or(0);
            DateTime::<Utc>::from_timestamp(seconds, nanos)
        }
        _ => None,
    }
}

pub(crate) fn map_at(map: &LoroMap, key: &str) -> Option<LoroMap> {
    match map.get(key)? {
        loro::ValueOrContainer::Container(Container::Map(inner)) => Some(inner),
        _ => None,
    }
}

pub(crate) fn list_at(map: &LoroMap, key: &str) -> Option<LoroList> {
    match map.get(key)? {
        loro::ValueOrContainer::Container(Container::List(list)) => Some(list),
        _ => None,
    }
}

pub(crate) fn extra_of(map: &LoroMap) -> crate::types::Extra {
    let Some(extra) = map_at(map, "extra") else {
        return Default::default();
    };
    let mut out = crate::types::Extra::new();
    extra.for_each(|key, value| {
        out.insert(key.to_string(), read_data(value));
    });
    out
}

pub(crate) fn state_at(meta: &LoroMap) -> State {
    match string_at(meta, "state").as_deref() {
        Some("writing") => State::Writing,
        Some("cut") => State::Cut,
        _ => State::Done,
    }
}

pub(crate) fn record_of(map: &LoroMap) -> Option<Record> {
    Some(Record {
        id: uuid_at(map, "id")?,
        parent_id: uuid_at(map, "parent_id"),
        created_at: time_at(map, "created_at")?,
        prompt: prompt_of(map)?,
        input_tokens: u32_at(map, "input_tokens"),
        output_tokens: u32_at(map, "output_tokens"),
        cache_read_tokens: u32_at(map, "cache_read_tokens"),
        cache_write_tokens: u32_at(map, "cache_write_tokens"),
        state: state_at(map),
        thinking_started_at: time_at(map, "thinking_started_at"),
        thinking_ended_at: time_at(map, "thinking_ended_at"),
    })
}

pub(crate) fn prompt_of(map: &LoroMap) -> Option<Prompt> {
    let prompt = map_at(map, "prompt")?;
    let kind = string_at(&prompt, "kind")?;
    Some(match kind.as_str() {
        "provider" => Prompt::Provider(CorePrompt::with_extra(
            role_at(&prompt)?,
            blocks_of(map),
            extra_of(&prompt),
        )),
        "compaction" => Prompt::Compaction(Compaction {
            content: blocks_of(map),
            kept_from: uuid_at(&prompt, "kept_from"),
        }),
        "notice" => Prompt::Notice(notice_of(&prompt)?),
        _ => return None,
    })
}

fn notice_of(prompt: &LoroMap) -> Option<Notice> {
    Some(match string_at(prompt, "notice")?.as_str() {
        "interrupted" => Notice::Interrupted,
        "failed" => Notice::Failed {
            message: string_at(prompt, "message").unwrap_or_default(),
        },
        _ => return None,
    })
}

pub(crate) fn role_at(prompt: &LoroMap) -> Option<Role> {
    Some(match string_at(prompt, "role")?.as_str() {
        "user" => Role::User,
        "assistant" => Role::Assistant,
        "tool" | "tool_result" => Role::ToolResult,
        "system" => Role::System,
        _ => return None,
    })
}

pub(crate) fn role_name(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::ToolResult => "tool_result",
    }
}

pub(crate) fn data_of(map: &LoroMap) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    map.for_each(|key, value| {
        object.insert(key.to_string(), read_data(value));
    });
    serde_json::Value::Object(object)
}

pub(crate) fn read_data(value: loro::ValueOrContainer) -> serde_json::Value {
    match value {
        loro::ValueOrContainer::Value(value) => serde_json::Value::from(value),
        loro::ValueOrContainer::Container(Container::Map(map)) => data_of(&map),
        loro::ValueOrContainer::Container(Container::List(list)) => serde_json::Value::Array(
            (0..list.len())
                .filter_map(|at| list.get(at))
                .map(read_data)
                .collect(),
        ),
        loro::ValueOrContainer::Container(Container::Text(text)) => {
            serde_json::Value::String(text.to_string())
        }
        loro::ValueOrContainer::Container(_) => serde_json::Value::Null,
    }
}

fn block_of(value: loro::ValueOrContainer) -> Option<ContentBlock> {
    let loro::ValueOrContainer::Container(Container::Map(block)) = value else {
        return None;
    };
    Some(match string_at(&block, "type")?.as_str() {
        "text" => ContentBlock::Text(block_text(&block)),
        "image" => ContentBlock::Image(image_source(&block)?),
        "thinking" => ContentBlock::Thinking(Thinking {
            text: block_text(&block),
            signature: string_at(&block, SIGNATURE),
        }),
        "tool_call" | "tool_use" => ContentBlock::ToolCall(ToolCall::with_input(
            string_at(&block, "id")?,
            string_at(&block, "name")?,
            &json_at(&block, "input").unwrap_or(serde_json::Value::Null),
            display_of(&block),
        )),
        "tool_result" => ContentBlock::ToolResult(tool_result_of(&block)?),
        _ => return None,
    })
}

fn image_source(block: &LoroMap) -> Option<ImageSource> {
    let source = map_at(block, "source")?;
    Some(match string_at(&source, "type")?.as_str() {
        "url" => ImageSource::Url(string_at(&source, "url")?),
        "base64" => ImageSource::Base64(Base64Image {
            media_type: string_at(&source, "media_type")?,
            data: string_at(&source, "data")?,
        }),
        _ => return None,
    })
}

pub(crate) fn display_style_name(style: ToolDisplayStyle) -> &'static str {
    match style {
        ToolDisplayStyle::Code => "code",
        ToolDisplayStyle::Prose => "prose",
        ToolDisplayStyle::Path => "path",
    }
}

fn display_style_of(name: &str) -> ToolDisplayStyle {
    match name {
        "prose" => ToolDisplayStyle::Prose,
        "path" => ToolDisplayStyle::Path,
        _ => ToolDisplayStyle::Code,
    }
}

fn display_of(map: &LoroMap) -> Option<ToolDisplayMeta> {
    let held = map_at(map, "display")?;
    let style = string_at(&held, "style")
        .as_deref()
        .map(display_style_of)
        .unwrap_or_default();
    let tail_preview = matches!(
        held.get("tail_preview"),
        Some(loro::ValueOrContainer::Value(loro::LoroValue::Bool(true)))
    );
    Some(ToolDisplayMeta {
        verb: string_at(&held, "verb"),
        style,
        tail_preview,
        summary_key: string_at(&held, "summary_key"),
        location_key: string_at(&held, "location_key"),
    })
}

fn time_string_at(map: &LoroMap, key: &str) -> Option<String> {
    time_at(map, key).map(|at| at.to_rfc3339())
}

fn tool_result_blocks(map: &LoroMap) -> Vec<ToolResultBlock> {
    blocks_of(map)
        .into_iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(ToolResultBlock::Text(text)),
            ContentBlock::Image(source) => Some(ToolResultBlock::Image(source)),
            _ => None,
        })
        .collect()
}

fn tool_result_of(block: &LoroMap) -> Option<ToolResult> {
    Some(ToolResult {
        tool_use_id: string_at(block, "tool_use_id")?,
        name: string_at(block, "name")?,
        content: tool_result_blocks(block),
        is_error: matches!(
            block.get("is_error"),
            Some(loro::ValueOrContainer::Value(loro::LoroValue::Bool(true)))
        ),
        started_at: time_string_at(block, "started_at"),
        ended_at: time_string_at(block, "ended_at"),
    })
}

fn json_at(map: &LoroMap, key: &str) -> Option<serde_json::Value> {
    map.get(key).map(read_data)
}

pub(crate) fn blocks_of(map: &LoroMap) -> Vec<ContentBlock> {
    list_at(map, BLOCKS)
        .map(|list| {
            (0..list.len())
                .filter_map(|at| list.get(at))
                .filter_map(block_of)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn block_text(map: &LoroMap) -> String {
    match map.get(TEXT) {
        Some(loro::ValueOrContainer::Container(Container::Text(text))) => text.to_string(),
        Some(loro::ValueOrContainer::Value(loro::LoroValue::String(text))) => text.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn entries_of(doc: &LoroDoc) -> Vec<Record> {
    let prompts = doc.get_list(PROMPTS);
    (0..prompts.len())
        .filter_map(|at| match prompts.get(at)? {
            loro::ValueOrContainer::Container(Container::Map(entry)) => record_of(&entry),
            _ => None,
        })
        .collect()
}
