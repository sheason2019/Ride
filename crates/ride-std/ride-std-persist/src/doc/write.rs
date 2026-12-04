//! Writing half of the conversation document: appending a record, settling the
//! one being written, the tallies, the config and the extension namespaces.

use super::*;
use crate::ride::std_provider::types::{
    ContentBlock, ImageSource, Thinking, ToolCall, ToolDisplayMeta, ToolResultBlock, Usage,
};
use crate::types::{Notice, Prompt};
use loro::{Container, LoroList, LoroMap};

impl Conversation {
    pub fn append(&self, record: &Record) -> Result<(), String> {
        let (at, entry) = self.list(record)?;
        self.bind_result(record, &entry)?;
        self.count_spent(record)?;
        self.hold_open(at, entry)?;
        if record.state == State::Writing {
            self.mark_writing()?;
        }
        self.doc.commit();
        Ok(())
    }

    pub(crate) fn list(&self, record: &Record) -> Result<(usize, LoroMap), String> {
        let prompts = self.doc.get_list(PROMPTS);
        let at = prompts.len();
        let entry = prompts.push_container(LoroMap::new()).map_err(corrupt)?;
        self.write_record(&entry, record)?;
        Ok((at, entry))
    }

    pub(crate) fn bind_result(
        &self,
        record: &Record,
        result_entry: &LoroMap,
    ) -> Result<(), String> {
        let Prompt::Provider(prompt) = &record.prompt else {
            return Ok(());
        };
        if prompt.role != crate::ride::std_provider::types::Role::ToolResult {
            return Ok(());
        }
        let answering: Vec<String> = prompt
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::ToolResult(result) => Some(result.tool_use_id.clone()),
                _ => None,
            })
            .collect();
        let prompts = self.doc.get_list(PROMPTS);
        let at = prompts.len() - 1;
        let mut call_at = None;
        for back in (0..at).rev() {
            let Some(loro::ValueOrContainer::Container(Container::Map(entry))) = prompts.get(back)
            else {
                continue;
            };
            if !is_visible_row(&entry) {
                continue;
            }
            if tool_calls_of(&entry)
                .is_some_and(|calls| calls.iter().any(|id| answering.contains(id)))
            {
                call_at = Some(back);
            }
            break;
        }
        let Some(call) = call_at else {
            return Ok(());
        };
        if let Some(loro::ValueOrContainer::Container(Container::Map(entry))) = prompts.get(call) {
            entry.insert(CALL, at as i64).map_err(corrupt)?;
        }
        result_entry.insert(RESULT, call as i64).map_err(corrupt)?;
        Ok(())
    }

    pub fn rewrite(&self, record: &Record) -> Result<(), String> {
        self.settle(record)
    }

    fn settle(&self, record: &Record) -> Result<(), String> {
        let Some(map) = self.open_map().or_else(|| self.record_map_of(&record.id)) else {
            return Ok(());
        };
        let mut record = record.clone();
        record.parent_id = string_at(&map, "parent_id").or(record.parent_id);
        self.write_record(&map, &record)?;
        self.draft_end()?;
        self.count_spent(&record)?;
        self.doc.commit();
        Ok(())
    }

    pub(crate) fn hold_open(&self, at: usize, entry: LoroMap) -> Result<(), String> {
        self.doc
            .get_map(WRITING)
            .insert("at", at as i64)
            .map_err(corrupt)?;
        let (block, kind, call) = resume_point(&entry, false)?;
        self.set_open(Some(Open {
            record: entry,
            block,
            kind,
            call,
        }));
        Ok(())
    }

    /// Binds the stream handle to `entry` at the point a stream goes on from:
    /// the last text block of a tool result, or the last text or thought an
    /// assistant record wrote. A replacement resuming a stream calls this, so
    /// it appends to the block the screen already reads instead of forking a
    /// second one beside it.
    pub(crate) fn bind_from(&self, entry: LoroMap) -> Result<(), String> {
        let (block, kind, call) = resume_point(&entry, true)?;
        self.set_open(Some(Open {
            record: entry,
            block,
            kind,
            call,
        }));
        Ok(())
    }

    pub(crate) fn write_record(&self, entry: &LoroMap, record: &Record) -> Result<(), String> {
        put_fields_preserving(entry, &row_of(record)?, &[BLOCKS, CALL, RESULT])?;
        put_blocks(entry, record.content())
    }

    pub(crate) fn push_block(&self, map: &LoroMap, block: &ContentBlock) -> Result<(), String> {
        let blocks = map.ensure_mergeable_list(BLOCKS).map_err(corrupt)?;
        let entry = blocks.push_container(LoroMap::new()).map_err(corrupt)?;
        write_block(&entry, block)
    }

    // ---- tallies, config, state, recovery ----

    pub fn spent(&self) -> Spent {
        spent_of(self)
    }

    pub fn count_spent(&self, record: &Record) -> Result<(), String> {
        if record.state == State::Writing {
            return Ok(());
        }
        match record.usage() {
            Some(usage) => self.add_spent(usage),
            None => Ok(()),
        }
    }

    pub fn add_spent(&self, usage: Usage) -> Result<(), String> {
        let map = self.doc.get_map(SPENT);
        fn add(map: &LoroMap, key: &str, count: Option<u32>) -> Result<(), String> {
            let Some(count) = count else {
                return Ok(());
            };
            let held = match map.get(key) {
                Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(n))) => n,
                _ => 0,
            };
            map.insert(key, held + i64::from(count)).map_err(corrupt)
        }
        add(&map, "input_tokens", usage.input_tokens)?;
        add(&map, "output_tokens", usage.output_tokens)?;
        add(&map, "cache_read_tokens", usage.cache_read_tokens)?;
        add(&map, "cache_write_tokens", usage.cache_write_tokens)?;
        Ok(())
    }

    pub fn set_config(&self, model: Option<&str>, effort: Option<&str>) -> Result<(), String> {
        let held = self.doc.get_map(CONFIG);
        if model.is_some()
            && string_at(&held, "model").as_deref() == model
            && string_at(&held, "effort").as_deref() == effort
        {
            return Ok(());
        }
        match model {
            Some(model) => held.insert("model", model).map_err(corrupt)?,
            None => held.delete("model").map_err(corrupt)?,
        };
        match effort {
            Some(effort) => held.insert("effort", effort).map_err(corrupt)?,
            None => held.delete("effort").map_err(corrupt)?,
        };
        self.doc.commit();
        Ok(())
    }

    pub fn set_state(&self, status: &Status) -> Result<(), String> {
        let name = status_name(status);
        let held = self.doc.get_map(STATE);
        if string_at(&held, "run").as_deref() == Some(name) {
            return Ok(());
        }
        held.insert("run", name).map_err(corrupt)?;
        self.doc.commit();
        Ok(())
    }

    pub fn record_recovery_attempt(&self, now_secs: i64) -> Result<bool, String> {
        let held = self.doc.get_map(STATE);
        let count = match held.get(RECOVERY_COUNT) {
            Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(count))) => count,
            _ => 0,
        };
        let window = match held.get(RECOVERY_WINDOW_AT) {
            Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(at))) => Some(at),
            _ => None,
        };
        if window.is_none_or(|at| now_secs - at > RECOVERY_WINDOW_SECS) {
            held.insert(RECOVERY_WINDOW_AT, now_secs).map_err(corrupt)?;
            held.insert(RECOVERY_COUNT, 1_i64).map_err(corrupt)?;
            self.doc.commit();
            return Ok(true);
        }
        if count >= i64::from(RECOVERY_MAX_ATTEMPTS) {
            return Ok(false);
        }
        held.insert(RECOVERY_COUNT, count + 1).map_err(corrupt)?;
        self.doc.commit();
        Ok(true)
    }

    pub fn reset_recovery_attempts(&self) -> Result<(), String> {
        let held = self.doc.get_map(STATE);
        let counted = [RECOVERY_COUNT, RECOVERY_WINDOW_AT]
            .iter()
            .any(|key| held.get(key).is_some());
        if !counted {
            return Ok(());
        }
        for key in [RECOVERY_COUNT, RECOVERY_WINDOW_AT] {
            held.delete(key).map_err(corrupt)?;
        }
        self.doc.commit();
        Ok(())
    }
}

