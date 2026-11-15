//! The chat as a screen draws it: the view model. Core keeps a conversation
//! as records of plain content; what a row looks like — narration against
//! dialogue, a call's state, a thought folded away — is decided here, once,
//! for every client. The GUI and the TUI read these values and only lay them
//! out.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ai::{ContentBlock, ImageSource, ToolResult};
use crate::workspace::Prompt as WorkspacePrompt;
use crate::workspace::store::model::prompts;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaStat {
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub bytes: Option<u64>,
}
pub use crate::{
    ChatPart, ContentPart, FilePart, ImageAttachment, ImageDimension, MessageDraft, NoticePart,
    PromptRole, PromptStatus, PromptView, SenderView, ThinkingPart, ToolPart, ToolStatus,
    VideoPart,
};

/// A message draft: its words, and the media it carries as URLs. A picture
/// is staged and uploaded before it comes here, so what travels is the URL
/// the conversation holds, never the bytes.
pub fn draft_of(content: &[ContentBlock]) -> MessageDraft {
    MessageDraft {
        text: content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        media: content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Image { source } => image_source_url(source),
                _ => None,
            })
            .collect(),
    }
}

/// A message waiting in the document's inbox, as the draft a screen lists.
pub fn inbox_draft(entry: &crate::workspace::InboxEntry) -> MessageDraft {
    let mut draft = draft_of(&entry.content);
    if draft.text.is_empty() && !draft.media.is_empty() {
        draft.text = "[image]".to_string();
    }
    draft
}

/// The draft a take-back puts back in the composer.
pub fn take_back_draft(item: &crate::workspace::InboxItem) -> MessageDraft {
    match item {
        crate::workspace::InboxItem::Prompt(content) => draft_of(content),
    }
}

/// Shapes one row: `record` and the results its calls returned, as the
/// document holds them.
pub fn row(
    record: &prompts::Model,
    answers: &HashMap<String, Value>,
    index: usize,
    len: usize,
    sizes: &std::collections::HashMap<String, MediaStat>,
    kinds: &HashMap<String, &'static str>,
) -> PromptView {
    let last = index + 1 == len;
    let value = serde_json::to_value(&record.prompt).unwrap_or(Value::Null);
    let kind = value["kind"].as_str().unwrap_or_default();
    let (sender, reported) = match sender(record) {
        Some((sender, reported)) => (Some(sender), reported),
        None => (None, false),
    };
    let role = match kind {
        "notice" => PromptRole::Notice,
        "compaction" => PromptRole::Compaction,
        _ => match value["role"].as_str().unwrap_or_default() {
            // A sub-agent's report is a message the task sent, not a person:
            // it reads as a report on the task, not as a turn of the chat.
            "user" if reported => PromptRole::Report,
            "user" => PromptRole::User,
            "assistant" => PromptRole::Assistant,
            _ => PromptRole::Other,
        },
    };
    let content = value["content"].as_array().cloned().unwrap_or_default();
    // A thought's moments are the record's, beside the prompt rather than in
    // it: a screen formats them, so they leave as the moments they name.
    let thinking_started = record.thinking_started_at.map(|at| at.to_rfc3339());
    let thinking_ended = record.thinking_ended_at.map(|at| at.to_rfc3339());
    let parts = match kind {
        "notice" => {
            let notice = if value["notice"].as_str() == Some("interrupted") {
                NoticePart::Interrupted
            } else {
                NoticePart::Failed(value["message"].as_str().unwrap_or_default().into())
            };
            vec![ChatPart::Notice(notice)]
        }
        "provider" if matches!(role, PromptRole::User | PromptRole::Report) => {
            let text = text_of(&content);
            if text.is_empty() {
                Vec::new()
            } else {
                vec![ChatPart::Content(ContentPart {
                    text,
                    image_sizes: Vec::new(),
                })]
            }
        }
        "compaction" => answer_parts(
            &content,
            answers,
            last,
            sizes,
            kinds,
            thinking_started.as_deref(),
            thinking_ended.as_deref(),
        ),
        _ if role == PromptRole::Assistant => answer_parts(
            &content,
            answers,
            last,
            sizes,
            kinds,
            thinking_started.as_deref(),
            thinking_ended.as_deref(),
        ),
        _ => Vec::new(),
    };
    let images = if role == PromptRole::User {
        content
            .iter()
            .filter(|block| block["type"] == "image")
            .filter_map(|block| image_url(&block["source"]))
            .map(|url| ImageAttachment {
                width: sizes.get(media_path(&url)).and_then(|size| size.width),
                height: sizes.get(media_path(&url)).and_then(|size| size.height),
                url,
            })
            .collect()
    } else {
        Vec::new()
    };
    PromptView {
        id: record.id.to_string(),
        role,
        status: match record.state {
            crate::workspace::State::Writing => PromptStatus::Streaming,
            crate::workspace::State::Cut => PromptStatus::Interrupted,
            _ => PromptStatus::Complete,
        },
        sender,
        images,
        parts,
    }
}

