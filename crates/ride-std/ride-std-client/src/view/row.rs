//! The chat as a screen draws it: the view model. Core keeps a conversation
//! as records of typed content; what a row looks like — narration against
//! dialogue, a call's state, a thought folded away — is decided here, once,
//! for every client. The GUI and the TUI read these values and only lay them
//! out.

use std::collections::HashMap;

use chrono::Utc;
use serde_json::Value;

pub use super::markdown::MediaStat;
use super::markdown::{file_name, media_kind, media_path, place_markdown};

use ride_std_conversation::Prompt as WorkspacePrompt;
use ride_std_conversation::store::model::prompts;
use ride_std_conversation::wit::ride::std_provider::types::{
    ContentBlock, ImageSource, Role as CoreRole, ToolDisplayStyle as CoreDisplayStyle, ToolResult,
    ToolResultBlock,
};

pub use crate::{
    ChatPart, ContentPart, FilePart, ImageAttachment, ImageDimension, MessageDraft, NoticePart,
    PromptRole, PromptStatus, PromptView, SenderView, ThinkingPart, ToolDisplayStyle, ToolPart,
    ToolStatus, VideoPart,
};

/// A message draft: its words, and the media it carries as URLs. A picture
/// is staged and uploaded before it comes here, so what travels is the URL
/// the conversation holds, never the bytes.
pub fn draft_of(content: &[ContentBlock]) -> MessageDraft {
    let text = content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let media: Vec<String> = content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Image(source) => image_source_url(source),
            _ => None,
        })
        .collect();
    // The one line a screen prints, computed here from the words and the
    // media the draft carries — the two values never drift apart.
    let mut lines: Vec<&str> = Vec::new();
    if !text.trim().is_empty() {
        lines.push(&text);
    }
    lines.extend(std::iter::repeat_n("[image]", media.len()));
    let display_text = lines.join("\n");
    MessageDraft {
        text,
        media,
        display_text,
    }
}

/// A message waiting in the document's inbox, as the draft a screen lists.
pub fn inbox_draft(entry: &ride_std_conversation::InboxEntry) -> MessageDraft {
    draft_of(&entry.content)
}

/// The draft a take-back puts back in the composer.
pub fn take_back_draft(item: &ride_std_conversation::InboxItem) -> MessageDraft {
    match item {
        ride_std_conversation::InboxItem::Prompt(content) => draft_of(content),
    }
}