/// Where a stream that is being bound goes on writing, and the call it is a
/// result of: the block `entry`'s last text (or, for an assistant record, last
/// text or thought) already holds when `reuse` is set, and a fresh block a
/// fresh append opens otherwise.
fn resume_point(
    entry: &LoroMap,
    reuse: bool,
) -> Result<(Option<LoroText>, String, Option<String>), String> {
    // Only a record still being written has a stream to go on: a settled one
    // is read, never appended to, so it is bound with no block at all.
    if state_at(entry) != State::Writing {
        return Ok((None, String::new(), None));
    }
    match tool_use_id_of(entry) {
        Some(call) => output_block(entry, call, reuse),
        // An assistant record a run has just opened streams into a block of
        // its own; a replacement picks up the text or thought already there.
        None => Ok(match reuse.then(|| last_streaming_block(entry)).flatten() {
            Some((text, kind)) => (Some(text), kind, None),
            None => (None, String::new(), None),
        }),
    }
}

/// The call a record is the result of, when it is one a stream is writing:
/// what tells two concurrent results apart.
pub(crate) fn tool_use_id_of(entry: &LoroMap) -> Option<String> {
    let blocks = list_at(entry, BLOCKS)?;
    let loro::ValueOrContainer::Container(Container::Map(first)) = blocks.get(0)? else {
        return None;
    };
    (string_at(&first, "type").as_deref() == Some("tool_result"))
        .then(|| string_at(&first, "tool_use_id"))
        .flatten()
}