fn answer_parts(
    content: &[Value],
    answers: &HashMap<String, Value>,
    last: bool,
    sizes: &HashMap<String, MediaStat>,
    kinds: &HashMap<String, &'static str>,
    thinking_started: Option<&str>,
    thinking_ended: Option<&str>,
) -> Vec<ChatPart> {
    let mut parts = Vec::new();
    let mut thinking_shown = false;
    for (at, block) in content.iter().enumerate() {
        match block["type"].as_str().unwrap_or_default() {
            "text" => {
                let text = block["text"].as_str().unwrap_or_default();
                place_markdown(&mut parts, text, kinds, sizes);
            }
            "thinking" => {
                let text = block["text"].as_str().unwrap_or_default();
                if text.trim().is_empty() {
                    continue;
                }
                // The thought whole, whether or not it is open. What a screen
                // has unfolded is the screen's own business: asking the row to
                // be shaped again for it would make a fold a crossing into the
                // document, and the fold is not in the document.
                let ended = at + 1 < content.len() || thinking_ended.is_some();
                let part = ThinkingPart {
                    text: text.to_string(),
                    started_at: (!thinking_shown)
                        .then(|| thinking_started.map(str::to_string))
                        .flatten(),
                    ended_at: (!thinking_shown)
                        .then(|| thinking_ended.map(str::to_string))
                        .flatten(),
                    ended,
                };
                parts.push(ChatPart::Thinking(part));
                thinking_shown = true;
            }
            "tool_call" => {
                let call = block["id"].as_str().unwrap_or_default();
                let name = block["name"].as_str().unwrap_or_default();
                let input = &block["input"];
                let result = answers.get(call);
                let mut part = ToolPart {
                    call_id: call.to_string(),
                    name: name.to_string(),
                    verb: None,
                    summary: None,
                    arguments: None,
                    media: Vec::new(),
                    output: None,
                    stderr: None,
                    exit_code: None,
                    status: match result {
                        Some(result) if result["is_error"] == true => ToolStatus::Failed,
                        Some(_) => ToolStatus::Succeeded,
                        None if last => ToolStatus::Running,
                        None => ToolStatus::Unfinished,
                    },
                    started_at: None,
                    elapsed_ms: None,
                };
                tool_semantics(name, input, result, &mut part);
                if let Some(result) = result {
                    // A finished call's account is its answer: what it printed
                    // lives there once the stream that printed it is gone.
                    let answer = result["content"]
                        .as_array()
                        .map(|blocks| text_of(blocks))
                        .unwrap_or_default();
                    if name == "bash" {
                        bash_answer(&answer, &mut part);
                    } else if !answer.is_empty() {
                        part.output = Some(answer);
                    }
                }
                timed(&mut part, result);
                parts.push(ChatPart::Tool(part));
                if name != "sub_agent" {
                    parts.extend(result_media(result, sizes, kinds));
                }
            }
            _ => {}
        }
    }
    parts
}

/// Media a viewing tool returned: the videos join the row — an image does
/// not, for it went to the model's input already, and where it is stands
/// written in the tool's own answer: a picture is not shown twice.
fn result_media(
    result: Option<&Value>,
    sizes: &HashMap<String, MediaStat>,
    kinds: &HashMap<String, &'static str>,
) -> Vec<ChatPart> {
    let Some(result) = result else {
        return Vec::new();
    };
    let mut parts = Vec::new();
    for block in result["content"].as_array().into_iter().flatten() {
        if block["type"] != "image" {
            continue;
        }
        let Some(url) = image_url(&block["source"]) else {
            continue;
        };
        let size = sizes.get(media_path(&url));
        let kind = media_kind(&url, kinds);
        if kind == "image" {
            continue;
        }
        if kind == "video" {
            parts.push(ChatPart::Video(VideoPart {
                url,
                alt: String::new(),
                width: size.and_then(|size| size.width),
                height: size.and_then(|size| size.height),
                size: size.and_then(|size| size.bytes),
            }));
        } else {
            parts.push(ChatPart::File(FilePart {
                name: file_name("", &url),
                url,
                size: size.and_then(|size| size.bytes),
            }));
        }
    }
    parts
}

/// Adds to `part` how long its call took. The moments are the call's result
/// record's, whether it answered or is still being written: a call with no
/// record yet has nothing to count from.
fn timed(part: &mut ToolPart, result: Option<&Value>) {
    let started = result
        .and_then(|result| result["started_at"].as_str())
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok());
    let Some(started) = started else {
        return;
    };
    let ended = result
        .and_then(|result| result["ended_at"].as_str())
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok());
    if let Some(ended) = ended {
        let ms = ended.signed_duration_since(started).num_milliseconds();
        if ms >= 0 {
            part.elapsed_ms = Some(ms as u64);
        }
        return;
    }
    // No end yet: the call is still running, wherever its row sits — the
    // record it answers is being written, and its clock is the screen's.
    part.status = ToolStatus::Running;
    part.started_at = Some(started.to_rfc3339());
    let ms = Utc::now().signed_duration_since(started).num_milliseconds();
    if ms > 0 {
        part.elapsed_ms = Some(ms as u64);
    }
}

