//! The reading half of the conversation: a row of the document as a
//! record, a record as the fields it keeps, and the lookups the rows
//! answer. The document is the shape; these are the two directions.

use super::*;
use crate::prompt::{Sender, SenderInfo, State};
use crate::store::model::prompts;
use chrono::{DateTime, Utc};
use loro::{Container, ContainerTrait, LoroDoc, LoroList, LoroMap};
use ride_std_core::error::RideError;
use ride_std_core::types::{ContentBlock, ImageSource, Role, Thinking, ToolCall, ToolResult};
use std::sync::Arc;
use uuid::Uuid;

impl Conversation {
    pub fn entries(&self) -> Vec<prompts::Model> {
        entries_of(&self.doc)
    }

    pub fn results_of(&self, at: usize) -> Vec<prompts::Model> {
        let prompts = self.doc.get_list(PROMPTS);
        let mut results = Vec::new();
        for place in at + 1..prompts.len() {
            let Some(loro::ValueOrContainer::Container(Container::Map(entry))) = prompts.get(place)
            else {
                break;
            };
            if row_at(&entry) || !asked_by(&entry, at) {
                break;
            }
            if let Some(record) = record_of(&entry) {
                results.push(record);
            }
        }
        results
    }

    pub fn record_at(&self, at: usize) -> Option<prompts::Model> {
        record_of(&self.record_map_at(at)?)
    }

    pub fn row_count(&self) -> usize {
        self.doc.get_list(PROMPTS).len()
    }

    pub fn writing(&self) -> Option<Uuid> {
        let map = self.doc.get_map(WRITING);
        if !matches!(
            map.get("writing"),
            Some(loro::ValueOrContainer::Value(loro::LoroValue::Bool(true)))
        ) {
            return None;
        }
        let at = match map.get("at") {
            Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(at))) => {
                usize::try_from(at).ok()?
            }
            _ => return None,
        };
        uuid_at(&self.record_map_at(at)?, ID)
    }

    pub fn watch_record(
        &self,
        at: usize,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Option<loro::Subscription> {
        let map = self.record_map_at(at)?;
        Some(self.doc.subscribe(&map.id(), Arc::new(move |_| wake())))
    }

    pub fn record_map_at(&self, at: usize) -> Option<LoroMap> {
        match self.doc.get_list(PROMPTS).get(at)? {
            loro::ValueOrContainer::Container(Container::Map(entry)) => Some(entry),
            _ => None,
        }
    }

    /// The record `id` is kept in, from the end of the list back: a record
    /// only ever joins at the end, so the one a settle writes over is the one
    /// or a few places back from it — never a walk of the whole conversation.
    pub fn record_map_of(&self, id: Uuid) -> Option<LoroMap> {
        let prompts = self.doc.get_list(PROMPTS);
        (0..prompts.len()).rev().find_map(|at| {
            let map = self.record_map_at(at)?;
            (uuid_at(&map, ID) == Some(id)).then_some(map)
        })
    }
}

pub fn tool_calls_of(entry: &LoroMap) -> Option<Vec<String>> {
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

pub fn row_at(entry: &LoroMap) -> bool {
    match map_at(entry, "prompt") {
        Some(prompt) => string_at(&prompt, "role").as_deref() != Some("tool_result"),
        None => true,
    }
}

pub fn asked_by(entry: &LoroMap, at: usize) -> bool {
    !matches!(
        entry.get(RESULT),
        Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(named)))
            if usize::try_from(named).ok() != Some(at)
    )
}

pub fn string_at(map: &LoroMap, key: &str) -> Option<String> {
    match map.get(key)? {
        loro::ValueOrContainer::Value(loro::LoroValue::String(text)) => Some(text.to_string()),
        loro::ValueOrContainer::Container(Container::Text(text)) => Some(text.to_string()),
        _ => None,
    }
}

pub fn u32_at(map: &LoroMap, key: &str) -> Option<u32> {
    match map.get(key)? {
        loro::ValueOrContainer::Value(loro::LoroValue::I64(n)) => u32::try_from(n).ok(),
        loro::ValueOrContainer::Value(loro::LoroValue::Double(n)) => {
            (n >= 0.0 && n <= u32::MAX as f64).then_some(n as u32)
        }
        _ => None,
    }
}

pub fn uuid_at(map: &LoroMap, key: &str) -> Option<Uuid> {
    Uuid::parse_str(&string_at(map, key)?).ok()
}

pub fn time_at(map: &LoroMap, key: &str) -> Option<DateTime<Utc>> {
    match map.get(key)? {
        loro::ValueOrContainer::Value(loro::LoroValue::String(text)) => {
            DateTime::parse_from_rfc3339(&text)
                .ok()
                .map(|at| at.with_timezone(&Utc))
        }
        // A `chrono` time may also be kept as the parts it is made of.
        loro::ValueOrContainer::Container(Container::Map(parts)) => {
            let seconds = u32_at(&parts, "secs")? as i64;
            let nanos = u32_at(&parts, "nanos").unwrap_or(0);
            DateTime::<Utc>::from_timestamp(seconds, nanos)
        }
        _ => None,
    }
}