/// The output block a tool result streams into, made ready: the block its
/// `BLOCKS` list ends with when that is text, and a fresh one only when there
/// is none to go on. A resumed stream appends to what the screen already reads
/// instead of forking a second block beside it.
fn output_block(
    entry: &LoroMap,
    call: String,
    reuse: bool,
) -> Result<(Option<LoroText>, String, Option<String>), String> {
    let call = Some(call);
    let outer = entry.ensure_mergeable_list(BLOCKS).map_err(corrupt)?;
    let inner = match outer.get(0) {
        Some(loro::ValueOrContainer::Container(Container::Map(inner))) => inner,
        _ => return Ok((None, String::new(), call)),
    };
    let blocks = inner.ensure_mergeable_list(BLOCKS).map_err(corrupt)?;
    // A fresh append opens the block its output streams into, so a result's
    // own content — what a call already answered with — is never written into
    // as if it were still arriving. A replacement resuming the stream has no
    // such opening to make, and goes on in the block that is already there.
    let last_text = blocks.len().checked_sub(1).and_then(|last| {
        let Some(loro::ValueOrContainer::Container(Container::Map(block))) = blocks.get(last)
        else {
            return None;
        };
        if string_at(&block, "type").as_deref() != Some("text") {
            return None;
        }
        match block.get(TEXT) {
            Some(loro::ValueOrContainer::Container(Container::Text(text))) => Some(text),
            _ => None,
        }
    });
    let reuse = if reuse { last_text } else { None };
    let block = match reuse {
        Some(text) => text,
        None => {
            let added = blocks.push_container(LoroMap::new()).map_err(corrupt)?;
            added.insert("type", "text").map_err(corrupt)?;
            added.ensure_mergeable_text(TEXT).map_err(corrupt)?
        }
    };
    Ok((Some(block), "text".to_string(), call))
}

/// The last text or thought block of `entry`, with the kind that names it:
/// none when the last block is a call, an image or nothing at all — a stream
/// opens a block of its own then.
fn last_streaming_block(entry: &LoroMap) -> Option<(LoroText, String)> {
    let blocks = list_at(entry, BLOCKS)?;
    let last = blocks.len().checked_sub(1)?;
    let loro::ValueOrContainer::Container(Container::Map(block)) = blocks.get(last)? else {
        return None;
    };
    let kind = string_at(&block, "type")?;
    if kind != "text" && kind != "thinking" {
        return None;
    }
    match block.get(TEXT)? {
        loro::ValueOrContainer::Container(Container::Text(text)) => Some((text, kind)),
        _ => None,
    }
}