/// What a call is, as a screen names it: the verb it labels, the line that
/// says what it concerned, the arguments it opens to, and the media it
/// referenced. Every client reads this one answer.
fn tool_semantics(name: &str, input: &Value, result: Option<&Value>, part: &mut ToolPart) {
    part.verb = tool_verb(name, input).map(str::to_string);
    part.summary = tool_target(name, input, result).0;
    part.arguments = tool_arguments(name, input);
    part.media = input["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|attachment| attachment["url"].as_str().map(str::to_string))
        .collect();
}

/// A trimmed string field of a call's input.
fn field(value: &Value, key: &str) -> Option<String> {
    value[key]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// The verb a tool call reads as, from the tool's name and the action its
/// arguments name.
fn tool_verb(name: &str, input: &Value) -> Option<&'static str> {
    Some(match name {
        "bash" => "run",
        "read" => "read",
        "write" => "write",
        "edit" => "edit",
        "grep" | "glob" => "search",
        "web_search" => "web-search",
        "web_fetch" | "fetch" => "fetch",
        "sub_agent" | "agent" => "delegate",
        "sub_agents" | "agents" => "list-agents",
        "machines" => "machines",
        "instructions" => "instructions",
        "media" => {
            if media_changing(input) {
                "media-update"
            } else {
                "media-read"
            }
        }
        "persona" => {
            if persona_changing(input) {
                "persona-update"
            } else {
                "persona-read"
            }
        }
        "memory" => match input["action"].as_str() {
            Some("tree" | "read" | "search" | "record") => "memory-read",
            _ => "memory-update",
        },
        "sources" => match input["action"].as_str() {
            Some("set") => "sources-set",
            Some("remove") => "sources-remove",
            _ => "sources-read",
        },
        _ => return None,
    })
}

fn media_changing(input: &Value) -> bool {
    input.get("enabled").is_some() || input.get("flow").is_some()
}

fn persona_changing(input: &Value) -> bool {
    ["name", "description", "text", "avatar", "avatar_asset"]
        .iter()
        .any(|key| input.get(*key).is_some())
}

/// The one line a call reads as and what it says beside the line.
fn tool_target(
    name: &str,
    input: &Value,
    result: Option<&Value>,
) -> (Option<String>, Option<String>) {
    let answer = result.map(tool_json);
    let answered = answer.as_ref();
    match name {
        "bash" => (field(input, "command"), None),
        "read" | "write" | "edit" => (field(input, "path"), None),
        "grep" | "glob" => (field(input, "pattern"), field(input, "path")),
        "sub_agent" | "agent" => (field(input, "name"), None),
        "persona" => {
            if let Some(text) = field(input, "text") {
                return (Some(text), None);
            }
            let profile = [field(input, "name"), field(input, "description")]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            if !profile.is_empty() {
                return (Some(profile), None);
            }
            if input.get("avatar").is_some() || field(input, "avatar_asset").is_some() {
                return (answered.and_then(|held| field(held, "avatar")), None);
            }
            (None, None)
        }
        "memory" => {
            if input["action"].as_str() == Some("record") {
                return (field(input, "record"), None);
            }
            if let Some(query) = field(input, "query") {
                return (Some(query), None);
            }
            if let Some(node) = field(input, "name") {
                return (Some(node), None);
            }
            (
                answered
                    .and_then(|held| held.get("node"))
                    .and_then(|node| field(node, "name")),
                None,
            )
        }
        "machines" => {
            let urls = answered
                .and_then(|held| held["machines"].as_array())
                .map(|list| {
                    list.iter()
                        .filter_map(|machine| field(machine, "machine"))
                        .collect::<Vec<_>>()
                        .join(" · ")
                })
                .filter(|joined| !joined.is_empty());
            (urls, None)
        }
        "sources" => {
            if matches!(input["action"].as_str(), Some("set" | "remove")) {
                return (field(input, "name"), None);
            }
            let names = answered
                .and_then(|held| held["sources"].as_array())
                .map(|list| {
                    list.iter()
                        .filter_map(|source| field(source, "name"))
                        .collect::<Vec<_>>()
                        .join(" · ")
                })
                .filter(|joined| !joined.is_empty());
            (names, None)
        }
        _ => (None, None),
    }
}

/// How a call was made: a shell's command as it was written, any other
/// call's arguments as the JSON they are.
fn tool_arguments(name: &str, input: &Value) -> Option<String> {
    if name == "bash" {
        return input["command"].as_str().map(str::to_string);
    }
    if input.is_null() || input.as_object().is_some_and(|fields| fields.is_empty()) {
        return None;
    }
    serde_json::to_string_pretty(input).ok()
}

fn bash_answer(answer: &str, part: &mut ToolPart) {
    let text = answer.trim_end();
    if let Ok(outcome) = serde_json::from_str::<crate::machine::tools::BashOutcome>(text) {
        let stdout = outcome.stdout.trim_end();
        if !stdout.is_empty() {
            part.output = Some(stdout.to_string());
        }
        let stderr = outcome.stderr.trim_end();
        if !stderr.is_empty() {
            part.stderr = Some(stderr.to_string());
        }
        part.exit_code = Some(outcome.exit_code);
        if outcome.cut {
            part.status = ToolStatus::TimedOut;
        }
        return;
    }
    if !text.is_empty() {
        part.output = Some(text.to_string());
    }
}

/// What a tool answered, as the JSON it is.
fn tool_json(result: &Value) -> Value {
    for block in result["content"].as_array().into_iter().flatten() {
        if block["type"] != "text" {
            continue;
        }
        if let Some(text) = block["text"].as_str()
            && let Ok(value) = serde_json::from_str(text)
        {
            return value;
        }
    }
    Value::Null
}

/// The known pixel dimensions of the `asset:` images a row places, for the
/// box a screen reserves before the picture is fetched.
fn image_dimensions(sizes: &HashMap<String, MediaStat>) -> Vec<ImageDimension> {
    let mut dimensions: Vec<ImageDimension> = sizes
        .iter()
        .filter_map(|(path, size)| {
            Some(ImageDimension {
                path: path.clone(),
                width: size.width?,
                height: size.height?,
            })
        })
        .collect();
    dimensions.sort_by(|left, right| left.path.cmp(&right.path));
    dimensions
}

fn text_of(content: &[Value]) -> String {
    content
        .iter()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The media path a reference names, for a size that is already known.
fn media_path(url: &str) -> &str {
    url.strip_prefix("asset:").unwrap_or(url)
}

/// What a media reference is, by the file this client keeps — sniffed when
/// it has it, by the name it was written under when it does not. An `asset:`
/// reference that is neither an image nor a video is a file, offered to the
/// reader as an attachment; anything outside the workspace's media is drawn
/// as the picture it claims to be.
fn media_kind<'a>(url: &str, kinds: &'a HashMap<String, &'static str>) -> &'static str {
    let path = media_path(url);
    if let Some(media_type) = kinds.get(path) {
        if media_type.starts_with("video/") {
            return "video";
        }
        if media_type.starts_with("image/") {
            return "image";
        }
    }
    let extension = path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "mp4" | "m4v" | "mov" | "webm" | "mkv" => "video",
        "png" | "jpg" | "jpeg" | "webp" | "gif" if url.starts_with("asset:") => "image",
        // An asset: reference that names its file by extension is a file;
        // one with no extension at all is drawn as the picture it claims
        // to be.
        _ if url.starts_with("asset:") && path.contains('.') => "file",
        _ => "image",
    }
}

/// Puts an answer's markdown in the row, with each piece of media it places
/// standing where it was written: a video and a file are blocks beside the
/// text, not a link inside it.
fn place_markdown(
    parts: &mut Vec<ChatPart>,
    text: &str,
    kinds: &HashMap<String, &'static str>,
    sizes: &HashMap<String, MediaStat>,
) {
    for segment in split_media(text, kinds) {
        match segment {
            MediaSegment::Markdown(text) => {
                let text = text.trim();
                if text.is_empty() {
                    continue;
                }
                parts.push(ChatPart::Content(ContentPart {
                    text: text.to_string(),
                    image_sizes: image_dimensions(sizes),
                }));
            }
            MediaSegment::Video { url, alt } => {
                let size = sizes.get(media_path(&url));
                parts.push(ChatPart::Video(VideoPart {
                    url,
                    alt,
                    width: size.and_then(|size| size.width),
                    height: size.and_then(|size| size.height),
                    size: size.and_then(|size| size.bytes),
                }));
            }
            MediaSegment::File { url, name } => {
                let size = sizes.get(media_path(&url)).and_then(|size| size.bytes);
                parts.push(ChatPart::File(FilePart { name, url, size }));
            }
        }
    }
}

/// A stretch of an answer: markdown source, or a piece of media it places.
enum MediaSegment {
    Markdown(String),
    Video { url: String, alt: String },
    File { url: String, name: String },
}

/// Splits the media references out of `text`, in place: a standard Markdown
/// image whose destination is a video, and an `asset:` link — image or not —
/// that offers the reader a file. Fenced code is left whole — what it shows
/// is code, not a picture.
fn split_media(text: &str, kinds: &HashMap<String, &'static str>) -> Vec<MediaSegment> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut fence: Option<&str> = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let marker = if trimmed.starts_with("```") {
            Some("```")
        } else if trimmed.starts_with("~~~") {
            Some("~~~")
        } else {
            None
        };
        if let Some(marker) = marker {
            match fence {
                Some(held) if held == marker => fence = None,
                None => fence = Some(marker),
                _ => {}
            }
            buf.push_str(line);
            continue;
        }
        if fence.is_some() {
            buf.push_str(line);
            continue;
        }
        let mut rest = line;
        while let Some(at) = rest.find('[') {
            let Some(end) = ref_end(&rest[at..]) else {
                break;
            };
            // An image reference `![alt](url)` is a `[` with a `!` before it;
            // the bang belongs to the construct either way it goes.
            let start = at - usize::from(at > 0 && rest[..at].ends_with('!'));
            let construct = &rest[start..at + end];
            let (label, url) = parse_ref(construct);
            let placed = if start < at {
                match media_kind(&url, kinds) {
                    "video" => Some(MediaSegment::Video { url, alt: label }),
                    "image" => None,
                    _ => Some(MediaSegment::File {
                        name: file_name(&label, &url),
                        url,
                    }),
                }
            } else if url.starts_with("asset:") {
                Some(MediaSegment::File {
                    name: file_name(&label, &url),
                    url,
                })
            } else {
                None
            };
            match placed {
                Some(segment) => {
                    buf.push_str(&rest[..start]);
                    if !buf.trim().is_empty() {
                        out.push(MediaSegment::Markdown(std::mem::take(&mut buf)));
                    } else {
                        buf.clear();
                    }
                    out.push(segment);
                }
                None => buf.push_str(construct),
            }
            rest = &rest[at + end..];
        }
        buf.push_str(rest);
    }
    if !buf.trim().is_empty() {
        out.push(MediaSegment::Markdown(buf));
    }
    out
}

