//! Client-side Loro conversation document replica: read-only row projection,
//! change tracking (`RowMove`/`RowTouched`), and the small set of client-origin
//! writes (inbox append/take, state wish, config choice).

use crate::protocol::status::Status;
use crate::protocol::types_ext::Extra;
use crate::ride::std_provider::types::{
    Base64Image, ContentBlock, ImageSource, Prompt as CorePrompt, Role, Thinking, ToolCall,
    ToolDisplayMeta, ToolDisplayStyle, ToolResult, ToolResultBlock,
};
use chrono::{DateTime, Utc};
use loro::event::{Diff, DiffEvent, ListDiffItem};
use loro::{
    Container, ContainerID, ContainerTrait, ExportMode, Index, LoroDoc, LoroList, LoroMap,
    Subscription,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const PROMPTS: &str = "prompts";
const RESULT: &str = "result";
const BLOCKS: &str = "blocks";
const TEXT: &str = "text";
const SIGNATURE: &str = "signature";
const INBOX: &str = "inbox";
const STATE: &str = "state";
const CONFIG: &str = "config";
const MAX_NAMED_ROWS: usize = 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Done,
    Writing,
    Cut,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Compaction {
    pub content: Vec<ContentBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_from: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "notice", rename_all = "snake_case")]
pub enum Notice {
    Interrupted,
    Failed { message: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Prompt {
    Provider(CorePrompt),
    Compaction(Compaction),
    Notice(Notice),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PromptRecord {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub prompt: Prompt,
    pub input_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
    pub cache_read_tokens: Option<u32>,
    pub cache_write_tokens: Option<u32>,
    #[serde(default)]
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_ended_at: Option<DateTime<Utc>>,
}

impl PromptRecord {
    pub fn extra(&self) -> Extra {
        match &self.prompt {
            Prompt::Provider(prompt) => prompt.extra(),
            _ => Extra::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum InboxItem {
    Prompt(Vec<ContentBlock>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboxEntry {
    pub id: Uuid,
    pub role: Role,
    pub content: Vec<ContentBlock>,
    pub sent_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
    #[serde(default)]
    pub taken: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notification: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowMove {
    Whole,
    Rows {
        listing: Option<usize>,
        changed: Vec<usize>,
    },
}

#[derive(Debug, Default)]
pub struct RowTouched {
    records: BTreeSet<usize>,
    structure_from: Option<usize>,
    unmappable: bool,
}

impl RowTouched {
    pub fn note(&mut self, prompts: &ContainerID, event: &DiffEvent<'_>) {
        for changed in &event.events {
            if changed.path.first().is_none_or(|(root, _)| root != prompts) {
                continue;
            }
            if changed.is_unknown {
                self.unmappable = true;
            }
            match changed.path.get(1) {
                Some((_, Index::Seq(at))) => {
                    self.records.insert(*at);
                }
                None => self.note_listing(&changed.diff),
                Some(_) => self.unmappable = true,
            }
        }
    }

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

#[derive(Clone)]
pub struct Conversation {
    doc: Arc<LoroDoc>,
}

impl std::fmt::Debug for Conversation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conversation").finish_non_exhaustive()
    }
}

fn corrupt(err: loro::LoroError) -> String {
    format!("conversation: {err}")
}

impl Conversation {
    pub fn open_snapshot(snapshot: &[u8]) -> Result<Self, String> {
        let doc = LoroDoc::new();
        doc.import(snapshot).map_err(corrupt)?;
        Ok(Self { doc: Arc::new(doc) })
    }

    pub fn snapshot(&self) -> Result<Vec<u8>, String> {
        self.doc.compact_change_store();
        self.doc
            .export(ExportMode::Snapshot)
            .map_err(|err| format!("conversation export: {err}"))
    }

    pub fn version_now(&self) -> loro::VersionVector {
        self.doc.oplog_vv()
    }

    pub fn apply(&self, update: &[u8]) -> Result<loro::VersionVector, String> {
        let landed = self.doc.import(update).map_err(corrupt)?;
        let mut vv = loro::VersionVector::new();
        for (peer, (_start, end)) in landed.success.iter() {
            vv.insert(*peer, *end);
        }
        Ok(vv)
    }

    pub fn update_since(&self, vv: &loro::VersionVector) -> Option<Vec<u8>> {
        self.doc.export(ExportMode::updates(vv)).ok()
    }

    pub fn shares_document(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.doc, &other.doc)
    }

    pub fn doc_id(&self) -> u64 {
        Arc::as_ptr(&self.doc) as usize as u64
    }

    pub fn row_count(&self) -> usize {
        self.doc.get_list(PROMPTS).len()
    }

    pub fn record_at(&self, at: usize) -> Option<PromptRecord> {
        read_record(&self.record_map_at(at)?)
    }

    pub fn results_of(&self, at: usize) -> Vec<PromptRecord> {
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
            if let Some(record) = read_record(&entry) {
                results.push(record);
            }
        }
        results
    }

    pub fn watch_rows(&self, touched: Arc<Mutex<RowTouched>>) -> Subscription {
        let prompts = self.doc.get_list(PROMPTS).id();
        self.doc.subscribe_root(Arc::new(move |event| {
            touched
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .note(&prompts, &event);
        }))
    }

    pub fn row_move(&self, touched: RowTouched, previous_len: usize) -> RowMove {
        let len = self.row_count();
        let listing = (len != previous_len).then_some(len);
        if touched.unmappable {
            return RowMove::Whole;
        }
        let mut changed = BTreeSet::new();
        for at in touched.records {
            if let Some(row) = self.owner_row(at) {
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

    pub fn state(&self) -> Option<Status> {
        match read_str(&self.doc.get_map(STATE), "run")?.as_str() {
            "idle" => Some(Status::Idle),
            "answering" => Some(Status::Answering),
            "compacting" => Some(Status::Compacting),
            "interrupted" => Some(Status::Interrupted),
            _ => None,
        }
    }

    pub fn set_state(&self, status: &Status) -> Result<(), String> {
        let name = match status {
            Status::Idle => "idle",
            Status::Answering => "answering",
            Status::Compacting => "compacting",
            Status::Interrupted | Status::Failed(_) => "interrupted",
        };
        let held = self.doc.get_map(STATE);
        if read_str(&held, "run").as_deref() == Some(name) {
            return Ok(());
        }
        held.insert("run", name).map_err(corrupt)?;
        self.doc.commit();
        Ok(())
    }

    pub fn config(&self) -> (Option<String>, Option<String>) {
        let held = self.doc.get_map(CONFIG);
        (read_str(&held, "model"), read_str(&held, "effort"))
    }

    pub fn set_config(&self, model: Option<&str>, effort: Option<&str>) -> Result<(), String> {
        let held = self.doc.get_map(CONFIG);
        if model.is_some()
            && read_str(&held, "model").as_deref() == model
            && read_str(&held, "effort").as_deref() == effort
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

    pub fn inbox(&self) -> Vec<InboxEntry> {
        let list = self.doc.get_list(INBOX);
        (0..list.len())
            .filter_map(|at| match list.get(at) {
                Some(loro::ValueOrContainer::Container(Container::Map(map))) => read_inbox(&map),
                _ => None,
            })
            .collect()
    }

    pub fn inbox_count(&self) -> usize {
        self.doc.get_list(INBOX).len()
    }

    pub fn inbox_append(&self, entry: &InboxEntry) -> Result<Vec<u8>, String> {
        let before = self.doc.state_vv();
        let map = self
            .doc
            .get_list(INBOX)
            .push_container(LoroMap::new())
            .map_err(corrupt)?;
        write_inbox(&map, entry)?;
        self.doc.commit();
        self.doc
            .export(ExportMode::updates(&before))
            .map_err(|err| format!("inbox update: {err}"))
    }

    pub fn inbox_take(&self) -> Result<Option<(InboxEntry, Vec<u8>)>, String> {
        let list = self.doc.get_list(INBOX);
        let found = (0..list.len()).rev().find_map(|at| match list.get(at) {
            Some(loro::ValueOrContainer::Container(Container::Map(map))) => {
                read_inbox(&map).map(|entry| (at, entry))
            }
            _ => None,
        });
        let Some((last, entry)) = found else {
            return Ok(None);
        };
        let before = self.doc.state_vv();
        list.delete(last, 1).map_err(corrupt)?;
        self.doc.commit();
        let update = self
            .doc
            .export(ExportMode::updates(&before))
            .map_err(|err| format!("inbox update: {err}"))?;
        Ok(Some((entry, update)))
    }

    fn record_map_at(&self, at: usize) -> Option<LoroMap> {
        match self.doc.get_list(PROMPTS).get(at)? {
            loro::ValueOrContainer::Container(Container::Map(entry)) => Some(entry),
            _ => None,
        }
    }

    fn owner_row(&self, at: usize) -> Option<usize> {
        (0..=at).rev().find(|place| {
            self.record_map_at(*place)
                .is_some_and(|map| is_visible_row(&map))
        })
    }
}

fn is_visible_row(entry: &LoroMap) -> bool {
    read_map(entry, "prompt")
        .and_then(|p| read_str(&p, "role"))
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

fn read_str(map: &LoroMap, key: &str) -> Option<String> {
    match map.get(key)? {
        loro::ValueOrContainer::Value(loro::LoroValue::String(text)) => Some(text.to_string()),
        loro::ValueOrContainer::Container(Container::Text(text)) => Some(text.to_string()),
        _ => None,
    }
}

fn read_u32(map: &LoroMap, key: &str) -> Option<u32> {
    match map.get(key)? {
        loro::ValueOrContainer::Value(loro::LoroValue::I64(n)) => u32::try_from(n).ok(),
        loro::ValueOrContainer::Value(loro::LoroValue::Double(n)) => {
            (n >= 0.0 && n <= u32::MAX as f64).then_some(n as u32)
        }
        _ => None,
    }
}

fn read_uuid(map: &LoroMap, key: &str) -> Option<Uuid> {
    Uuid::parse_str(&read_str(map, key)?).ok()
}

fn read_time(map: &LoroMap, key: &str) -> Option<DateTime<Utc>> {
    match map.get(key)? {
        loro::ValueOrContainer::Value(loro::LoroValue::String(text)) => {
            DateTime::parse_from_rfc3339(&text)
                .ok()
                .map(|at| at.with_timezone(&Utc))
        }
        loro::ValueOrContainer::Container(Container::Map(parts)) => {
            let secs = read_u32(&parts, "secs")? as i64;
            let nanos = read_u32(&parts, "nanos").unwrap_or(0);
            DateTime::<Utc>::from_timestamp(secs, nanos)
        }
        _ => None,
    }
}

fn read_map(map: &LoroMap, key: &str) -> Option<LoroMap> {
    match map.get(key)? {
        loro::ValueOrContainer::Container(Container::Map(inner)) => Some(inner),
        _ => None,
    }
}

fn read_list(map: &LoroMap, key: &str) -> Option<LoroList> {
    match map.get(key)? {
        loro::ValueOrContainer::Container(Container::List(list)) => Some(list),
        _ => None,
    }
}

fn read_bool(map: &LoroMap, key: &str) -> bool {
    matches!(
        map.get(key),
        Some(loro::ValueOrContainer::Value(loro::LoroValue::Bool(true)))
    )
}

fn read_json(value: loro::ValueOrContainer) -> serde_json::Value {
    match value {
        loro::ValueOrContainer::Value(v) => serde_json::Value::from(v),
        loro::ValueOrContainer::Container(Container::Map(map)) => {
            let mut obj = serde_json::Map::new();
            map.for_each(|k, v| {
                obj.insert(k.to_string(), read_json(v));
            });
            serde_json::Value::Object(obj)
        }
        loro::ValueOrContainer::Container(Container::List(list)) => serde_json::Value::Array(
            (0..list.len())
                .filter_map(|i| list.get(i))
                .map(read_json)
                .collect(),
        ),
        loro::ValueOrContainer::Container(Container::Text(text)) => {
            serde_json::Value::String(text.to_string())
        }
        loro::ValueOrContainer::Container(_) => serde_json::Value::Null,
    }
}

fn read_extra(map: &LoroMap) -> Extra {
    let Some(extra) = read_map(map, "extra") else {
        return Extra::new();
    };
    let mut out = Extra::new();
    extra.for_each(|k, v| {
        out.insert(k.to_string(), read_json(v));
    });
    out
}

fn read_role(name: &str) -> Option<Role> {
    match name {
        "user" => Some(Role::User),
        "assistant" => Some(Role::Assistant),
        "tool" | "tool_result" => Some(Role::ToolResult),
        "system" => Some(Role::System),
        _ => None,
    }
}

fn role_label(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::ToolResult => "tool_result",
    }
}

fn read_record(map: &LoroMap) -> Option<PromptRecord> {
    let prompt_map = read_map(map, "prompt")?;
    let prompt = match read_str(&prompt_map, "kind")?.as_str() {
        "provider" => Prompt::Provider(CorePrompt::with_extra(
            read_role(&read_str(&prompt_map, "role")?)?,
            read_blocks(map),
            read_extra(&prompt_map),
        )),
        "compaction" => Prompt::Compaction(Compaction {
            content: read_blocks(map),
            kept_from: read_uuid(&prompt_map, "kept_from"),
        }),
        "notice" => Prompt::Notice(match read_str(&prompt_map, "notice")?.as_str() {
            "interrupted" => Notice::Interrupted,
            "failed" => Notice::Failed {
                message: read_str(&prompt_map, "message").unwrap_or_default(),
            },
            _ => return None,
        }),
        _ => return None,
    };
    let state = match read_str(map, "state").as_deref() {
        Some("writing") => State::Writing,
        Some("cut") => State::Cut,
        _ => State::Done,
    };
    Some(PromptRecord {
        id: read_uuid(map, "id")?,
        parent_id: read_uuid(map, "parent_id"),
        created_at: read_time(map, "created_at")?,
        prompt,
        input_tokens: read_u32(map, "input_tokens"),
        output_tokens: read_u32(map, "output_tokens"),
        cache_read_tokens: read_u32(map, "cache_read_tokens"),
        cache_write_tokens: read_u32(map, "cache_write_tokens"),
        state,
        thinking_started_at: read_time(map, "thinking_started_at"),
        thinking_ended_at: read_time(map, "thinking_ended_at"),
    })
}

fn read_blocks(map: &LoroMap) -> Vec<ContentBlock> {
    read_list(map, BLOCKS)
        .map(|list| {
            (0..list.len())
                .filter_map(|at| list.get(at))
                .filter_map(read_block)
                .collect()
        })
        .unwrap_or_default()
}

fn read_block(value: loro::ValueOrContainer) -> Option<ContentBlock> {
    let loro::ValueOrContainer::Container(Container::Map(block)) = value else {
        return None;
    };
    let text = || read_str(&block, TEXT).unwrap_or_default();
    Some(match read_str(&block, "type")?.as_str() {
        "text" => ContentBlock::Text(text()),
        "image" => ContentBlock::Image(read_image_source(&block)?),
        "thinking" => ContentBlock::Thinking(Thinking {
            text: text(),
            signature: read_str(&block, SIGNATURE),
        }),
        "tool_call" | "tool_use" => ContentBlock::ToolCall(ToolCall::with_input(
            read_str(&block, "id")?,
            read_str(&block, "name")?,
            &block
                .get("input")
                .map(read_json)
                .unwrap_or(serde_json::Value::Null),
            read_display(&block),
        )),
        "tool_result" => ContentBlock::ToolResult(ToolResult {
            tool_use_id: read_str(&block, "tool_use_id")?,
            name: read_str(&block, "name")?,
            content: read_blocks(&block)
                .into_iter()
                .filter_map(|item| match item {
                    ContentBlock::Text(t) => Some(ToolResultBlock::Text(t)),
                    ContentBlock::Image(src) => Some(ToolResultBlock::Image(src)),
                    _ => None,
                })
                .collect(),
            is_error: read_bool(&block, "is_error"),
            started_at: read_time(&block, "started_at").map(|t| t.to_rfc3339()),
            ended_at: read_time(&block, "ended_at").map(|t| t.to_rfc3339()),
        }),
        _ => return None,
    })
}

fn read_image_source(block: &LoroMap) -> Option<ImageSource> {
    let source = read_map(block, "source")?;
    Some(match read_str(&source, "type")?.as_str() {
        "url" => ImageSource::Url(read_str(&source, "url")?),
        "base64" => ImageSource::Base64(Base64Image {
            media_type: read_str(&source, "media_type")?,
            data: read_str(&source, "data")?,
        }),
        _ => return None,
    })
}

fn read_display(map: &LoroMap) -> Option<ToolDisplayMeta> {
    let held = read_map(map, "display")?;
    let style = match read_str(&held, "style").as_deref() {
        Some("prose") => ToolDisplayStyle::Prose,
        Some("path") => ToolDisplayStyle::Path,
        _ => ToolDisplayStyle::Code,
    };
    Some(ToolDisplayMeta {
        verb: read_str(&held, "verb"),
        style,
        tail_preview: read_bool(&held, "tail_preview"),
        summary_key: read_str(&held, "summary_key"),
        location_key: read_str(&held, "location_key"),
    })
}

fn read_inbox(map: &LoroMap) -> Option<InboxEntry> {
    Some(InboxEntry {
        id: read_uuid(map, "id")?,
        role: read_str(map, "role")
            .and_then(|name| read_role(&name))
            .unwrap_or(Role::User),
        content: read_blocks(map),
        sent_at: read_time(map, "sent_at")?,
        taken: read_time(map, "taken"),
        notification: read_bool(map, "notification"),
        extra: read_extra(map),
    })
}

fn write_inbox(map: &LoroMap, entry: &InboxEntry) -> Result<(), String> {
    map.insert("id", entry.id.to_string().as_str())
        .map_err(corrupt)?;
    map.insert("role", role_label(entry.role))
        .map_err(corrupt)?;
    map.insert("sent_at", entry.sent_at.to_rfc3339())
        .map_err(corrupt)?;
    if let Some(at) = entry.taken {
        map.insert("taken", at.to_rfc3339()).map_err(corrupt)?;
    }
    if entry.notification {
        map.insert("notification", true).map_err(corrupt)?;
    }
    if !entry.extra.is_empty() {
        put_json(
            map,
            "extra",
            &serde_json::to_value(&entry.extra).unwrap_or(serde_json::Value::Null),
        )?;
    }
    write_blocks(map, &entry.content)
}

fn write_blocks(map: &LoroMap, blocks: &[ContentBlock]) -> Result<(), String> {
    let list = map.ensure_mergeable_list(BLOCKS).map_err(corrupt)?;
    for block in blocks {
        if matches!(block, ContentBlock::Image(ImageSource::Base64(_))) {
            continue;
        }
        let item = list.push_container(LoroMap::new()).map_err(corrupt)?;
        write_block(&item, block)?;
    }
    Ok(())
}

fn write_block(entry: &LoroMap, block: &ContentBlock) -> Result<(), String> {
    match block {
        ContentBlock::Text(text) => {
            entry.insert("type", "text").map_err(corrupt)?;
            let container = entry.ensure_mergeable_text(TEXT).map_err(corrupt)?;
            container.insert(0, text).map_err(corrupt)?;
        }
        ContentBlock::Image(ImageSource::Url(url)) => {
            entry.insert("type", "image").map_err(corrupt)?;
            let source = entry.ensure_mergeable_map("source").map_err(corrupt)?;
            source.insert("type", "url").map_err(corrupt)?;
            source.insert("url", url.as_str()).map_err(corrupt)?;
        }
        ContentBlock::Image(ImageSource::Base64(_)) => {}
        ContentBlock::Thinking(Thinking { text, signature }) => {
            entry.insert("type", "thinking").map_err(corrupt)?;
            let container = entry.ensure_mergeable_text(TEXT).map_err(corrupt)?;
            container.insert(0, text).map_err(corrupt)?;
            if let Some(sig) = signature {
                entry.insert(SIGNATURE, sig.as_str()).map_err(corrupt)?;
            }
        }
        ContentBlock::ToolCall(call) => {
            entry.insert("type", "tool_call").map_err(corrupt)?;
            entry.insert("id", call.id.as_str()).map_err(corrupt)?;
            entry.insert("name", call.name.as_str()).map_err(corrupt)?;
            let input: serde_json::Value =
                serde_json::from_str(&call.input_json).unwrap_or(serde_json::Value::Null);
            put_json(entry, "input", &input)?;
        }
        ContentBlock::ToolResult(result) => {
            entry.insert("type", "tool_result").map_err(corrupt)?;
            entry
                .insert("tool_use_id", result.tool_use_id.as_str())
                .map_err(corrupt)?;
            entry
                .insert("name", result.name.as_str())
                .map_err(corrupt)?;
            entry.insert("is_error", result.is_error).map_err(corrupt)?;
            let widened: Vec<ContentBlock> = result
                .content
                .iter()
                .filter_map(|item| match item {
                    ToolResultBlock::Text(t) => Some(ContentBlock::Text(t.clone())),
                    ToolResultBlock::Image(ImageSource::Url(u)) => {
                        Some(ContentBlock::Image(ImageSource::Url(u.clone())))
                    }
                    ToolResultBlock::Image(ImageSource::Base64(_)) => None,
                })
                .collect();
            write_blocks(entry, &widened)?;
        }
    }
    Ok(())
}

fn put_json(map: &LoroMap, key: &str, value: &serde_json::Value) -> Result<(), String> {
    match value {
        serde_json::Value::Object(fields) => {
            let child = map.ensure_mergeable_map(key).map_err(corrupt)?;
            for (k, v) in fields {
                put_json(&child, k, v)?;
            }
            Ok(())
        }
        serde_json::Value::Array(items) => {
            let list = map.ensure_mergeable_list(key).map_err(corrupt)?;
            for item in items {
                push_json(&list, item)?;
            }
            Ok(())
        }
        other => {
            map.insert(key, loro::LoroValue::from(other.clone()))
                .map_err(corrupt)?;
            Ok(())
        }
    }
}

fn push_json(list: &LoroList, value: &serde_json::Value) -> Result<(), String> {
    match value {
        serde_json::Value::Object(fields) => {
            let child = list.push_container(LoroMap::new()).map_err(corrupt)?;
            for (k, v) in fields {
                put_json(&child, k, v)?;
            }
            Ok(())
        }
        serde_json::Value::Array(items) => {
            let child = list.push_container(LoroList::new()).map_err(corrupt)?;
            for item in items {
                push_json(&child, item)?;
            }
            Ok(())
        }
        other => list
            .push(loro::LoroValue::from(other.clone()))
            .map_err(corrupt),
    }
}

#[cfg(test)]
impl Conversation {
    pub fn from_records(records: &[PromptRecord]) -> Result<Self, String> {
        let doc = LoroDoc::new();
        let prompts = doc.get_list(PROMPTS);
        for record in records {
            let map = prompts.push_container(LoroMap::new()).map_err(corrupt)?;
            map.insert("id", record.id.to_string().as_str())
                .map_err(corrupt)?;
            if let Some(parent) = record.parent_id {
                map.insert("parent_id", parent.to_string().as_str())
                    .map_err(corrupt)?;
            }
            map.insert("created_at", record.created_at.to_rfc3339())
                .map_err(corrupt)?;
            let state_name = match record.state {
                State::Done => "done",
                State::Writing => "writing",
                State::Cut => "cut",
            };
            map.insert("state", state_name).map_err(corrupt)?;
            let prompt_map = map.ensure_mergeable_map("prompt").map_err(corrupt)?;
            match &record.prompt {
                Prompt::Provider(p) => {
                    prompt_map.insert("kind", "provider").map_err(corrupt)?;
                    prompt_map
                        .insert("role", role_label(p.role))
                        .map_err(corrupt)?;
                    let extra = p.extra();
                    if !extra.is_empty() {
                        put_json(
                            &prompt_map,
                            "extra",
                            &serde_json::to_value(&extra).unwrap_or(serde_json::Value::Null),
                        )?;
                    }
                    write_blocks(&map, &p.content)?;
                }
                Prompt::Compaction(c) => {
                    prompt_map.insert("kind", "compaction").map_err(corrupt)?;
                    if let Some(kept) = c.kept_from {
                        prompt_map
                            .insert("kept_from", kept.to_string().as_str())
                            .map_err(corrupt)?;
                    }
                    write_blocks(&map, &c.content)?;
                }
                Prompt::Notice(n) => {
                    prompt_map.insert("kind", "notice").map_err(corrupt)?;
                    match n {
                        Notice::Interrupted => {
                            prompt_map
                                .insert("notice", "interrupted")
                                .map_err(corrupt)?;
                        }
                        Notice::Failed { message } => {
                            prompt_map.insert("notice", "failed").map_err(corrupt)?;
                            prompt_map
                                .insert("message", message.as_str())
                                .map_err(corrupt)?;
                        }
                    }
                }
            }
        }
        doc.commit();
        Ok(Self { doc: Arc::new(doc) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loro::event::ContainerDiff;

    fn text_record(role: Role, text: &str) -> PromptRecord {
        PromptRecord {
            id: Uuid::now_v7(),
            parent_id: None,
            created_at: Utc::now(),
            prompt: Prompt::Provider(crate::ride::std_provider::types::Prompt {
                role,
                content: vec![ContentBlock::Text(text.into())],
                extra_json: None,
            }),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: State::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    #[test]
    fn row_move_tracks_edits_structure_and_fallbacks() {
        let conv = Conversation::from_records(&[
            text_record(Role::User, "one"),
            text_record(Role::Assistant, "two"),
        ])
        .expect("conversation");
        let touched: Arc<Mutex<RowTouched>> = Arc::default();
        let _sub = conv.watch_rows(Arc::clone(&touched));
        let mut listing = conv.row_count();

        // Non-prompt change (state) names no rows.
        conv.set_state(&Status::Answering).expect("state");
        assert_eq!(
            conv.row_move(std::mem::take(&mut *touched.lock().unwrap()), listing),
            RowMove::Rows {
                listing: None,
                changed: Vec::new(),
            }
        );

        // Appending a record names the previous last row and the new row.
        let list = conv.doc.get_list(PROMPTS);
        let added = list.push_container(LoroMap::new()).expect("push");
        added.insert("state", "done").expect("state");
        conv.doc.commit();
        let moved = conv.row_move(std::mem::take(&mut *touched.lock().unwrap()), listing);
        assert_eq!(
            moved,
            RowMove::Rows {
                listing: Some(3),
                changed: vec![1, 2],
            }
        );
        listing = 3;

        // Unmappable move diff falls back to Whole.
        let prompts_id = conv.doc.get_list(PROMPTS).id();
        let path = vec![(prompts_id.clone(), Index::Key(PROMPTS.into()))];
        let move_event = DiffEvent {
            triggered_by: loro::EventTriggerKind::Local,
            origin: "test",
            current_target: None,
            events: vec![ContainerDiff {
                target: &prompts_id,
                path: &path,
                is_unknown: false,
                diff: Diff::List(vec![ListDiffItem::Insert {
                    insert: Vec::new(),
                    is_move: true,
                }]),
            }],
        };
        let mut unmapped = RowTouched::default();
        unmapped.note(&prompts_id, &move_event);
        assert_eq!(conv.row_move(unmapped, listing), RowMove::Whole);

        // Exceeding MAX_NAMED_ROWS falls back to Whole.
        let too_many = RowTouched {
            records: (0..=MAX_NAMED_ROWS).collect(),
            ..Default::default()
        };
        assert_eq!(conv.row_move(too_many, listing), RowMove::Whole);
    }
}