pub(crate) fn append_text(
    open: &mut Open,
    kind: &str,
    more: &str,
    signature: Option<&str>,
) -> Result<(), String> {
    if open.kind != kind || open.block.is_none() {
        let blocks = open.record.ensure_mergeable_list(BLOCKS).map_err(corrupt)?;
        let entry = blocks.push_container(LoroMap::new()).map_err(corrupt)?;
        entry.insert("type", kind).map_err(corrupt)?;
        if let Some(signature) = signature {
            entry.insert(SIGNATURE, signature).map_err(corrupt)?;
        }
        open.block = Some(entry.ensure_mergeable_text(TEXT).map_err(corrupt)?);
        open.kind = kind.to_string();
    }
    let block = open.block.as_ref().expect("just opened");
    let at = block.len_unicode();
    block.insert(at, more).map_err(corrupt)
}

pub(crate) fn put_text(entry: &LoroMap, text: &str) -> Result<(), String> {
    let held = entry.ensure_mergeable_text(TEXT).map_err(corrupt)?;
    if held.to_string() == text {
        return Ok(());
    }
    let len = held.len_unicode();
    if len > 0 {
        held.delete(0, len).map_err(corrupt)?;
    }
    held.insert(0, text).map_err(corrupt)
}

pub(crate) fn put_string(map: &LoroMap, key: &str, value: &str) -> Result<(), String> {
    if string_at(map, key).as_deref() == Some(value) {
        return Ok(());
    }
    map.insert(key, value).map_err(corrupt)?;
    Ok(())
}

pub(crate) fn put_bool(map: &LoroMap, key: &str, value: bool) -> Result<(), String> {
    if matches!(
        map.get(key),
        Some(loro::ValueOrContainer::Value(loro::LoroValue::Bool(held))) if held == value
    ) {
        return Ok(());
    }
    map.insert(key, value).map_err(corrupt)?;
    Ok(())
}

pub(crate) fn write_block(entry: &LoroMap, block: &ContentBlock) -> Result<(), String> {
    match block {
        ContentBlock::Text(text) => {
            put_string(entry, "type", "text")?;
            put_text(entry, text)?;
        }
        ContentBlock::Thinking(Thinking { text, signature }) => {
            put_string(entry, "type", "thinking")?;
            put_text(entry, text)?;
            match signature {
                Some(signature) => put_string(entry, SIGNATURE, signature)?,
                None if string_at(entry, SIGNATURE).is_some() => {
                    entry.delete(SIGNATURE).map_err(corrupt)?;
                }
                None => {}
            }
        }
        ContentBlock::Image(source) => {
            put_string(entry, "type", "image")?;
            let held = entry.ensure_mergeable_map("source").map_err(corrupt)?;
            match source {
                ImageSource::Url(url) => {
                    put_string(&held, "type", "url")?;
                    put_string(&held, "url", url)?;
                }
                ImageSource::Base64(image) => {
                    put_string(&held, "type", "base64")?;
                    put_string(&held, "media_type", &image.media_type)?;
                    put_string(&held, "data", &image.data)?;
                }
            }
        }
        ContentBlock::ToolCall(ToolCall {
            id,
            name,
            input_json,
            display,
        }) => {
            put_string(entry, "type", "tool_call")?;
            put_string(entry, "id", id)?;
            put_string(entry, "name", name)?;
            let input: serde_json::Value =
                serde_json::from_str(input_json).unwrap_or(serde_json::Value::Null);
            put_data(entry, "input", &input)?;
            if let Some(display) = display {
                write_display(entry, display)?;
            }
        }
        ContentBlock::ToolResult(result) => {
            put_string(entry, "type", "tool_result")?;
            put_string(entry, "tool_use_id", &result.tool_use_id)?;
            put_string(entry, "name", &result.name)?;
            put_bool(entry, "is_error", result.is_error)?;
            put_blocks(entry, &result_blocks_to_content(&result.content))?;
            for (key, at) in [
                ("started_at", result.started_at.as_deref()),
                ("ended_at", result.ended_at.as_deref()),
            ] {
                match at {
                    Some(at) => put_string(entry, key, at)?,
                    None if string_at(entry, key).is_some() => {
                        entry.delete(key).map_err(corrupt)?;
                    }
                    None => {}
                }
            }
        }
    }
    Ok(())
}