/// Where the reference that starts `text` ends: after its `)`.
fn ref_end(text: &str) -> Option<usize> {
    let close = text.find("](")?;
    Some(close + 2 + text[close + 2..].find(')')? + 1)
}

/// The caption and destination of `(!)[caption](destination)`.
fn parse_ref(construct: &str) -> (String, String) {
    // The construct opens with its bang, then its bracket: the caption is
    // what is past both.
    let inner = construct.strip_prefix('!').unwrap_or(construct);
    let Some(close) = inner.find("](") else {
        return (String::new(), String::new());
    };
    let label = inner[1..close].to_string();
    let url = inner[close + 2..inner.len().saturating_sub(1)].to_string();
    (label, url)
}

/// What a file part is called: the label its reference carries when it is a
/// name, and the file's own name when it is not.
fn file_name(label: &str, url: &str) -> String {
    let label = label.trim();
    if !label.is_empty() && !label.starts_with('<') {
        return label.to_string();
    }
    media_path(url)
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_string()
}

fn image_url(source: &Value) -> Option<String> {
    match source["type"].as_str()? {
        "url" => source["url"].as_str().map(str::to_string),
        _ => None,
    }
}

fn image_source_url(source: &ImageSource) -> Option<String> {
    match source {
        ImageSource::Url { url } => Some(url.clone()),
        ImageSource::Base64 { .. } => None,
    }
}

/// What each call answered, as a row reads it: the results the document
/// holds.
pub fn answers<'a>(recorded: impl IntoIterator<Item = &'a ToolResult>) -> HashMap<String, Value> {
    let mut map = HashMap::new();
    for result in recorded {
        if let Ok(value) = serde_json::to_value(result) {
            map.insert(result.tool_use_id.clone(), value);
        }
    }
    map
}

/// Every tool result a record's content carries.
pub(crate) fn record_results(records: &[prompts::Model]) -> Vec<&ToolResult> {
    let mut results = Vec::new();
    for result in records {
        if let crate::workspace::Prompt::Provider(prompt) = &result.prompt {
            for block in &prompt.content {
                if let ContentBlock::ToolResult(result) = block {
                    results.push(result);
                }
            }
        }
    }
    results
}