pub fn map_at(map: &LoroMap, key: &str) -> Option<LoroMap> {
    match map.get(key)? {
        loro::ValueOrContainer::Container(Container::Map(inner)) => Some(inner),
        _ => None,
    }
}

pub fn list_at(map: &LoroMap, key: &str) -> Option<LoroList> {
    match map.get(key)? {
        loro::ValueOrContainer::Container(Container::List(list)) => Some(list),
        _ => None,
    }
}

pub fn sender_info_at(sender: &LoroMap) -> Option<SenderInfo> {
    let from = map_at(sender, "from")?;
    Some(SenderInfo {
        from: sender_from(&from)?,
        sent_at: time_at(sender, "sent_at")?,
    })
}

pub fn sender_of(meta: &LoroMap) -> Option<SenderInfo> {
    let sender = map_at(meta, "sender")?;
    // The sender is `from` — a map carrying its own tag — beside when it was
    // sent: the shape the record's own serialisation has.
    let from = map_at(&sender, "from")?;
    Some(SenderInfo {
        from: sender_from(&from)?,
        sent_at: time_at(&sender, "sent_at")?,
    })
}

pub fn sender_from(sender: &LoroMap) -> Option<Sender> {
    Some(match string_at(sender, "kind")?.as_str() {
        "client" => Sender::Client {
            connect_id: string_at(sender, "connect_id")?,
            machine: string_at(sender, "machine")?,
        },
        "agent" => Sender::Agent {
            name: string_at(sender, "name")?,
        },
        "report" => Sender::Report {
            name: string_at(sender, "name")?,
        },
        "anonymous" => Sender::Anonymous,
        "channel" => Sender::Channel {
            channel: string_at(sender, "channel")?,
            conversation: string_at(sender, "conversation")?,
            from: string_at(sender, "from")?,
            display: string_at(sender, "display"),
            tips: string_at(sender, "tips"),
        },
        _ => return None,
    })
}

pub fn state_at(meta: &LoroMap) -> State {
    match string_at(meta, "state").as_deref() {
        Some("writing") => State::Writing,
        Some("cut") => State::Cut,
        _ => State::Done,
    }
}