/// Shapes one row from the record's typed prompt and the results its calls
/// returned. Nothing here serializes a prompt to guess what it said: the
/// document's own enums are the answer.
pub fn row(
    record: &prompts::Model,
    answers: &HashMap<String, &ToolResult>,
    index: usize,
    len: usize,
    sizes: &HashMap<String, MediaStat>,
    kinds: &HashMap<String, &'static str>,
) -> PromptView {
    let last = index + 1 == len;
    let (sender, reported) =
        sender(record).map_or((None, false), |(card, report)| (Some(card), report));
    // A thought's moments are the record's, beside the prompt rather than in
    // it: a screen formats them, so they leave as the moments they name.
    let thinking_started = record.thinking_started_at.map(|at| at.to_rfc3339());
    let thinking_ended = record.thinking_ended_at.map(|at| at.to_rfc3339());

    let (role, content, notice): (PromptRole, &[ContentBlock], Option<NoticePart>) =
        match &record.prompt {
            WorkspacePrompt::Provider(prompt) => {
                let role = match prompt.role {
                    // A sub-agent's report is a message the task sent, not a
                    // person: it reads as a report, not as a turn of the chat.
                    CoreRole::User if reported => PromptRole::Report,
                    CoreRole::User => PromptRole::User,
                    CoreRole::Assistant => PromptRole::Assistant,
                    _ => PromptRole::Other,
                };
                (role, &prompt.content, None)
            }
            WorkspacePrompt::Compaction(compaction) => {
                (PromptRole::Compaction, &compaction.content, None)
            }
            WorkspacePrompt::Notice(found) => {
                let part = match found {
                    ride_std_conversation::Notice::Interrupted => NoticePart::Interrupted,
                    ride_std_conversation::Notice::Failed { message } => {
                        NoticePart::Failed(message.clone())
                    }
                };
                (PromptRole::Notice, &[], Some(part))
            }
        };

    let parts = match notice {
        Some(part) => vec![ChatPart::Notice(part)],
        None => match role {
            PromptRole::User | PromptRole::Report => {
                let text = text_of(content);
                if text.is_empty() {
                    Vec::new()
                } else {
                    vec![ChatPart::Content(ContentPart {
                        text,
                        image_sizes: Vec::new(),
                    })]
                }
            }
            PromptRole::Compaction | PromptRole::Assistant => answer_parts(
                content,
                answers,
                last,
                sizes,
                kinds,
                thinking_started.as_deref(),
                thinking_ended.as_deref(),
            ),
            _ => Vec::new(),
        },
    };
    let images = if role == PromptRole::User {
        content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Image(source) => {
                    image_source_url(source).map(|url| ImageAttachment {
                        width: sizes.get(media_path(&url)).and_then(|size| size.width),
                        height: sizes.get(media_path(&url)).and_then(|size| size.height),
                        url,
                    })
                }
                _ => None,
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
    content: &[ContentBlock],
    answers: &HashMap<String, &ToolResult>,
    last: bool,
    sizes: &HashMap<String, MediaStat>,
    kinds: &HashMap<String, &'static str>,
    thinking_started: Option<&str>,
    thinking_ended: Option<&str>,
) -> Vec<ChatPart> {
    let mut parts = Vec::new();
    let mut thinking_shown = false;
    for (at, block) in content.iter().enumerate() {
        match block {
            ContentBlock::Text(text) => place_markdown(&mut parts, text, kinds, sizes),
            ContentBlock::Thinking(thought) => {
                if thought.text.trim().is_empty() {
                    continue;
                }
                // The thought whole, whether or not it is open. What a screen
                // has unfolded is the screen's own business, not the row's.
                let ended = at + 1 < content.len() || thinking_ended.is_some();
                parts.push(ChatPart::Thinking(ThinkingPart {
                    text: thought.text.clone(),
                    started_at: (!thinking_shown)
                        .then(|| thinking_started.map(str::to_string))
                        .flatten(),
                    ended_at: (!thinking_shown)
                        .then(|| thinking_ended.map(str::to_string))
                        .flatten(),
                    ended,
                }));
                thinking_shown = true;
            }
            ContentBlock::ToolCall(call) => {
                let result = answers.get(&call.id).copied();
                let mut part = ToolPart {
                    call_id: call.id.clone(),
                    name: call.name.clone(),
                    verb: None,
                    summary: None,
                    location: None,
                    display_style: ToolDisplayStyle::Code,
                    tail_preview: false,
                    arguments: tool_arguments(&call.name, &call.input()),
                    media: call
                        .input()
                        .get("attachments")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|item| {
                            item.get("url").and_then(Value::as_str).map(str::to_string)
                        })
                        .collect(),
                    output: None,
                    stderr: None,
                    exit_code: None,
                    status: match result {
                        Some(result) if result.is_error => ToolStatus::Failed,
                        Some(_) => ToolStatus::Succeeded,
                        None if last => ToolStatus::Running,
                        None => ToolStatus::Unfinished,
                    },
                    started_at: None,
                    elapsed_ms: None,
                };
                // Presentation metadata travels with the tool schema; a
                // shell only renders it, never guesses from the tool's name.
                match &call.display {
                    Some(display) => {
                        part.verb = display.verb.clone();
                        part.display_style = match display.style {
                            CoreDisplayStyle::Code => ToolDisplayStyle::Code,
                            CoreDisplayStyle::Prose => ToolDisplayStyle::Prose,
                            CoreDisplayStyle::Path => ToolDisplayStyle::Path,
                        };
                        part.tail_preview = display.tail_preview;
                        part.location = display
                            .location_key
                            .as_ref()
                            .and_then(|key| field(&call.input(), key));
                        part.summary = display
                            .summary_key
                            .as_ref()
                            .and_then(|key| field(&call.input(), key));
                    }
                    None => {
                        // Legacy records carry no display metadata. One table
                        // keeps their cards readable; new tools carry their own.
                        let (verb, summary, style, tail) = legacy(&call.name, &call.input());
                        part.verb = verb.map(str::to_string);
                        part.summary = summary;
                        part.display_style = style;
                        part.tail_preview = tail;
                        part.location = field(&call.input(), "path");
                    }
                }
                if let Some(result) = result {
                    let answer = result_text_of(&result.content);
                    if call.name == "bash" {
                        bash_answer(&answer, &mut part);
                    } else if !answer.is_empty() {
                        part.output = Some(answer);
                    }
                }
                timed(&mut part, result);
                parts.push(ChatPart::Tool(part));
                if call.name != "sub_agent" {
                    parts.extend(result_media(result, sizes, kinds));
                }
            }
            ContentBlock::ToolResult(_) | ContentBlock::Image(_) => {}
        }
    }
    parts
}