/// Who sent a record: its card, and whether it is a sub-agent's report.
fn sender(record: &prompts::Model) -> Option<(SenderView, bool)> {
    let info = record.sender.as_ref()?;
    let (label, reported) = match &info.from {
        // A client's own message carries no sender on a screen: who it is
        // from is the side reading it. The #[info] line the agent reads is
        // the only place the machine it came from is said.
        crate::workspace::Sender::Client { .. } => return None,
        crate::workspace::Sender::Agent { name } => (format!("agent:{name}"), false),
        crate::workspace::Sender::Report { name } => (name.clone(), true),
        crate::workspace::Sender::Anonymous => ("anonymous".to_string(), false),
        crate::workspace::Sender::Channel {
            channel,
            from,
            display,
            ..
        } => {
            let channel = channel.trim();
            let id = from.trim();
            let display = display.as_deref().unwrap_or_default().trim();
            let who = if id.is_empty() { display } else { id };
            let label = if who.is_empty() {
                channel.to_string()
            } else {
                format!("{channel}:{who}")
            };
            (label, false)
        }
    };
    Some((
        SenderView {
            label,
            sent_at: Some(info.sent_at.to_rfc3339()),
        },
        reported,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::{ImageSource, Prompt as AiPrompt, Role, Thinking, ToolCall};
    use crate::workspace::store::model::prompts;

    use crate::workspace::{Notice, Prompt, Sender, SenderInfo, State};
    use serde_json::json;
    use uuid::Uuid;

    fn model(id: u128, role: Role, content: Vec<ContentBlock>) -> prompts::Model {
        prompts::Model {
            id: Uuid::from_u128(id),
            parent_id: None,
            created_at: Utc::now(),
            sender: None,
            prompt: Prompt::Provider(AiPrompt::new(role, content)),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: State::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    fn text(body: &str) -> ContentBlock {
        ContentBlock::Text { text: body.into() }
    }

    fn call(id: &str, name: &str, input: Value) -> ContentBlock {
        ContentBlock::ToolCall(ToolCall {
            id: id.into(),
            name: name.into(),
            input,
        })
    }

    fn answered(id: &str, content: Vec<ContentBlock>) -> ToolResult {
        ToolResult {
            tool_use_id: id.into(),
            name: String::new(),
            content,
            is_error: false,
            started_at: None,
            ended_at: None,
        }
    }

    type Answers = HashMap<String, Value>;

    fn shape(record: &prompts::Model, results: &[ToolResult], last: bool) -> PromptView {
        let answers: Answers = answers(results.iter());
        row(
            record,
            &answers,
            0,
            if last { 1 } else { 2 },
            &HashMap::new(),
            &HashMap::new(),
        )
    }

    fn part_kind(part: &ChatPart) -> &'static str {
        match part {
            ChatPart::Content(_) => "content",
            ChatPart::Thinking(_) => "thinking",
            ChatPart::Tool(_) => "tool",
            ChatPart::Video(_) => "video",
            ChatPart::File(_) => "file",
            ChatPart::Notice(_) => "notice",
        }
    }

    fn tool_of(part: &ChatPart) -> &ToolPart {
        match part {
            ChatPart::Tool(tool) => tool,
            other => panic!("not a tool part: {}", part_kind(other)),
        }
    }

    fn thinking_of(part: &ChatPart) -> &ThinkingPart {
        match part {
            ChatPart::Thinking(thinking) => thinking,
            other => panic!("not a thinking part: {}", part_kind(other)),
        }
    }

    fn video_of(part: &ChatPart) -> &VideoPart {
        match part {
            ChatPart::Video(video) => video,
            other => panic!("not a video part: {}", part_kind(other)),
        }
    }

    fn file_of(part: &ChatPart) -> &FilePart {
        match part {
            ChatPart::File(file) => file,
            other => panic!("not a file part: {}", part_kind(other)),
        }
    }

    fn text_of_part(part: &ChatPart) -> &str {
        match part {
            ChatPart::Content(content) => &content.text,
            ChatPart::Thinking(thinking) => &thinking.text,
            other => panic!("not a text part: {}", part_kind(other)),
        }
    }

    fn tool_part() -> ToolPart {
        ToolPart {
            call_id: String::new(),
            name: String::new(),
            verb: None,
            summary: None,
            arguments: None,
            media: Vec::new(),
            output: None,
            stderr: None,
            exit_code: None,
            status: ToolStatus::Succeeded,
            started_at: None,
            elapsed_ms: None,
        }
    }

    fn find_part<'a>(row: &'a PromptView, kind: &str) -> &'a ChatPart {
        row.parts
            .iter()
            .find(|part| part_kind(part) == kind)
            .unwrap_or_else(|| panic!("no {kind} part"))
    }

    #[test]
    fn a_user_prompt_carries_its_text_and_images_but_no_sender() {
        let mut record = model(
            1,
            Role::User,
            vec![
                text("Look at this"),
                ContentBlock::Image {
                    source: ImageSource::Url {
                        url: "asset:images/a.png".into(),
                    },
                },
            ],
        );
        record.sender = Some(SenderInfo {
            from: Sender::Client {
                connect_id: "desk".into(),
                machine: "mq7f3a@desk".into(),
            },
            sent_at: "2026-10-20T08:00:00Z".parse().unwrap(),
        });
        let shaped = shape(&record, &[], true);
        assert_eq!(shaped.role, PromptRole::User);
        assert_eq!(shaped.images.len(), 1);
        assert_eq!(shaped.images[0].url, "asset:images/a.png");
        // A user's message names no sender on a screen: the #[info] line the
        // agent reads is where the machine it came from is said.
        assert!(shaped.sender.is_none());
        assert_eq!(shaped.parts.len(), 1);
        assert_eq!(part_kind(&shaped.parts[0]), "content");
        assert_eq!(Some(text_of_part(&shaped.parts[0])), Some("Look at this"));
    }

    #[test]
    fn a_user_prompt_with_only_an_attachment_has_no_text_part() {
        let record = model(
            1,
            Role::User,
            vec![ContentBlock::Image {
                source: ImageSource::Url {
                    url: "asset:images/a.png".into(),
                },
            }],
        );
        let shaped = shape(&record, &[], true);
        assert_eq!(shaped.images.len(), 1);
        assert!(shaped.parts.is_empty());
    }

    #[test]
    fn a_call_runs_only_in_the_last_row_and_finishes_on_its_answer() {
        let record = model(1, Role::Assistant, vec![call("c1", "bash", json!({}))]);
        let live = shape(&record, &[], true);
        let running = tool_of(find_part(&live, "tool"));
        assert_eq!(running.status, ToolStatus::Running);
        let stale = shape(&record, &[], false);
        assert!(tool_of(find_part(&stale, "tool")).status == ToolStatus::Unfinished);
        let results = [answered("c1", vec![text("{\"ok\":true}")])];
        let done = shape(&record, &results, true);
        let finished = tool_of(find_part(&done, "tool"));
        assert_eq!(finished.status, ToolStatus::Succeeded);
    }

    #[test]
    fn a_call_carries_how_long_it_took_and_when_a_running_one_began() {
        let record = model(1, Role::Assistant, vec![call("c1", "bash", json!({}))]);
        // A call still being written: its own record began and has not ended.
        let since: DateTime<Utc> = "2026-10-23T09:00:00Z".parse().unwrap();
        let mut going = answered("c1", vec![]);
        going.started_at = Some(since);
        let live_results = [going];
        let live_answers: Answers = answers(live_results.iter());
        let live = row(
            &record,
            &live_answers,
            0,
            1,
            &HashMap::new(),
            &HashMap::new(),
        );
        let part = tool_of(find_part(&live, "tool"));
        assert!(part.status == ToolStatus::Running);
        assert_eq!(
            part.started_at.as_deref(),
            Some(since.to_rfc3339().as_str())
        );
        assert!(part.elapsed_ms.is_some_and(|ms| ms > 0));

        // A result that carries no moments ends the ticker and reports none.
        let results = [answered("c1", vec![])];
        let settled: Answers = answers(results.iter());
        let done = row(&record, &settled, 0, 1, &HashMap::new(), &HashMap::new());
        let part = tool_of(find_part(&done, "tool"));
        assert_ne!(part.status, ToolStatus::Running);
        assert!(part.started_at.is_none());
        assert!(part.elapsed_ms.is_none());
    }

    #[test]
    fn a_call_in_an_older_row_does_not_keep_ticking() {
        let record = model(1, Role::Assistant, vec![call("c1", "bash", json!({}))]);
        let none = HashMap::new();
        let old = row(&record, &none, 0, 2, &HashMap::new(), &HashMap::new());
        let part = tool_of(find_part(&old, "tool"));
        assert_ne!(part.status, ToolStatus::Running);
        assert!(part.started_at.is_none());
    }

    /// A call whose result is still being written is running, wherever its
    /// row sits: the screen draws its clock from the start it names.
    #[test]
    fn a_call_still_being_written_is_running_wherever_its_row_sits() {
        let record = model(1, Role::Assistant, vec![call("c1", "bash", json!({}))]);
        let started: chrono::DateTime<chrono::Utc> = "2026-10-25T02:00:00Z".parse().unwrap();
        // The result record joins after the assistant's row, so the call's
        // own row is not the last one — and still the call is running.
        let mut running = answered("c1", vec![text("still going")]);
        running.started_at = Some(started);
        let shaped = shape(&record, &[running], false);
        let part = tool_of(find_part(&shaped, "tool"));
        assert!(
            part.status == ToolStatus::Running,
            "a call being written is running"
        );
        assert!(
            part.started_at.is_some(),
            "its clock is the screen's: {:?}",
            part.started_at
        );
    }

    #[test]
    fn a_returned_call_reads_its_moments_from_its_result() {
        let record = model(1, Role::Assistant, vec![call("c1", "bash", json!({}))]);
        let results = [ToolResult {
            tool_use_id: "c1".into(),
            name: String::new(),
            content: vec![],
            is_error: false,
            started_at: Some("2026-10-25T02:00:00.123Z".parse().unwrap()),
            ended_at: Some("2026-10-25T02:00:02.623Z".parse().unwrap()),
        }];
        let shaped = shape(&record, &results, true);
        let part = tool_of(find_part(&shaped, "tool"));
        assert_eq!(part.elapsed_ms, Some(2500));
        assert_ne!(part.status, ToolStatus::Running);
    }

    #[test]
    fn an_image_the_answer_already_places_is_not_shown_twice() {
        let record = model(
            1,
            Role::Assistant,
            vec![
                text("![A wide shot](asset:p1)"),
                call("c1", "sub_agent", json!({"name": "media"})),
            ],
        );
        let results = [answered("c1", vec![text("![A wide shot](asset:p1)")])];
        let shaped = shape(&record, &results, true);
        let placed = shaped
            .parts
            .iter()
            .filter_map(|part| match part {
                ChatPart::Content(content) => Some(content.text.as_str()),
                ChatPart::Thinking(thinking) => Some(thinking.text.as_str()),
                _ => None,
            })
            .filter(|text| text.contains("asset:p1"))
            .count();
        assert_eq!(placed, 1);
    }

    #[test]
    fn an_image_a_tool_viewed_never_joins_the_row() {
        let record = model(
            1,
            Role::Assistant,
            vec![call("c1", "reference", json!({"index": 0}))],
        );
        let results = [answered(
            "c1",
            vec![
                text("Script reference 0"),
                ContentBlock::Image {
                    source: ImageSource::Url {
                        url: "asset:refs/p1.png".into(),
                    },
                },
            ],
        )];
        let sizes = HashMap::from([(
            "refs/p1.png".to_string(),
            MediaStat {
                width: Some(4000),
                height: Some(1000),
                bytes: Some(8000),
            },
        )]);
        let answered_map: Answers = answers(results.iter());
        let shaped = row(&record, &answered_map, 0, 1, &sizes, &HashMap::new());
        // The picture went to the model's input; the chat shows none of it,
        // only what the tool's own answer says about it.
        assert!(shaped.parts.iter().all(|part| part_kind(part) != "image"));
    }

    #[test]
    fn a_video_a_tool_viewed_is_a_video_part() {
        let record = model(
            1,
            Role::Assistant,
            vec![call("c1", "reference", json!({"path": "clips/clip.mp4"}))],
        );
        let results = [answered(
            "c1",
            vec![ContentBlock::Image {
                source: ImageSource::Url {
                    url: "asset:clips/clip.mp4".into(),
                },
            }],
        )];
        let shaped = shape(&record, &results, true);
        assert_eq!(
            video_of(find_part(&shaped, "video")).url.as_str(),
            "asset:clips/clip.mp4"
        );
        assert!(shaped.parts.iter().all(|part| part_kind(part) != "image"));
    }

    #[test]
    fn a_finished_call_keeps_its_answer_as_the_output() {
        let record = model(
            1,
            Role::Assistant,
            vec![call("c1", "bash", json!({"command": "ls"}))],
        );
        let results = [answered(
            "c1",
            vec![text("{\"exit_code\":0,\"cut\":false,\"stdout\":\"a\\n\"}")],
        )];
        let shaped = shape(&record, &results, true);
        let part = tool_of(find_part(&shaped, "tool"));
        assert_ne!(part.status, ToolStatus::Failed);
        assert_eq!(
            part.output.as_deref(),
            Some("{\"exit_code\":0,\"cut\":false,\"stdout\":\"a\\n\"}")
        );
    }

    #[test]
    fn the_first_thinking_header_carries_when_it_began_and_ended() {
        let mut record = model(
            1,
            Role::Assistant,
            vec![
                ContentBlock::Thinking(Thinking {
                    text: "weigh it".into(),
                    signature: None,
                }),
                text("Okay."),
                ContentBlock::Thinking(Thinking {
                    text: "and again".into(),
                    signature: None,
                }),
            ],
        );
        record.thinking_started_at = Some("2026-10-25T02:00:00Z".parse().unwrap());
        record.thinking_ended_at = Some("2026-10-25T02:00:04.200Z".parse().unwrap());
        let shaped = shape(&record, &[], true);
        let thinking: Vec<&ThinkingPart> = shaped
            .parts
            .iter()
            .filter_map(|part| match part {
                ChatPart::Thinking(thinking) => Some(thinking),
                _ => None,
            })
            .collect();
        assert_eq!(thinking.len(), 2);
        let started = thinking[0]
            .started_at
            .as_deref()
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.with_timezone(&Utc));
        assert_eq!(started, Some("2026-10-25T02:00:00Z".parse().unwrap()));
        let ended = thinking[0]
            .ended_at
            .as_deref()
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.with_timezone(&Utc));
        assert_eq!(ended, Some("2026-10-25T02:00:04.200Z".parse().unwrap()));
        assert!(thinking[1].started_at.is_none());
    }

    /// A thought leaves whole, folded or not: which of it is on show is the
    /// screen's own state, and the row is not shaped again for a fold.
    #[test]
    fn a_thought_leaves_whole_whether_or_not_it_is_open() {
        let record = model(
            1,
            Role::Assistant,
            vec![ContentBlock::Thinking(Thinking {
                text: "weigh it".into(),
                signature: None,
            })],
        );
        let shaped = shape(&record, &[], true);
        let part = thinking_of(find_part(&shaped, "thinking"));
        assert_eq!(part.text.as_str(), "weigh it");
        assert_eq!(part.text.as_str(), "weigh it");
    }

    #[test]
    fn a_tool_call_folds_on_the_same_open_list_as_a_thought() {
        let record = model(
            1,
            Role::Assistant,
            vec![
                ContentBlock::Thinking(Thinking {
                    text: "look it up".into(),
                    signature: None,
                }),
                ContentBlock::ToolCall(ToolCall {
                    id: "c1".into(),
                    name: "bash".into(),
                    input: json!({"command": "true"}),
                }),
            ],
        );
        let none: Answers = HashMap::new();
        let shaped = row(&record, &none, 0, 1, &HashMap::new(), &HashMap::new());
        let part = tool_of(find_part(&shaped, "tool"));
        assert_eq!(part.call_id.as_str(), "c1");
    }

    #[test]
    fn a_video_an_answer_places_leaves_the_markdown() {
        let record = model(
            1,
            Role::Assistant,
            vec![text("The shot:\n\n![clip](asset:clips/clip.mp4)\n\nDone.")],
        );
        let shaped = shape(&record, &[], true);
        let kinds: Vec<&str> = shaped.parts.iter().map(|part| part_kind(part)).collect();
        assert_eq!(kinds, ["content", "video", "content"]);
        assert_eq!(
            video_of(&shaped.parts[1]).url.as_str(),
            "asset:clips/clip.mp4"
        );
        assert_eq!(video_of(&shaped.parts[1]).alt.as_str(), "clip");
        assert!(text_of_part(&shaped.parts[0]).contains("The shot:"));
        assert!(text_of_part(&shaped.parts[2]).contains("Done."));
    }

    #[test]
    fn a_video_inside_fenced_code_stays_code() {
        let record = model(
            1,
            Role::Assistant,
            vec![text("```md\n![clip](asset:clips/clip.mp4)\n```")],
        );
        let shaped = shape(&record, &[], true);
        assert_eq!(shaped.parts.len(), 1);
        assert_eq!(part_kind(&shaped.parts[0]), "content");
        assert!(text_of_part(&shaped.parts[0]).contains("clip.mp4"));
    }

    #[test]
    fn an_image_an_answer_places_stays_markdown() {
        let record = model(1, Role::Assistant, vec![text("![a](asset:images/a.png)")]);
        let shaped = shape(&record, &[], true);
        assert_eq!(shaped.parts.len(), 1);
        assert_eq!(part_kind(&shaped.parts[0]), "content");
    }

    #[test]
    fn an_asset_link_becomes_a_file_part() {
        let record = model(
            1,
            Role::Assistant,
            vec![text(
                "打包好了：[季度报告](asset:files/report.zip)\n\n再看一遍。",
            )],
        );
        let sizes = HashMap::from([(
            "files/report.zip".to_string(),
            MediaStat {
                width: None,
                height: None,
                bytes: Some(1200),
            },
        )]);
        let shaped = row(&record, &HashMap::new(), 0, 1, &sizes, &HashMap::new());
        let kinds: Vec<&str> = shaped.parts.iter().map(|part| part_kind(part)).collect();
        assert_eq!(kinds, ["content", "file", "content"]);
        let file = file_of(find_part(&shaped, "file"));
        assert_eq!(file.name.as_str(), "季度报告");
        assert_eq!(file.url.as_str(), "asset:files/report.zip");
        assert_eq!(file.size, Some(1200));
    }

    #[test]
    fn a_file_without_a_label_is_called_by_its_name() {
        let record = model(1, Role::Assistant, vec![text("[](asset:files/report.zip)")]);
        let shaped = shape(&record, &[], true);
        let file = file_of(find_part(&shaped, "file"));
        assert_eq!(file.name.as_str(), "report.zip");
    }

    #[test]
    fn an_image_link_to_an_asset_is_a_file_part_too() {
        let record = model(1, Role::Assistant, vec![text("[图](asset:images/a.png)")]);
        let shaped = shape(&record, &[], true);
        let file = file_of(find_part(&shaped, "file"));
        assert_eq!(file.url.as_str(), "asset:images/a.png");
    }

    #[test]
    fn a_non_media_image_reference_is_a_file_part() {
        let record = model(
            1,
            Role::Assistant,
            vec![text("![打包](asset:files/report.zip)")],
        );
        let shaped = shape(&record, &[], true);
        let file = file_of(find_part(&shaped, "file"));
        assert_eq!(file.name.as_str(), "打包");
    }

    #[test]
    fn an_external_link_and_a_picture_without_a_name_stay_markdown() {
        let record = model(
            1,
            Role::Assistant,
            vec![text(
                "[docs](https://example.com/x)\n\n![photo](https://example.com/photo)",
            )],
        );
        let shaped = shape(&record, &[], true);
        assert_eq!(shaped.parts.len(), 1);
        assert_eq!(part_kind(&shaped.parts[0]), "content");
    }

    #[test]
    fn a_sniffed_video_is_a_video_whatever_its_name() {
        let record = model(1, Role::Assistant, vec![text("![clip](asset:clips/a.bin)")]);
        let kinds = HashMap::from([("clips/a.bin".to_string(), "video/mp4")]);
        let shaped = row(&record, &HashMap::new(), 0, 1, &HashMap::new(), &kinds);
        assert_eq!(
            video_of(find_part(&shaped, "video")).url.as_str(),
            "asset:clips/a.bin"
        );
    }

    #[test]
    fn a_notice_stays_a_notice() {
        let mut notice = model(2, Role::User, vec![]);
        notice.prompt = Prompt::Notice(Notice::Interrupted);
        let shaped = shape(&notice, &[], true);
        assert_eq!(shaped.role, PromptRole::Notice);
        assert!(matches!(
            shaped.parts[0],
            ChatPart::Notice(NoticePart::Interrupted)
        ));
    }
    #[test]
    fn a_result_without_moments_never_leaves_a_ticker_behind() {
        let record = model(1, Role::Assistant, vec![call("c1", "read", json!({}))]);
        let results = [answered("c1", vec![])];
        let settled: Answers = answers(results.iter());
        let done = row(&record, &settled, 0, 1, &HashMap::new(), &HashMap::new());
        let part = tool_of(find_part(&done, "tool"));
        assert_ne!(part.status, ToolStatus::Running);
        assert!(part.elapsed_ms.is_none());
    }

    #[test]
    fn a_tool_call_reads_as_its_verb_and_line() {
        let input = serde_json::json!({"pattern": "scroll", "path": "lib/chat"});
        let mut part = tool_part();
        tool_semantics("grep", &input, None, &mut part);
        assert_eq!(part.verb.as_deref(), Some("search"));
        assert_eq!(part.summary.as_deref(), Some("scroll"));
    }
    #[test]
    fn a_shells_answer_is_read_as_its_streams() {
        let mut part = tool_part();
        bash_answer(
            r#"{"exit_code":3,"cut":true,"stdout":"out\n","stderr":"err\n"}"#,
            &mut part,
        );
        assert_eq!(part.output.as_deref(), Some("out"));
        assert_eq!(part.stderr.as_deref(), Some("err"));
        assert_eq!(part.exit_code, Some(3));
        assert!(part.status == ToolStatus::TimedOut);
    }

    #[test]
    fn an_answer_that_is_not_an_envelope_is_the_text_it_is() {
        let mut part = tool_part();
        bash_answer("plain output\n", &mut part);
        assert_eq!(part.output.as_deref(), Some("plain output"));
        assert_eq!(part.exit_code, None);
        assert_ne!(part.status, ToolStatus::TimedOut);
    }
}