pub fn record_of(map: &LoroMap) -> Option<prompts::Model> {
    Some(prompts::Model {
        id: uuid_at(map, "id")?,
        parent_id: uuid_at(map, "parent_id"),
        created_at: time_at(map, "created_at")?,
        sender: sender_of(map),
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

pub fn prompt_of(map: &LoroMap) -> Option<crate::prompt::Prompt> {
    let prompt = map_at(map, "prompt")?;
    let kind = string_at(&prompt, "kind")?;
    Some(match kind.as_str() {
        "provider" => crate::prompt::Prompt::Provider(ride_std_core::types::Prompt {
            role: role_at(&prompt)?,
            content: blocks_of(map),
        }),
        "compaction" => crate::prompt::Prompt::Compaction(crate::prompt::Compaction {
            content: blocks_of(map),
        }),
        "notice" => crate::prompt::Prompt::Notice(notice_of(&prompt)?),
        _ => return None,
    })
}

pub fn notice_of(prompt: &LoroMap) -> Option<crate::prompt::Notice> {
    Some(match string_at(prompt, "notice")?.as_str() {
        "interrupted" => crate::prompt::Notice::Interrupted,
        "failed" => crate::prompt::Notice::Failed {
            message: string_at(prompt, "message").unwrap_or_default(),
        },
        _ => return None,
    })
}

pub fn role_at(prompt: &LoroMap) -> Option<ride_std_core::types::Role> {
    Some(match string_at(prompt, "role")?.as_str() {
        "user" => ride_std_core::types::Role::User,
        "assistant" => ride_std_core::types::Role::Assistant,
        "tool" | "tool_result" => ride_std_core::types::Role::ToolResult,
        "system" => ride_std_core::types::Role::System,
        _ => return None,
    })
}

pub fn row_of(
    record: &prompts::Model,
) -> Result<serde_json::Map<String, serde_json::Value>, RideError> {
    let mut meta = record.clone();
    if let Some(content) = content_mut(&mut meta.prompt) {
        content.clear();
    }
    match serde_json::to_value(meta)? {
        serde_json::Value::Object(fields) => Ok(fields),
        _ => Ok(serde_json::Map::new()),
    }
}

pub fn data_of(map: &LoroMap) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    map.for_each(|key, value| {
        object.insert(key.to_string(), read_data(value));
    });
    serde_json::Value::Object(object)
}

pub fn read_data(value: loro::ValueOrContainer) -> serde_json::Value {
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

pub fn block_of(value: loro::ValueOrContainer) -> Option<ContentBlock> {
    let loro::ValueOrContainer::Container(Container::Map(block)) = value else {
        return None;
    };
    Some(match string_at(&block, "type")?.as_str() {
        "text" => ContentBlock::Text {
            text: block_text(&block),
        },
        "image" => ContentBlock::Image {
            source: image_source(&block)?,
        },
        "thinking" => ContentBlock::Thinking(Thinking {
            text: block_text(&block),
            signature: string_at(&block, "signature"),
        }),
        "tool_call" | "tool_use" => ContentBlock::ToolCall(ToolCall {
            id: string_at(&block, "id")?,
            name: string_at(&block, "name")?,
            input: json_at(&block, "input").unwrap_or(serde_json::Value::Null),
        }),
        "tool_result" => ContentBlock::ToolResult(tool_result_of(&block)?),
        _ => return None,
    })
}

pub fn image_source(block: &LoroMap) -> Option<ImageSource> {
    let source = map_at(block, "source")?;
    Some(match string_at(&source, "type")?.as_str() {
        "url" => ImageSource::Url {
            url: string_at(&source, "url")?,
        },
        "base64" => ImageSource::Base64 {
            media_type: string_at(&source, "media_type")?,
            data: string_at(&source, "data")?,
        },
        _ => return None,
    })
}

pub fn tool_result_of(block: &LoroMap) -> Option<ToolResult> {
    Some(ToolResult {
        tool_use_id: string_at(block, "tool_use_id")?,
        name: string_at(block, "name")?,
        // A result's blocks are kept where every record keeps its content:
        // written by the same walk, read by the same key.
        content: blocks_of(block),
        is_error: matches!(
            block.get("is_error"),
            Some(loro::ValueOrContainer::Value(loro::LoroValue::Bool(true)))
        ),
        started_at: time_at(block, "started_at"),
        ended_at: time_at(block, "ended_at"),
    })
}

pub fn json_at(map: &LoroMap, key: &str) -> Option<serde_json::Value> {
    map.get(key).map(read_data)
}

pub fn blocks_of(map: &LoroMap) -> Vec<ContentBlock> {
    list_at(map, BLOCKS)
        .map(|list| {
            (0..list.len())
                .filter_map(|at| list.get(at))
                .filter_map(block_of)
                .collect()
        })
        .unwrap_or_default()
}

pub fn block_text(map: &LoroMap) -> String {
    match map.get(TEXT) {
        Some(loro::ValueOrContainer::Container(Container::Text(text))) => text.to_string(),
        Some(loro::ValueOrContainer::Value(loro::LoroValue::String(text))) => text.to_string(),
        _ => String::new(),
    }
}

pub fn entries_of(doc: &LoroDoc) -> Vec<prompts::Model> {
    let prompts = doc.get_list(PROMPTS);
    (0..prompts.len())
        .filter_map(|at| match prompts.get(at)? {
            loro::ValueOrContainer::Container(Container::Map(entry)) => record_of(&entry),
            _ => None,
        })
        .collect()
}

pub fn content_mut(prompt: &mut crate::prompt::Prompt) -> Option<&mut Vec<ContentBlock>> {
    match prompt {
        crate::prompt::Prompt::Provider(prompt) => Some(&mut prompt.content),
        crate::prompt::Prompt::Compaction(compaction) => Some(&mut compaction.content),
        crate::prompt::Prompt::Notice(_) => None,
    }
}

pub fn inline_image_dropped(block: &ContentBlock) -> Option<ContentBlock> {
    match block {
        ContentBlock::Image {
            source: ImageSource::Base64 { .. },
        } => None,
        ContentBlock::ToolResult(result) => {
            let content: Vec<ContentBlock> = result
                .content
                .iter()
                .filter_map(inline_image_dropped)
                .collect();
            Some(ContentBlock::ToolResult(ToolResult {
                content,
                ..result.clone()
            }))
        }
        other => Some(other.clone()),
    }
}

pub fn content_of(record: &prompts::Model) -> &[ContentBlock] {
    match &record.prompt {
        crate::prompt::Prompt::Provider(prompt) => &prompt.content,
        crate::prompt::Prompt::Compaction(compaction) => &compaction.content,
        crate::prompt::Prompt::Notice(_) => &[],
    }
}

pub fn role_name(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::ToolResult => "tool_result",
    }
}

pub fn role_of(map: &LoroMap) -> Option<Role> {
    match string_at(map, "role")?.as_str() {
        "user" => Some(Role::User),
        "tool_result" => Some(Role::ToolResult),
        "assistant" => Some(Role::Assistant),
        "system" => Some(Role::System),
        _ => None,
    }
}
