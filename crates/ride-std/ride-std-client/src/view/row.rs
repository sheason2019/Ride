//! The chat as a screen draws it: the view model. Core keeps a conversation
//! as records of plain content; what a row looks like — narration against
//! dialogue, a call's state, a thought folded away — is decided here, once,
//! for every client. The GUI and the TUI read these values and only lay them
//! out.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use ride_std_conversation::Prompt as WorkspacePrompt;
use ride_std_conversation::store::model::prompts;
use ride_std_core::types::{ContentBlock, ImageSource, ToolResult};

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
    PromptRole, PromptStatus, PromptView, SenderView, ThinkingPart, ToolDisplayStyle, ToolPart,
    ToolStatus, VideoPart,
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
///
/// Its words are the words its sender wrote, and its pictures are `media`:
/// what a line reads for it — the `[image]` stand-ins included — is
/// [`MessageDraft::draft_text`]'s to say, so the draft a take-back puts back
/// in the composer carries no text the composer never held.
pub fn inbox_draft(entry: &ride_std_conversation::InboxEntry) -> MessageDraft {
    draft_of(&entry.content)
}

/// The draft a take-back puts back in the composer.
pub fn take_back_draft(item: &ride_std_conversation::InboxItem) -> MessageDraft {
    match item {
        ride_std_conversation::InboxItem::Prompt(content) => draft_of(content),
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
            ride_std_conversation::State::Writing => PromptStatus::Streaming,
            ride_std_conversation::State::Cut => PromptStatus::Interrupted,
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
                let display_meta = block.get("display").cloned().unwrap_or(Value::Null);
                let result = answers.get(call);
                let mut part = ToolPart {
                    call_id: call.to_string(),
                    name: name.to_string(),
                    verb: None,
                    summary: None,
                    // Presentation metadata travels with the tool schema; a
                    // shell only renders it, never guesses from the name.
                    location: display_meta
                        .get("location_key")
                        .and_then(|key| input.get(key.as_str()?))
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    display_style: match display_meta.get("style").and_then(Value::as_str) {
                        Some("path") => ToolDisplayStyle::Path,
                        Some("prose") => ToolDisplayStyle::Prose,
                        _ => ToolDisplayStyle::Code,
                    },
                    tail_preview: display_meta
                        .get("tail_preview")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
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
                if display_meta.is_null() {
                    // Legacy records carry no display metadata: keep their
                    // cards readable with the presentation built-ins had.
                    part.location = tool_target(name, input, result)
                        .1
                        .or_else(|| field(input, "path"));
                    part.display_style = match name {
                        "read" | "write" | "edit" => ToolDisplayStyle::Path,
                        "persona" | "audit" | "media" | "instructions" | "report" => {
                            ToolDisplayStyle::Prose
                        }
                        _ => ToolDisplayStyle::Code,
                    };
                    part.tail_preview = name == "bash";
                }
                // The tool's own display metadata wins over name-based
                // guesses, including for third-party tools this client has
                // never heard of.
                if let Some(verb) = display_meta.get("verb").and_then(Value::as_str) {
                    part.verb = Some(verb.to_string());
                }
                if let Some(key) = display_meta
                    .get("summary_key")
                    .and_then(Value::as_str)
                    .and_then(|key| input.get(key))
                    .and_then(Value::as_str)
                {
                    part.summary = Some(key.to_string());
                }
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
        "audit" => "audit",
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
        "audit" => {
            // What the call looked at: the record it read, the words it
            // searched for, or the sub-agent it audited.
            if let Some(record) = field(input, "record").or_else(|| field(input, "before")) {
                return (Some(record), None);
            }
            if let Some(query) = field(input, "query") {
                return (Some(query), None);
            }
            (field(input, "agent"), None)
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
    if let Ok(outcome) = serde_json::from_str::<ride_std_core::channel::BashOutcome>(text) {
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
fn media_kind(url: &str, kinds: &HashMap<String, &'static str>) -> &'static str {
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
        if let ride_std_conversation::Prompt::Provider(prompt) = &result.prompt {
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
/// Read from the flat `extra` table the record carries, by convention: a
/// `user` source is the viewer and shows no card; a `report` kind is a
/// sub-agent's task answer.
fn sender(record: &prompts::Model) -> Option<(SenderView, bool)> {
    let extra = record.extra();
    let source = extra.get("source").and_then(Value::as_str)?.trim();
    if source.is_empty() || source == "user" {
        return None;
    }
    let reported = extra.get("kind").and_then(Value::as_str) == Some("report");
    let label = if reported {
        source.strip_prefix("agent:").unwrap_or(source).to_string()
    } else {
        source.to_string()
    };
    let sent_at = extra
        .get("time")
        .and_then(Value::as_str)
        .map(str::to_string);
    Some((SenderView { label, sent_at }, reported))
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

#[cfg(test)]
mod tests {
    use super::*;
    use ride_std_core::types::{Extra, Role as CoreRole};

    fn record_with(extra: Extra) -> prompts::Model {
        prompts::Model {
            id: uuid::Uuid::now_v7(),
            parent_id: None,
            created_at: Utc::now(),
            prompt: WorkspacePrompt::Provider(ride_std_core::types::Prompt::with_extra(
                CoreRole::User,
                vec![],
                extra,
            )),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: Default::default(),
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    fn extra(pairs: &[(&str, &str)]) -> Extra {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), Value::String(v.to_string())))
            .collect()
    }

    #[test]
    fn a_user_source_shows_no_card() {
        let row = record_with(extra(&[("source", "user"), ("machine", "a@b:c")]));
        assert!(sender(&row).is_none());
    }

    #[test]
    fn an_agent_source_shows_its_name_without_report_flag() {
        let row = record_with(extra(&[("source", "agent:worker")]));
        let (card, reported) = sender(&row).expect("a card");
        assert_eq!(card.label, "agent:worker");
        assert!(!reported);
    }

    #[test]
    fn a_report_kind_strips_the_agent_prefix_and_flags_report() {
        let row = record_with(extra(&[("source", "agent:worker"), ("kind", "report")]));
        let (card, reported) = sender(&row).expect("a card");
        assert_eq!(card.label, "worker");
        assert!(reported);
    }

    #[test]
    fn a_channel_source_keeps_its_label_and_time() {
        let row = record_with(extra(&[
            ("source", "lark:Alice"),
            ("time", "2026-01-01T00:00:00Z"),
        ]));
        let (card, reported) = sender(&row).expect("a card");
        assert_eq!(card.label, "lark:Alice");
        assert_eq!(card.sent_at.as_deref(), Some("2026-01-01T00:00:00Z"));
        assert!(!reported);
    }
}