fn write_display(map: &LoroMap, display: &ToolDisplayMeta) -> Result<(), String> {
    let held = map.ensure_mergeable_map("display").map_err(corrupt)?;
    for (key, value) in [
        ("verb", display.verb.as_deref()),
        ("summary_key", display.summary_key.as_deref()),
        ("location_key", display.location_key.as_deref()),
    ] {
        match value {
            Some(value) => put_string(&held, key, value)?,
            None if string_at(&held, key).is_some() => held.delete(key).map_err(corrupt)?,
            None => {}
        }
    }
    put_string(&held, "style", display_style_name(display.style))?;
    put_bool(&held, "tail_preview", display.tail_preview)?;
    Ok(())
}

pub(crate) fn result_blocks_to_content(blocks: &[ToolResultBlock]) -> Vec<ContentBlock> {
    blocks
        .iter()
        .map(|block| match block {
            ToolResultBlock::Text(text) => ContentBlock::Text(text.clone()),
            ToolResultBlock::Image(source) => ContentBlock::Image(source.clone()),
        })
        .collect()
}

pub(crate) fn put_blocks(map: &LoroMap, blocks: &[ContentBlock]) -> Result<(), String> {
    let kept = drop_inline_images(blocks);
    let content = map.ensure_mergeable_list(BLOCKS).map_err(corrupt)?;
    for (at, block) in kept.iter().enumerate() {
        match content.get(at) {
            Some(loro::ValueOrContainer::Container(Container::Map(held))) => {
                write_block(&held, block)?
            }
            _ => {
                let entry = content.push_container(LoroMap::new()).map_err(corrupt)?;
                write_block(&entry, block)?;
            }
        }
    }
    let held = content.len();
    if held > kept.len() {
        content
            .delete(kept.len(), held - kept.len())
            .map_err(corrupt)?;
    }
    Ok(())
}

pub(crate) fn state_name(state: State) -> &'static str {
    match state {
        State::Done => "done",
        State::Writing => "writing",
        State::Cut => "cut",
    }
}

fn prompt_map(prompt: &Prompt) -> serde_json::Value {
    match prompt {
        Prompt::Provider(p) => {
            let mut obj = serde_json::Map::new();
            obj.insert("kind".into(), serde_json::json!("provider"));
            obj.insert("role".into(), serde_json::json!(role_name(p.role)));
            obj.insert("content".into(), serde_json::json!([]));
            let extra = p.extra();
            if !extra.is_empty() {
                obj.insert(
                    "extra".into(),
                    serde_json::to_value(extra).unwrap_or(serde_json::Value::Null),
                );
            }
            serde_json::Value::Object(obj)
        }
        Prompt::Compaction(c) => {
            let mut obj = serde_json::Map::new();
            obj.insert("kind".into(), serde_json::json!("compaction"));
            obj.insert("content".into(), serde_json::json!([]));
            if let Some(kept_from) = &c.kept_from {
                obj.insert("kept_from".into(), serde_json::json!(kept_from));
            }
            serde_json::Value::Object(obj)
        }
        Prompt::Notice(Notice::Interrupted) => serde_json::json!({
            "kind": "notice",
            "notice": "interrupted",
        }),
        Prompt::Notice(Notice::Failed(message)) => serde_json::json!({
            "kind": "notice",
            "notice": "failed",
            "message": message,
        }),
    }
}

/// A record as the field map a document row holds: its prompt's content is
/// written separately (as blocks), so the field map names only the metadata.
pub(crate) fn row_of(
    record: &Record,
) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let mut fields = serde_json::Map::new();
    fields.insert("id".into(), serde_json::json!(record.id));
    fields.insert("parent_id".into(), serde_json::json!(record.parent_id));
    fields.insert("created_at".into(), serde_json::json!(record.created_at));
    fields.insert("prompt".into(), prompt_map(&record.prompt));
    fields.insert(
        "input_tokens".into(),
        serde_json::json!(record.input_tokens),
    );
    fields.insert(
        "output_tokens".into(),
        serde_json::json!(record.output_tokens),
    );
    fields.insert(
        "cache_read_tokens".into(),
        serde_json::json!(record.cache_read_tokens),
    );
    fields.insert(
        "cache_write_tokens".into(),
        serde_json::json!(record.cache_write_tokens),
    );
    fields.insert("state".into(), serde_json::json!(state_name(record.state)));
    if let Some(at) = &record.thinking_started_at {
        fields.insert("thinking_started_at".into(), serde_json::json!(at));
    }
    if let Some(at) = &record.thinking_ended_at {
        fields.insert("thinking_ended_at".into(), serde_json::json!(at));
    }
    Ok(fields)
}

