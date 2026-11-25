//! The reading half of the conversation: a row of the document as a
//! record, a record as the fields it keeps, and the lookups the rows
//! answer. The document is the shape; these are the two directions.

use super::*;
use crate::error::RideError;
use crate::prompt::State;
use crate::store::model::prompts;
use crate::wit::ride::std_protocol::types::{
    Base64Image, ContentBlock, ImageSource, Role, Thinking, ToolCall, ToolDisplayMeta,
    ToolDisplayStyle, ToolResult, ToolResultBlock,
};
use chrono::{DateTime, Utc};
use loro::{Container, ContainerTrait, LoroDoc, LoroList, LoroMap};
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

    /// The place `id` stands at, searched from the end back: a record only
    /// ever joins at the end, so the one a settle writes over is one or a few
    /// places back from it — never a walk of the whole conversation.
    pub fn place_of(&self, id: Uuid) -> Option<usize> {
        let prompts = self.doc.get_list(PROMPTS);
        (0..prompts.len()).rev().find(|at| {
            self.record_map_at(*at)
                .is_some_and(|map| uuid_at(&map, ID) == Some(id))
        })
    }

    /// The record `id` is kept in, in the place the id search names.
    pub fn record_map_of(&self, id: Uuid) -> Option<LoroMap> {
        self.record_map_at(self.place_of(id)?)
    }

    /// The record `id` is kept in, decoded: one record, found by the id
    /// lookup that already walks only metadata from the end.
    pub fn record_by_id(&self, id: Uuid) -> Option<prompts::Model> {
        record_of(&self.record_map_of(id)?)
    }

    /// What the agent goes on from: the last summary, the tail that summary
    /// chose to keep, then everything written after it, oldest first. Finding
    /// where the summary and its tail stand walks metadata only — a state, a
    /// kind and an anchor id per place, never a record's content — and only
    /// the records past that point are decoded, so a history folded many
    /// times costs its tail rather than the whole of it.
    pub fn context_entries(&self) -> Vec<prompts::Model> {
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
        // The summary is the head the kept tail is read under.
        context.extend(record_of(&summary));
        for at in kept_from..summary_at {
            let Some(entry) = self.record_map_at(at) else {
                continue;
            };
            // A summary inside the kept tail is folded into this one.
            if is_compaction_meta(&entry) {
                continue;
            }
            context.extend(record_of(&entry));
        }
        context.extend((summary_at + 1..len).filter_map(|at| record_of(&self.record_map_at(at)?)));
        context
    }
}

/// Whether `entry` is a summary, read off its metadata without decoding it.
fn is_compaction_meta(entry: &LoroMap) -> bool {
    map_at(entry, "prompt")
        .and_then(|prompt| string_at(&prompt, "kind"))
        .as_deref()
        == Some("compaction")
}