/// Media a viewing tool returned: the videos join the row — an image does
/// not, for it went to the model's input already, and where it is stands
/// written in the tool's own answer: a picture is not shown twice.
fn result_media(
    result: Option<&ToolResult>,
    sizes: &HashMap<String, MediaStat>,
    kinds: &HashMap<String, &'static str>,
) -> Vec<ChatPart> {
    let Some(result) = result else {
        return Vec::new();
    };
    let mut parts = Vec::new();
    for block in &result.content {
        let ToolResultBlock::Image(ImageSource::Url(url)) = block else {
            continue;
        };
        let size = sizes.get(media_path(url));
        let kind = media_kind(url, kinds);
        if kind == "image" {
            continue;
        }
        if kind == "video" {
            parts.push(ChatPart::Video(VideoPart {
                url: url.clone(),
                alt: String::new(),
                width: size.and_then(|size| size.width),
                height: size.and_then(|size| size.height),
                size: size.and_then(|size| size.bytes),
            }));
        } else {
            parts.push(ChatPart::File(FilePart {
                name: file_name("", url),
                url: url.clone(),
                size: size.and_then(|size| size.bytes),
            }));
        }
    }
    parts
}

/// Adds to `part` how long its call took. The moments are the result's,
/// whether it answered or is still being written.
fn timed(part: &mut ToolPart, result: Option<&ToolResult>) {
    let Some(started) = result
        .and_then(|result| result.started_at.as_deref())
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
    else {
        return;
    };
    if let Some(ended) = result
        .and_then(|result| result.ended_at.as_deref())
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
    {
        let ms = ended.signed_duration_since(started).num_milliseconds();
        if ms >= 0 {
            part.elapsed_ms = Some(ms as u64);
        }
        return;
    }
    // No end yet: the call is still running, wherever its row sits.
    part.status = ToolStatus::Running;
    part.started_at = Some(started.to_rfc3339());
    let ms = Utc::now().signed_duration_since(started).num_milliseconds();
    if ms > 0 {
        part.elapsed_ms = Some(ms as u64);
    }
}

/// A trimmed string field of a call's input.
fn field(input: &Value, key: &str) -> Option<String> {
    input[key]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// The card a legacy record reads as: its verb, its one line, its presentation
/// style and whether it previews a tail. Everything newer brings its own
/// `ToolDisplayMeta`, so this table can stay this small.
fn legacy(
    name: &str,
    input: &Value,
) -> (Option<&'static str>, Option<String>, ToolDisplayStyle, bool) {
    let verb: &'static str = match name {
        "bash" => "run",
        "read" => "read",
        "write" => "write",
        "edit" => "edit",
        "grep" | "glob" => "search",
        "web_search" => "web-search",
        "web_fetch" | "fetch" => "fetch",
        "sub_agent" | "agent" => "delegate",
        "sub_agents" | "agents" => "list-agents",
        _ => "",
    };
    let key = match name {
        "bash" => "command",
        "grep" | "glob" => "pattern",
        "sub_agent" | "agent" | "sources" => "name",
        "audit" => "record",
        _ => "path",
    };
    let style = match name {
        "read" | "write" | "edit" => ToolDisplayStyle::Path,
        "persona" | "audit" | "media" | "instructions" | "report" => ToolDisplayStyle::Prose,
        _ => ToolDisplayStyle::Code,
    };
    (
        (!verb.is_empty()).then_some(verb),
        field(input, key),
        style,
        name == "bash",
    )
}