pub(crate) fn put_fields(
    map: &LoroMap,
    fields: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), String> {
    put_fields_preserving(map, fields, &[])
}

fn put_fields_preserving(
    map: &LoroMap,
    fields: &serde_json::Map<String, serde_json::Value>,
    preserve: &[&str],
) -> Result<(), String> {
    let mut held = Vec::new();
    map.for_each(|key, _| held.push(key.to_string()));
    for (key, value) in fields {
        put_data(map, key, value)?;
    }
    for key in held {
        if !fields.contains_key(&key) && !preserve.contains(&key.as_str()) {
            map.delete(&key).map_err(corrupt)?;
        }
    }
    Ok(())
}

pub(crate) fn put_data(map: &LoroMap, key: &str, value: &serde_json::Value) -> Result<(), String> {
    match value {
        serde_json::Value::Object(fields) => {
            let child = map.ensure_mergeable_map(key).map_err(corrupt)?;
            put_fields(&child, fields)
        }
        serde_json::Value::Array(items) => {
            let child = map.ensure_mergeable_list(key).map_err(corrupt)?;
            put_list(&child, items)
        }
        _ => {
            let value = loro::LoroValue::from(value.clone());
            if !matches!(map.get(key), Some(loro::ValueOrContainer::Value(held)) if held == value) {
                map.insert(key, value).map_err(corrupt)?;
            }
            Ok(())
        }
    }
}

fn push_data(list: &LoroList, item: &serde_json::Value) -> Result<(), String> {
    match item {
        serde_json::Value::Object(fields) => {
            let child = list.push_container(LoroMap::new()).map_err(corrupt)?;
            put_fields(&child, fields)
        }
        serde_json::Value::Array(items) => {
            let child = list.push_container(LoroList::new()).map_err(corrupt)?;
            put_list(&child, items)
        }
        _ => list
            .push(loro::LoroValue::from(item.clone()))
            .map_err(corrupt),
    }
}

fn put_list(list: &LoroList, items: &[serde_json::Value]) -> Result<(), String> {
    for (at, item) in items.iter().enumerate() {
        match (list.get(at), item) {
            (
                Some(loro::ValueOrContainer::Container(Container::Map(child))),
                serde_json::Value::Object(fields),
            ) => put_fields(&child, fields)?,
            (Some(loro::ValueOrContainer::Value(held)), item)
                if held == loro::LoroValue::from(item.clone()) => {}
            (Some(_), item) => {
                list.delete(at, 1).map_err(corrupt)?;
                insert_data(list, at, item)?;
            }
            (None, item) => push_data(list, item)?,
        }
    }
    let held = list.len();
    if held > items.len() {
        list.delete(items.len(), held - items.len())
            .map_err(corrupt)?;
    }
    Ok(())
}

fn insert_data(list: &LoroList, at: usize, item: &serde_json::Value) -> Result<(), String> {
    match item {
        serde_json::Value::Object(fields) => {
            let child = list.insert_container(at, LoroMap::new()).map_err(corrupt)?;
            put_fields(&child, fields)
        }
        serde_json::Value::Array(items) => {
            let child = list
                .insert_container(at, LoroList::new())
                .map_err(corrupt)?;
            put_list(&child, items)
        }
        _ => list
            .insert(at, loro::LoroValue::from(item.clone()))
            .map_err(corrupt),
    }
}

fn drop_inline_images(blocks: &[ContentBlock]) -> Vec<ContentBlock> {
    fn drop_result(block: &ToolResultBlock) -> bool {
        !matches!(block, ToolResultBlock::Image(ImageSource::Base64(_)))
    }

    blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Image(ImageSource::Base64(_)) => None,
            ContentBlock::ToolResult(result) => {
                let mut kept = result.clone();
                kept.content.retain(drop_result);
                Some(ContentBlock::ToolResult(kept))
            }
            other => Some(other.clone()),
        })
        .collect()
}