/// Whether `entry` replaces everything before it, read off its metadata: a
/// summary written whole. A summary cut short replaces nothing, and its
/// content is never decoded to find that out.
fn compacts_meta(entry: &LoroMap) -> bool {
    state_at(entry) == State::Done && is_compaction_meta(entry)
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

pub fn extra_of(map: &LoroMap) -> crate::types_ext::Extra {
    let Some(extra) = map_at(map, "extra") else {
        return Default::default();
    };
    let mut out = crate::types_ext::Extra::new();
    extra.for_each(|key, value| {
        out.insert(key.to_string(), read_data(value));
    });
    out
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
        "provider" => crate::prompt::Prompt::Provider(
            crate::wit::ride::std_protocol::types::Prompt::with_extra(
                role_at(&prompt)?,
                blocks_of(map),
                extra_of(&prompt),
            ),
        ),
        "compaction" => crate::prompt::Prompt::Compaction(crate::prompt::Compaction {
            content: blocks_of(map),
            kept_from: uuid_at(&prompt, "kept_from"),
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

pub fn role_at(prompt: &LoroMap) -> Option<crate::wit::ride::std_protocol::types::Role> {
    Some(match string_at(prompt, "role")?.as_str() {
        "user" => crate::wit::ride::std_protocol::types::Role::User,
        "assistant" => crate::wit::ride::std_protocol::types::Role::Assistant,
        "tool" | "tool_result" => crate::wit::ride::std_protocol::types::Role::ToolResult,
        "system" => crate::wit::ride::std_protocol::types::Role::System,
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
    let mut fields = match serde_json::to_value(meta)? {
        serde_json::Value::Object(fields) => fields,
        _ => return Ok(serde_json::Map::new()),
    };
    // The document's schema predates the WIT types. A generated `Role`
    // serialises as "User" and a prompt's context as an `extra_json` string,
    // while `prompt_of` / `role_at` / `extra_of` still read the original
    // lower-case role and the structured `extra` map. Rewrite both here so
    // snapshots stay byte-compatible with the ones the hand-written types
    // produced, and so every record can be read back at all.
    if let (Some(prompt), crate::prompt::Prompt::Provider(provider)) = (
        fields
            .get_mut("prompt")
            .and_then(serde_json::Value::as_object_mut),
        &record.prompt,
    ) {
        prompt.insert("role".into(), serde_json::json!(role_name(provider.role)));
        prompt.remove("extra_json");
        let extra = provider.extra();
        if !extra.is_empty() {
            prompt.insert("extra".into(), serde_json::to_value(extra)?);
        }
    }
    Ok(fields)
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
        "text" => ContentBlock::Text(block_text(&block)),
        "image" => ContentBlock::Image(image_source(&block)?),
        "thinking" => ContentBlock::Thinking(Thinking {
            text: block_text(&block),
            signature: string_at(&block, "signature"),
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

pub fn image_source(block: &LoroMap) -> Option<ImageSource> {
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

/// RFC3339-string form of a Loro timestamp, normalised through chrono.
pub fn display_style_name(style: ToolDisplayStyle) -> &'static str {
    match style {
        ToolDisplayStyle::Code => "code",
        ToolDisplayStyle::Prose => "prose",
        ToolDisplayStyle::Path => "path",
    }
}

pub fn display_style_of(name: &str) -> ToolDisplayStyle {
    match name {
        "prose" => ToolDisplayStyle::Prose,
        "path" => ToolDisplayStyle::Path,
        _ => ToolDisplayStyle::Code,
    }
}

/// Read a tool's presentation hints field by field. Old snapshots kept the
/// style as a lower-case string and omitted absent optional fields, so a
/// missing `tail_preview` means false rather than a parse failure.
pub fn display_of(map: &LoroMap) -> Option<ToolDisplayMeta> {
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

pub fn time_string_at(map: &LoroMap, key: &str) -> Option<String> {
    time_at(map, key).map(|at| at.to_rfc3339())
}

/// Result content is stored under the same `blocks` key as every record, but
/// WIT forbids nesting a `ContentBlock` in a result; narrow it to the subset.
pub fn tool_result_blocks(map: &LoroMap) -> Vec<ToolResultBlock> {
    blocks_of(map)
        .into_iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(ToolResultBlock::Text(text)),
            ContentBlock::Image(source) => Some(ToolResultBlock::Image(source)),
            _ => None,
        })
        .collect()
}

pub fn tool_result_of(block: &LoroMap) -> Option<ToolResult> {
    Some(ToolResult {
        tool_use_id: string_at(block, "tool_use_id")?,
        name: string_at(block, "name")?,
        // A result's blocks are kept where every record keeps its content:
        // written by the same walk, read by the same key.
        content: tool_result_blocks(block),
        is_error: matches!(
            block.get("is_error"),
            Some(loro::ValueOrContainer::Value(loro::LoroValue::Bool(true)))
        ),
        started_at: time_string_at(block, "started_at"),
        ended_at: time_string_at(block, "ended_at"),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Body, Entry};
    use crate::prompt::Compaction;

    fn record(body: Body, state: State) -> prompts::Model {
        let mut entry = Entry::new(body);
        entry.state = state;
        crate::prompt::record(&entry, None)
    }

    fn said(role: Role, text: &str) -> Body {
        Body::Provider(crate::wit::ride::std_protocol::types::Prompt::new(
            role,
            vec![ContentBlock::Text(text.into())],
        ))
    }

    fn summary(text: &str, kept_from: Option<Uuid>) -> Body {
        Body::Compaction(Compaction {
            content: vec![ContentBlock::Text(text.into())],
            kept_from,
        })
    }

    #[test]
    fn a_legacy_display_map_is_read_with_defaults() {
        // The shape older snapshots wrote: lower-case style and no optional
        // fields. A generated struct's serde would have rejected it.
        let doc = LoroDoc::new();
        let block = doc.get_map("block");
        let held = block.ensure_mergeable_map("display").expect("child map");
        held.insert("verb", "run").expect("write verb");
        held.insert("style", "path").expect("write style");
        let display = display_of(&block).expect("a display");
        assert_eq!(display.style, ToolDisplayStyle::Path);
        assert_eq!(display.verb.as_deref(), Some("run"));
        assert!(!display.tail_preview);
        assert!(display.summary_key.is_none());
        assert!(display.location_key.is_none());
    }

    #[test]
    fn a_tool_display_round_trips_with_the_lower_case_style() {
        let display = ToolDisplayMeta {
            verb: Some("run".into()),
            style: ToolDisplayStyle::Path,
            tail_preview: true,
            summary_key: Some("path".into()),
            location_key: None,
        };
        let call = ToolCall::with_input(
            "call-1".into(),
            "read".into(),
            &serde_json::json!({ "path": "a" }),
            Some(display.clone()),
        );
        let body = Body::Provider(crate::wit::ride::std_protocol::types::Prompt::new(
            Role::Assistant,
            vec![ContentBlock::ToolCall(call)],
        ));
        let record = crate::prompt::record(&Entry::new(body), None);
        let conversation = Conversation::from_records(&[record]).expect("a conversation");
        let read = conversation.record_at(0).expect("the record");
        let crate::prompt::Prompt::Provider(prompt) = &read.prompt else {
            panic!("still a provider prompt");
        };
        let Some(ContentBlock::ToolCall(call)) = prompt.content.first() else {
            panic!("still a tool call");
        };
        assert_eq!(call.display, Some(display));
    }

    #[test]
    fn a_prompt_with_extra_round_trips_through_the_loro_schema() {
        let mut extra = crate::types_ext::Extra::new();
        extra.insert("source".into(), serde_json::json!("web"));
        extra.insert("attempt".into(), serde_json::json!(2));
        let body = Body::Provider(crate::wit::ride::std_protocol::types::Prompt::with_extra(
            Role::User,
            vec![ContentBlock::Text("hello".into())],
            extra.clone(),
        ));
        let record = crate::prompt::record(&Entry::new(body), None);

        let fields = row_of(&record).expect("metadata");
        let prompt = fields["prompt"].as_object().expect("prompt metadata");
        assert_eq!(prompt["role"], serde_json::json!("user"));
        assert_eq!(prompt["extra"], serde_json::to_value(&extra).unwrap());
        assert!(
            prompt.get("extra_json").is_none(),
            "no WIT field name on disk"
        );

        let conversation =
            Conversation::from_records(std::slice::from_ref(&record)).expect("a conversation");
        assert_eq!(conversation.record_at(0), Some(record));
    }

    /// A record is found by its id through the metadata the document keeps
    /// beside it, not by decoding the records around it.
    #[test]
    fn a_record_is_found_by_id_without_decoding_its_neighbours() {
        let records = [
            record(said(Role::User, "one"), State::Done),
            record(said(Role::Assistant, "two"), State::Done),
        ];
        let conversation = Conversation::from_records(&records).expect("a conversation");
        assert_eq!(conversation.place_of(records[0].id), Some(0));
        assert_eq!(
            conversation.record_by_id(records[0].id),
            Some(records[0].clone())
        );
        assert_eq!(
            conversation.record_by_id(records[1].id),
            Some(records[1].clone())
        );
        assert_eq!(conversation.record_by_id(Uuid::now_v7()), None);
    }

    /// The context starts at the last summary that was written whole: the
    /// records before it are not decoded at all.
    #[test]
    fn context_starts_at_the_last_compaction_that_was_written_whole() {
        let records = [
            record(said(Role::User, "old"), State::Done),
            record(said(Role::Assistant, "old answer"), State::Done),
            record(summary("folded", None), State::Done),
            record(said(Role::User, "new"), State::Done),
        ];
        let conversation = Conversation::from_records(&records).expect("a conversation");
        let context: Vec<Uuid> = conversation
            .context_entries()
            .iter()
            .map(|record| record.id)
            .collect();
        assert_eq!(context, vec![records[2].id, records[3].id]);
    }

    /// The tail a summary chose to keep is read under the summary, oldest
    /// first.
    #[test]
    fn a_summary_carries_the_tail_it_chose_to_keep() {
        let mut records = [
            record(said(Role::User, "dropped"), State::Done),
            record(said(Role::Assistant, "kept"), State::Done),
            record(said(Role::User, "also kept"), State::Done),
            record(summary("folded", None), State::Done),
            record(said(Role::Assistant, "after"), State::Done),
        ];
        let kept = records[1].id;
        records[3] = record(summary("folded", Some(kept)), State::Done);
        let conversation = Conversation::from_records(&records).expect("a conversation");
        let context: Vec<Uuid> = conversation
            .context_entries()
            .iter()
            .map(|record| record.id)
            .collect();
        assert_eq!(
            context,
            vec![records[3].id, records[1].id, records[2].id, records[4].id]
        );
    }

    /// A later summary that keeps a tail reaching past an earlier summary
    /// folds that earlier one away: the context is one summary, its kept
    /// tail and what followed, never a summary inside a summary's tail.
    #[test]
    fn a_later_summary_folds_the_summary_inside_its_kept_tail() {
        let mut records = [
            record(said(Role::User, "kept from"), State::Done),
            record(summary("first", None), State::Done),
            record(said(Role::Assistant, "kept too"), State::Done),
            record(summary("second", None), State::Done),
            record(said(Role::User, "after"), State::Done),
        ];
        let kept = records[0].id;
        records[3] = record(summary("second", Some(kept)), State::Done);
        let conversation = Conversation::from_records(&records).expect("a conversation");
        let context: Vec<Uuid> = conversation
            .context_entries()
            .iter()
            .map(|record| record.id)
            .collect();
        assert_eq!(
            context,
            vec![records[3].id, records[0].id, records[2].id, records[4].id]
        );
    }

    /// A summary cut short replaces nothing, so the whole history stays the
    /// agent's context.
    #[test]
    fn a_summary_cut_short_replaces_nothing() {
        let records = [
            record(said(Role::User, "old"), State::Done),
            record(summary("half", None), State::Cut),
            record(said(Role::User, "new"), State::Done),
        ];
        let conversation = Conversation::from_records(&records).expect("a conversation");
        assert_eq!(conversation.context_entries().len(), 3);
    }
}