/// Every `asset:<path>` a record names, in its text, its images and its tool
/// results.
pub(crate) fn media_paths(records: &[prompts::Model]) -> Vec<String> {
    let mut paths = std::collections::HashSet::new();
    for record in records {
        if let WorkspacePrompt::Provider(prompt) = &record.prompt {
            for block in &prompt.content {
                match block {
                    ContentBlock::Text { text } => collect_media_paths(text, &mut paths),
                    ContentBlock::Image { source } => collect_image_path(source, &mut paths),
                    ContentBlock::ToolResult(result) => {
                        for inner in &result.content {
                            match inner {
                                ContentBlock::Text { text } => {
                                    collect_media_paths(text, &mut paths)
                                }
                                ContentBlock::Image { source } => {
                                    collect_image_path(source, &mut paths)
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    paths.into_iter().collect()
}

fn collect_image_path(source: &ImageSource, paths: &mut std::collections::HashSet<String>) {
    if let ImageSource::Url { url } = source
        && let Some(relative) = url.strip_prefix("asset:")
    {
        paths.insert(relative.trim_start_matches('/').to_string());
    }
}

fn collect_media_paths(text: &str, paths: &mut std::collections::HashSet<String>) {
    let mut rest = text;
    while let Some(at) = rest.find("asset:") {
        let tail = &rest[at + "asset:".len()..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | '"' | '\'' | '>' | '<'))
            .unwrap_or(tail.len());
        if end > 0 && end <= 512 {
            paths.insert(tail[..end].trim_start_matches('/').to_string());
        }
        rest = &tail[end..];
    }
}