/// How a call was made: a shell's command as written, any other call's
/// arguments as the JSON they are.
fn tool_arguments(name: &str, input: &Value) -> Option<String> {
    if name == "bash" {
        return input["command"].as_str().map(str::to_string);
    }
    if input.is_null() || input.as_object().is_some_and(|fields| fields.is_empty()) {
        return None;
    }
    serde_json::to_string_pretty(input).ok()
}

/// What the `bash` tool answers with: the JSON the coding bundle writes
/// into a call's content, read here for the card's streams and exit code.
#[derive(serde::Deserialize)]
struct BashOutcome {
    exit_code: i32,
    stdout: String,
    stderr: String,
    cut: Option<bool>,
}

fn bash_answer(answer: &str, part: &mut ToolPart) {
    let text = answer.trim_end();
    if let Ok(outcome) = serde_json::from_str::<BashOutcome>(text) {
        let stdout = outcome.stdout.trim_end();
        if !stdout.is_empty() {
            part.output = Some(stdout.to_string());
        }
        let stderr = outcome.stderr.trim_end();
        if !stderr.is_empty() {
            part.stderr = Some(stderr.to_string());
        }
        part.exit_code = Some(outcome.exit_code);
        if outcome.cut.unwrap_or(false) {
            part.status = ToolStatus::TimedOut;
        }
        return;
    }
    if !text.is_empty() {
        part.output = Some(text.to_string());
    }
}

fn text_of(content: &[ContentBlock]) -> String {
    content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn image_source_url(source: &ImageSource) -> Option<String> {
    match source {
        ImageSource::Url(url) => Some(url.clone()),
        ImageSource::Base64 { .. } => None,
    }
}

/// What each call answered, as a row reads it: the results the document
/// holds, keyed by call id and kept typed.
pub fn answers<'a>(
    recorded: impl IntoIterator<Item = &'a ToolResult>,
) -> HashMap<String, &'a ToolResult> {
    recorded
        .into_iter()
        .map(|result| (result.tool_use_id.clone(), result))
        .collect()
}

/// Every tool result a record's content carries.
pub(crate) fn record_results(records: &[prompts::Model]) -> Vec<&ToolResult> {
    let mut results = Vec::new();
    for result in records {
        if let WorkspacePrompt::Provider(prompt) = &result.prompt {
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
                    ContentBlock::Text(text) => collect_media_paths(text, &mut paths),
                    ContentBlock::Image(source) => collect_image_path(source, &mut paths),
                    ContentBlock::ToolResult(result) => {
                        for inner in &result.content {
                            match inner {
                                ToolResultBlock::Text(text) => {
                                    collect_media_paths(text, &mut paths)
                                }
                                ToolResultBlock::Image(source) => {
                                    collect_image_path(source, &mut paths)
                                }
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
    if let ImageSource::Url(url) = source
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

/// The text of a result's non-recursive blocks, joined with newlines.
fn result_text_of(blocks: &[ToolResultBlock]) -> String {
    blocks
        .iter()
        .filter_map(|block| match block {
            ToolResultBlock::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_std_conversation::types_ext::Extra;
    use ride_std_conversation::wit::ride::std_provider::types::Prompt as CorePrompt;

    fn record_with(extra: Extra) -> prompts::Model {
        prompts::Model {
            id: uuid::Uuid::now_v7(),
            parent_id: None,
            created_at: Utc::now(),
            prompt: WorkspacePrompt::Provider(CorePrompt::with_extra(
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
