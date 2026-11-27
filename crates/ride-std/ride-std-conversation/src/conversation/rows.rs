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
use loro::event::{Diff, DiffEvent, ListDiffItem};
use loro::{Container, ContainerID, ContainerTrait, Index, LoroDoc, LoroList, LoroMap};
use std::collections::BTreeSet;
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

/// The largest number of rows one move names. Past it a move says the whole
/// conversation moved: a list of places too long to read again is no better
/// than the one word that makes a screen read what it draws.
const MAX_NAMED_ROWS: usize = 1024;

/// What the rows of a conversation did since the move before, as a screen is
/// told it: which to read again, or that any of them may have changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowMove {
    /// Every row may have changed: a screen reads again whatever it draws.
    Whole,
    /// The rows to read again, by the place a screen asks for them. `listing`
    /// is how long the listing is now, when that changed.
    Rows {
        listing: Option<usize>,
        changed: Vec<usize>,
    },
}

/// What a document reported about its records since the move before: filled
/// by [`Conversation::watch_rows`] and read once by [`Conversation::row_move`].
#[derive(Debug, Default)]
pub struct RowTouched {
    /// The places whose record changed.
    records: BTreeSet<usize>,
    /// The first place at which the listing gained or lost a record, when it did.
    structure_from: Option<usize>,
    /// Whether a change was seen that these two do not describe.
    unmappable: bool,
}

impl RowTouched {
    /// Notes one change event of the document whose records `prompts` lists.
    /// Only the event is read: the document may still be taking the change.
    pub fn note(&mut self, prompts: &ContainerID, event: &DiffEvent<'_>) {
        for changed in &event.events {
            // A change that is not under the listing — the state, the inbox,
            // the configuration — is no record's.
            if changed.path.first().is_none_or(|(root, _)| root != prompts) {
                continue;
            }
            if changed.is_unknown {
                self.unmappable = true;
            }
            match changed.path.get(1) {
                // Inside the record at that place: a field of it, or a block.
                Some((_, Index::Seq(at))) => {
                    self.records.insert(*at);
                }
                // The listing itself: what joined or left, and where.
                None => self.note_listing(&changed.diff),
                Some(_) => self.unmappable = true,
            }
        }
    }

    /// Walks a change to the listing, keeping the first place it starts at.
    fn note_listing(&mut self, diff: &Diff<'_>) {
        let Diff::List(items) = diff else {
            self.unmappable = true;
            return;
        };
        let mut at = 0;
        for item in items {
            match item {
                ListDiffItem::Retain { retain } => at += retain,
                ListDiffItem::Insert { insert, is_move } => {
                    if *is_move {
                        self.unmappable = true;
                    }
                    self.joined_or_left(at);
                    at += insert.len();
                }
                ListDiffItem::Delete { .. } => self.joined_or_left(at),
            }
        }
    }

    fn joined_or_left(&mut self, at: usize) {
        self.structure_from = Some(self.structure_from.map_or(at, |from| from.min(at)));
    }
}

impl Conversation {
    /// Reports every change the document takes, for the move it makes:
    /// `touched` is filled here and read by [`Self::row_move`], by no one else.
    pub fn watch_rows(&self, touched: Arc<Mutex<RowTouched>>) -> Subscription {
        let prompts = self.doc.get_list(PROMPTS).id();
        self.doc.subscribe_root(Arc::new(move |event| {
            touched
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .note(&prompts, &event);
        }))
    }

    /// The move the document made since `touched` was filled: which rows a
    /// screen reads again, by the place it asks for them. `previous_len` is
    /// how long the listing was at the move before.
    ///
    /// A row is named when its own record changed, when a result it asked for
    /// changed or joined, or when the listing changed at or before it: every
    /// place from a join or a leave on may hold another record, and the row
    /// before it may have taken the newcomer as its result. What cannot be
    /// placed is not guessed at — the whole conversation is said to have moved.
    pub fn row_move(&self, touched: RowTouched, previous_len: usize) -> RowMove {
        let len = self.row_count();
        let listing = (len != previous_len).then_some(len);
        if touched.unmappable {
            return RowMove::Whole;
        }
        let mut changed = BTreeSet::new();
        for at in touched.records {
            if let Some(row) = self.row_at_place(at) {
                changed.insert(row);
            }
        }
        if let Some(from) = touched.structure_from {
            if from > 0 {
                changed.insert(from - 1);
            }
            changed.extend(from..len);
        }
        if changed.len() > MAX_NAMED_ROWS {
            return RowMove::Whole;
        }
        RowMove::Rows {
            listing,
            changed: changed.into_iter().collect(),
        }
    }

