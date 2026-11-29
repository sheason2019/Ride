//! The writing half of the conversation: what a record joins the
//! document through, and the shapes it lands in. Every write is one record
//! written whole, or one field of one — the document never holds half of a
//! record.

use super::*;
use crate::error::RideError;
use crate::store::model::prompts;
use crate::wit::ride::std_provider::types::{
    ContentBlock, ImageSource, Thinking, ToolCall, ToolDisplayMeta,
};
use loro::{Container, LoroList, LoroMap};

impl Conversation {
    pub fn append(&self, record: &prompts::Model) -> Result<(), RideError> {
        let (at, entry) = self.list(record)?;
        self.bind_result(record, &entry)?;
        self.count_spent(record)?;
        // The record just appended is the one a settle would write over: it
        // is the end of the conversation until something else joins it.
        self.hold_open(at, entry)?;
        if record.state == super::State::Writing {
            self.mark_writing()?;
        }
        self.doc.commit();
        Ok(())
    }

    pub fn list(&self, record: &prompts::Model) -> Result<(usize, LoroMap), RideError> {
        let prompts = self.doc.get_list(PROMPTS);
        let at = prompts.len();
        let entry = prompts.push_container(LoroMap::new()).map_err(corrupt)?;
        self.write_record(&entry, record)?;
        // The record written is the last the list holds: a reader wanting the
        // end reads the last place, not a second copy of its id.
        Ok((at, entry))
    }