    /// The row the record at `at` is drawn as: itself, or for a tool result
    /// the nearest row above it, the one that absorbed it.
    fn row_at_place(&self, at: usize) -> Option<usize> {
        (0..=at)
            .rev()
            .find(|place| self.record_map_at(*place).is_some_and(|map| row_at(&map)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Body, Entry};
    use crate::prompt::Compaction;
    use loro::event::ContainerDiff;
    use std::sync::Mutex;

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

    /// What a row's view is shaped from: its record, the results its calls
    /// answered, and whether it is the last row.
    #[derive(Debug, PartialEq)]
    struct RowInputs {
        record: prompts::Model,
        results: Vec<prompts::Model>,
        last: bool,
    }

    /// What each row's view is shaped from, by place: its record, the results
    /// its calls answered, and whether it is the last row. A place that holds
    /// a tool result is no row — the row above draws it — and reads `None`.
    fn inputs_of(conversation: &Conversation) -> Vec<Option<RowInputs>> {
        let len = conversation.row_count();
        (0..len)
            .map(|at| {
                conversation
                    .record_map_at(at)
                    .filter(row_at)
                    .and_then(|_| conversation.record_at(at))
                    .map(|record| RowInputs {
                        results: conversation.results_of(at),
                        record,
                        last: at + 1 == len,
                    })
            })
            .collect()
    }

    /// A conversation whose document is watched, as the engine watches it:
    /// every change is turned into the move it made.
    struct Watched {
        conversation: Conversation,
        touched: Arc<Mutex<RowTouched>>,
        _watch: Subscription,
        listing: usize,
    }

    impl Watched {
        fn new(records: &[prompts::Model]) -> Self {
            let conversation = Conversation::from_records(records).expect("a conversation");
            let touched: Arc<Mutex<RowTouched>> = Arc::default();
            let _watch = conversation.watch_rows(Arc::clone(&touched));
            Self {
                listing: conversation.row_count(),
                conversation,
                touched,
                _watch,
            }
        }

        /// The move the document made since the move before.
        fn moved(&mut self) -> RowMove {
            let touched = std::mem::take(&mut *self.touched.lock().unwrap());
            let moved = self.conversation.row_move(touched, self.listing);
            match &moved {
                RowMove::Whole => self.listing = self.conversation.row_count(),
                RowMove::Rows { listing, .. } => {
                    if let Some(listing) = listing {
                        self.listing = *listing;
                    }
                }
            }
            moved
        }

        /// Makes `change`, and holds the move it made to two things: it is
        /// `expected`, and every row it does not name kept what it is read
        /// from. A row named needlessly is waste; a row changed and not named
        /// is a screen left drawing what is no longer there.
        fn change(&mut self, expected: RowMove, change: impl FnOnce(&Conversation)) {
            let before = inputs_of(&self.conversation);
            change(&self.conversation);
            let moved = self.moved();
            assert_eq!(moved, expected, "the move the change made");
            let RowMove::Rows { changed, .. } = &moved else {
                return;
            };
            let after = inputs_of(&self.conversation);
            for (at, (before, after)) in before.iter().zip(&after).enumerate() {
                if !changed.contains(&at) {
                    assert_eq!(before, after, "row {at} was not named by the move");
                }
            }
        }
    }

    fn asked(text: &str) -> prompts::Model {
        record(said(Role::User, text), State::Done)
    }

    fn reply(text: &str) -> prompts::Model {
        record(said(Role::Assistant, text), State::Done)
    }

    /// A record being written into, as a model's answer is while it streams.
    fn answering() -> prompts::Model {
        record(said(Role::Assistant, ""), State::Writing)
    }

    /// A record holding one tool call, the way a model asks for one.
    fn calling() -> prompts::Model {
        let call = ToolCall::with_input("call-1".into(), "ls".into(), &serde_json::json!({}), None);
        let body = Body::Provider(crate::wit::ride::std_protocol::types::Prompt::new(
            Role::Assistant,
            vec![ContentBlock::ToolCall(call)],
        ));
        record(body, State::Done)
    }

    /// The answer to `calling`, as a record of its own.
    fn answer(state: State) -> prompts::Model {
        let result = ToolResult {
            tool_use_id: "call-1".into(),
            name: "ls".into(),
            content: vec![ToolResultBlock::Text("a.txt".into())],
            is_error: false,
            started_at: None,
            ended_at: None,
        };
        let body = Body::Provider(crate::wit::ride::std_protocol::types::Prompt::new(
            Role::ToolResult,
            vec![ContentBlock::ToolResult(result)],
        ));
        record(body, state)
    }

    /// A token is a change to the one record it lands in.
    #[test]
    fn a_token_names_the_row_it_lands_in() {
        let mut watched = Watched::new(&[asked("list the files"), answering()]);
        watched.change(
            RowMove::Rows {
                listing: None,
                changed: vec![1],
            },
            |conversation| {
                conversation
                    .draft_apply(&crate::wit::ride::std_protocol::types::PromptDelta::Text(
                        "Here".into(),
                    ))
                    .expect("a token lands");
            },
        );
    }

    /// A result is a record of its own, drawn by the row that asked for it:
    /// its joining names that row and itself, and nothing before it.
    #[test]
    fn a_result_names_the_row_that_asked_for_it() {
        let mut watched = Watched::new(&[asked("list the files"), calling()]);
        watched.change(
            RowMove::Rows {
                listing: Some(3),
                changed: vec![1, 2],
            },
            |conversation| {
                conversation
                    .append(&answer(State::Writing))
                    .expect("the result joins")
            },
        );
        // What streams into the result, and the result landing, are the asking
        // row's news and nobody else's.
        watched.change(
            RowMove::Rows {
                listing: None,
                changed: vec![1],
            },
            |conversation| {
                conversation
                    .draft_output("call-1", "a.txt")
                    .expect("the output streams");
            },
        );
        watched.change(
            RowMove::Rows {
                listing: None,
                changed: vec![1],
            },
            |conversation| {
                conversation
                    .rewrite(&answer(State::Done))
                    .expect("the answer lands")
            },
        );
    }

    /// A row that joins names itself and the row that was last: that row
    /// stopped being the last, which is part of what it reads as.
    #[test]
    fn a_row_that_joins_names_itself_and_the_row_that_was_last() {
        let mut watched = Watched::new(&[asked("one"), reply("first answer")]);
        watched.change(
            RowMove::Rows {
                listing: Some(3),
                changed: vec![1, 2],
            },
            |conversation| conversation.append(&asked("two")).expect("a row joins"),
        );
    }

    /// A row that leaves names the row that is last now, and the listing.
    #[test]
    fn a_row_that_leaves_names_the_row_that_is_last_now() {
        let mut watched = Watched::new(&[asked("one"), reply("first answer"), asked("two")]);
        watched.change(
            RowMove::Rows {
                listing: Some(2),
                changed: vec![1],
            },
            |conversation| {
                conversation
                    .document()
                    .get_list(crate::conversation::PROMPTS)
                    .delete(2, 1)
                    .expect("the row leaves");
                conversation.document().commit();
            },
        );
    }

    /// A record that joins before a row moves every row after it to another
    /// place: each is named.
    #[test]
    fn a_record_that_joins_before_a_row_names_every_row_after_it() {
        let mut watched = Watched::new(&[asked("one"), reply("first answer"), asked("two")]);
        watched.change(
            RowMove::Rows {
                listing: Some(4),
                changed: vec![0, 1, 2, 3],
            },
            |conversation| {
                conversation
                    .document()
                    .get_list(crate::conversation::PROMPTS)
                    .insert_container(0, LoroMap::new())
                    .expect("a record joins at the front");
                conversation.document().commit();
            },
        );
    }

    /// What is no record's — the agent's state, the inbox — names no row.
    #[test]
    fn a_change_outside_the_records_names_no_row() {
        let mut watched = Watched::new(&[asked("one")]);
        watched.change(
            RowMove::Rows {
                listing: None,
                changed: Vec::new(),
            },
            |conversation| {
                conversation
                    .set_state(&crate::wit::ride::std_protocol::types::Status::Answering)
                    .expect("the state is written");
            },
        );
    }

    /// A change that cannot be placed is not guessed at: the whole
    /// conversation is said to have moved.
    #[test]
    fn a_change_that_cannot_be_placed_says_the_whole_conversation_moved() {
        let conversation = Conversation::from_records(&[asked("one")]).expect("a conversation");
        let listing = conversation.row_count();
        let unplaced = RowTouched {
            unmappable: true,
            ..Default::default()
        };
        assert_eq!(conversation.row_move(unplaced, listing), RowMove::Whole);

        // A record moved inside the listing is one such change.
        let doc = LoroDoc::new();
        let prompts = doc.get_list(crate::conversation::PROMPTS).id();
        let path = vec![(
            prompts.clone(),
            Index::Key(crate::conversation::PROMPTS.into()),
        )];
        let moved = DiffEvent {
            triggered_by: loro::EventTriggerKind::Local,
            origin: "test",
            current_target: None,
            events: vec![ContainerDiff {
                target: &prompts,
                path: &path,
                is_unknown: false,
                diff: Diff::List(vec![ListDiffItem::Insert {
                    insert: Vec::new(),
                    is_move: true,
                }]),
            }],
        };
        let mut touched = RowTouched::default();
        touched.note(&prompts, &moved);
        assert_eq!(conversation.row_move(touched, listing), RowMove::Whole);
    }

    /// A move naming more rows than a screen can use says the whole
    /// conversation moved.
    #[test]
    fn a_move_naming_too_many_rows_says_the_whole_conversation_moved() {
        let records: Vec<prompts::Model> = (0..=MAX_NAMED_ROWS)
            .map(|at| asked(&format!("row {at}")))
            .collect();
        let conversation = Conversation::from_records(&records).expect("a conversation");
        let touched = RowTouched {
            records: (0..=MAX_NAMED_ROWS).collect(),
            ..Default::default()
        };
        assert_eq!(
            conversation.row_move(touched, records.len()),
            RowMove::Whole
        );
    }
}