    pub fn bind_result(
        &self,
        record: &prompts::Model,
        result_entry: &LoroMap,
    ) -> Result<(), RideError> {
        let crate::prompt::Prompt::Provider(prompt) = &record.prompt else {
            return Ok(());
        };
        if prompt.role != crate::wit::ride::std_provider::types::Role::ToolResult {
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
            if !row_at(&entry) {
                // A sibling result: what this answers sits behind it.
                continue;
            }
            // The first visible row back is the round's whole ask.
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

    pub fn rewrite(&self, record: &prompts::Model) -> Result<(), RideError> {
        self.settle(record)?;
        Ok(())
    }

    pub fn settle(&self, record: &prompts::Model) -> Result<(), RideError> {
        // The record being written, by the handle the draft opened it by: a
        // settle is the last stroke of the same stream, not a second way of
        // finding the record it streams into. A document this process just
        // opened holds no such handle — a boot settling what a dead process
        // left writing — and the record's own id finds it there, at the end
        // of the list it is the end of.
        let Some(map) = self.open_map().or_else(|| self.record_map_of(record.id)) else {
            return Ok(());
        };
        let mut record = record.clone();
        // The place the record holds in the conversation is its own.
        record.parent_id = uuid_at(&map, "parent_id").or(record.parent_id);
        // What streamed into the record is already in the document; what the
        // settle adds is the fields it ended with. Writing the whole record
        // over its own content is one write, and the content is the same.
        self.write_record(&map, &record)?;
        self.draft_end()?;
        self.count_spent(&record)?;
        self.doc.commit();
        Ok(())
    }

    pub fn put_root(&self, key: &str, value: &serde_json::Value) -> Result<(), RideError> {
        match value {
            serde_json::Value::Object(fields) => put_fields(&self.doc.get_map(key), fields),
            _ => Ok(()),
        }
    }

    pub fn hold_open(&self, at: usize, entry: LoroMap) -> Result<(), RideError> {
        // The place, not the id: the document says which record is being
        // written by where it stands, and a place is one read.
        self.doc
            .get_map(WRITING)
            .insert("at", at as i64)
            .map_err(corrupt)?;
        // A tool result is opened the way an answer is, and one thing more:
        // what the call prints streams into the result block the record
        // carries, so the text container and the call it belongs to are taken
        // here, once, and no chunk looks either up.
        let mut block = None;
        let mut kind = String::new();
        let mut call = None;
        // Only a result that is still being written streams anything into it:
        // one that is done is the answer it came to.
        if let Some(crate::prompt::Prompt::Provider(prompt)) = prompt_of(&entry)
            && state_at(&entry) == super::State::Writing
            && let Some(ContentBlock::ToolResult(result)) = prompt.content.first()
        {
            let held = entry.ensure_mergeable_list(BLOCKS).map_err(corrupt)?;
            if let Some(loro::ValueOrContainer::Container(Container::Map(inner))) = held.get(0) {
                let blocks = inner.ensure_mergeable_list(BLOCKS).map_err(corrupt)?;
                let block_entry = blocks.push_container(LoroMap::new()).map_err(corrupt)?;
                block_entry.insert("type", "text").map_err(corrupt)?;
                block = Some(block_entry.ensure_mergeable_text(TEXT).map_err(corrupt)?);
                kind = "text".to_string();
                call = Some(result.tool_use_id.clone());
            }
        }
        *self.open.lock().unwrap_or_else(|err| err.into_inner()) = Some(Open {
            record: entry,
            block,
            kind,
            call,
        });
        Ok(())
    }

    pub fn write_record(&self, entry: &LoroMap, record: &prompts::Model) -> Result<(), RideError> {
        put_fields(entry, &row_of(record)?)?;
        put_blocks(entry, content_of(record))
    }

    pub fn push_block(&self, map: &LoroMap, block: &ContentBlock) -> Result<(), RideError> {
        let blocks = map.ensure_mergeable_list(BLOCKS).map_err(corrupt)?;
        let entry = blocks.push_container(LoroMap::new()).map_err(corrupt)?;
        write_block(&entry, block)
    }
}

pub(crate) fn append_text(
    open: &mut Open,
    kind: &str,
    more: &str,
    signature: Option<&str>,
) -> Result<(), RideError> {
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

pub fn put_text(entry: &LoroMap, text: &str) -> Result<(), RideError> {
    let held = entry.ensure_mergeable_text(TEXT).map_err(corrupt)?;
    // A settle writes the record over the content the stream already put
    // there. When the text is the same, deleting and re-inserting it is a
    // pollution of the oplog nothing reads: the tombstones stay and every
    // reader is told the block changed. One comparison is the whole cost.
    if held.to_string() == text {
        return Ok(());
    }
    let len = held.len_unicode();
    if len > 0 {
        held.delete(0, len).map_err(corrupt)?;
    }
    held.insert(0, text).map_err(corrupt)
}

/// Writes `value` under `key` only when the map does not already hold it: a
/// rewrite of a record is mostly the fields its stream already wrote.
fn put_string(map: &LoroMap, key: &str, value: &str) -> Result<(), RideError> {
    if string_at(map, key).as_deref() == Some(value) {
        return Ok(());
    }
    map.insert(key, value).map_err(corrupt)?;
    Ok(())
}

/// Writes `value` under `key` only when the map does not already hold it.
fn put_bool(map: &LoroMap, key: &str, value: bool) -> Result<(), RideError> {
    if matches!(
        map.get(key),
        Some(loro::ValueOrContainer::Value(loro::LoroValue::Bool(held))) if held == value
    ) {
        return Ok(());
    }
    map.insert(key, value).map_err(corrupt)?;
    Ok(())
}

pub fn write_block(entry: &LoroMap, block: &ContentBlock) -> Result<(), RideError> {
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

/// Write a tool's presentation hints as individual Loro fields, keeping the
/// same lower-case style spelling and optional-field omissions the original
/// snapshot schema used.
fn write_display(map: &LoroMap, display: &ToolDisplayMeta) -> Result<(), RideError> {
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
    put_string(
        &held,
        "style",
        super::rows::display_style_name(display.style),
    )?;
    put_bool(&held, "tail_preview", display.tail_preview)?;
    Ok(())
}

/// Widen a result's non-recursive blocks to the content shape the Loro
/// document stores under `blocks`, keeping the on-disk format unchanged.
pub fn result_blocks_to_content(
    blocks: &[crate::wit::ride::std_provider::types::ToolResultBlock],
) -> Vec<ContentBlock> {
    use crate::wit::ride::std_provider::types::ToolResultBlock;
    blocks
        .iter()
        .map(|block| match block {
            ToolResultBlock::Text(text) => ContentBlock::Text(text.clone()),
            ToolResultBlock::Image(source) => ContentBlock::Image(source.clone()),
        })
        .collect()
}

pub fn put_blocks(map: &LoroMap, blocks: &[ContentBlock]) -> Result<(), RideError> {
    let kept = crate::media::drop_inline_images(blocks);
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

pub fn put_fields(
    map: &LoroMap,
    fields: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), RideError> {
    let mut held = Vec::new();
    map.for_each(|key, _| held.push(key.to_string()));
    for (key, value) in fields {
        put_data(map, key, value)?;
    }
    for key in held {
        if !fields.contains_key(&key) {
            map.delete(&key).map_err(corrupt)?;
        }
    }
    Ok(())
}

pub fn put_data(map: &LoroMap, key: &str, value: &serde_json::Value) -> Result<(), RideError> {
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

pub fn push_data(list: &LoroList, item: &serde_json::Value) -> Result<(), RideError> {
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

pub fn put_list(list: &LoroList, items: &[serde_json::Value]) -> Result<(), RideError> {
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

pub fn insert_data(list: &LoroList, at: usize, item: &serde_json::Value) -> Result<(), RideError> {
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

pub fn write_inbox(map: &LoroMap, entry: &InboxEntry) -> Result<(), RideError> {
    map.insert("id", entry.id.to_string().as_str())
        .map_err(corrupt)?;
    map.insert("role", role_name(entry.role)).map_err(corrupt)?;
    map.insert("sent_at", entry.sent_at.to_rfc3339())
        .map_err(corrupt)?;
    match entry.taken {
        Some(at) => map.insert("taken", at.to_rfc3339()).map_err(corrupt)?,
        None => {
            map.delete("taken").map_err(corrupt)?;
        }
    };
    if entry.notification {
        map.insert("notification", true).map_err(corrupt)?;
    } else {
        map.delete("notification").map_err(corrupt)?;
    }
    if entry.extra.is_empty() {
        map.delete("extra").map_err(corrupt)?;
    } else {
        put_data(
            map,
            "extra",
            &serde_json::to_value(&entry.extra).unwrap_or(serde_json::Value::Null),
        )?;
    }
    put_blocks(map, &entry.content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prompt::Prompt as Row;
    use crate::store::model::prompts;
    use crate::wit::ride::std_provider::types::{Prompt, Role};
    use chrono::Utc;
    use uuid::Uuid;

    /// What a run that died mid-answer left: one assistant row still marked
    /// as being written, with the text it got out.
    fn writing_row() -> prompts::Model {
        prompts::Model {
            id: Uuid::now_v7(),
            parent_id: None,
            created_at: Utc::now(),
            prompt: Row::Provider(Prompt::new(
                Role::Assistant,
                vec![ContentBlock::Text("half an answer".into())],
            )),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: super::super::State::Writing,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    /// The document a boot reads: the same record, with no draft open — the
    /// handle that opened it went with the process that wrote it.
    fn reopened(record: &prompts::Model) -> Conversation {
        let kept =
            Conversation::from_records(std::slice::from_ref(record)).expect("a conversation");
        let snapshot = kept.snapshot().expect("the snapshot");
        Conversation::open_snapshot(&snapshot).expect("the document reads back")
    }

    /// Opening a client's copy of a snapshot must be a pure import: the
    /// record being streamed keeps its writing mark, and the copy gains no
    /// local op — a local op would be pushed back over the sync link and wipe
    /// the daemon's (and every other client's) writing mark mid-answer.
    #[test]
    fn opening_a_snapshot_keeps_the_writing_mark_and_adds_no_local_op() {
        let record = writing_row();
        let kept =
            Conversation::from_records(std::slice::from_ref(&record)).expect("a conversation");
        let original_vv = kept.version_now();
        let snapshot = kept.snapshot().expect("the snapshot");
        let opened = Conversation::open_snapshot(&snapshot).expect("the document reads back");
        assert!(
            opened.writing().is_some(),
            "the streaming mark survives opening"
        );
        assert_eq!(
            opened.version_now(),
            original_vv,
            "opening wrote no local op"
        );
    }

    #[test]
    fn a_settle_of_a_record_no_open_handle_holds_still_writes_it() {
        let record = writing_row();
        let conversation = reopened(&record);
        let mut settled = record.clone();
        settled.state = super::super::State::Cut;
        conversation.settle(&settled).expect("the settle writes");
        let kept = conversation.entries();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0].state, super::super::State::Cut);
    }

    #[test]
    fn a_settle_of_a_record_the_document_does_not_hold_writes_nothing() {
        let record = writing_row();
        let conversation = reopened(&record);
        let mut stranger = record;
        stranger.id = Uuid::now_v7();
        stranger.state = super::super::State::Cut;
        conversation.settle(&stranger).expect("nothing to write");
        assert_eq!(conversation.entries().len(), 1);
    }

    /// A settle writes the block over the text the stream already put there.
    /// When nothing changed, that rewrite adds no op at all — no delete of the
    /// text, no re-insert of the fields beside it.
    #[test]
    fn rewriting_a_block_with_the_same_content_adds_no_op() {
        let doc = loro::LoroDoc::new();
        let block = doc.get_map("block");
        let kept = ContentBlock::Text("streamed".into());
        write_block(&block, &kept).expect("the block");
        doc.commit();
        let before = doc.oplog_vv();
        write_block(&block, &kept).expect("the rewrite");
        doc.commit();
        assert_eq!(doc.oplog_vv(), before, "the rewrite wrote nothing");
    }
}
