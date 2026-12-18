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

use crate::ride::std_provider::types::{
    ContentBlock, ImageSource, Role as CoreRole, ToolDisplayStyle as CoreDisplayStyle, ToolResult,
    ToolResultBlock,
};
use crate::sync::{InboxEntry, Record, State};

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
        id: None,
        text,
        media,
        display_text,
    }
}

/// A message waiting in the document's inbox, as the draft a screen lists.
pub fn inbox_draft(entry: &InboxEntry) -> MessageDraft {
    let mut draft = draft_of(&entry.content);
    draft.id = Some(entry.id.clone());
    draft
}

/// Shapes one row from the record's typed prompt and the results its calls
/// returned. Nothing here serializes a prompt to guess what it said: the
/// document's own enums are the answer.
pub fn row(
    record: &Record,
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
    let thinking_started = record.thinking_started_at.clone();
    let thinking_ended = record.thinking_ended_at.clone();

    let extra = record.extra();
    let kind = extra.get("kind").and_then(Value::as_str);
    let content: &[ContentBlock] = &record.prompt.content;
    let (role, notice): (PromptRole, Option<NoticePart>) = match kind {
        Some("notice") => {
            let notice = match extra.get("notice").and_then(Value::as_str) {
                Some("failed") => NoticePart::Failed(text_of(content)),
                _ => NoticePart::Interrupted,
            };
            (PromptRole::Notice, Some(notice))
        }
        Some("compaction") => (PromptRole::Compaction, None),
        _ => {
            let role = match record.prompt.role {
                // A sub-agent's report is a message the task sent, not a
                // person: it reads as a report, not as a turn of the chat.
                CoreRole::User if reported => PromptRole::Report,
                CoreRole::User => PromptRole::User,
                CoreRole::Assistant => PromptRole::Assistant,
                _ => PromptRole::Other,
            };
            (role, None)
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
        id: record.id.clone(),
        role,
        status: match record.state {
            State::Writing => PromptStatus::Streaming,
            State::Cut => PromptStatus::Interrupted,
            State::Done => PromptStatus::Complete,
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
                let input = call.input();
                let mut part = ToolPart {
                    call_id: call.id.clone(),
                    name: call.name.clone(),
                    verb: None,
                    summary: None,
                    location: None,
                    display_style: ToolDisplayStyle::Code,
                    tail_preview: false,
                    arguments: tool_arguments(call.display.as_ref(), &input),
                    media: input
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
                            .and_then(|key| field(&input, key));
                        part.summary = display
                            .summary_key
                            .as_ref()
                            .and_then(|key| field(&input, key));
                    }
                    None => {
                        part.location = field(&input, "path");
                    }
                }
                if let Some(result) = result {
                    let answer = result_text_of(&result.content);
                    if !structured_process_answer(&answer, &mut part) && !answer.is_empty() {
                        part.output = Some(answer);
                    }
                }
                timed(&mut part, result);
                parts.push(ChatPart::Tool(part));
                parts.extend(result_media(result, sizes, kinds));
            }
            ContentBlock::ToolResult(_) | ContentBlock::Image(_) | ContentBlock::Info(_) => {}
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

/// Formats tool arguments using display metadata when a compact single-field
/// tail preview is requested; otherwise pretty-prints non-empty JSON input.
fn tool_arguments(
    display: Option<&crate::ride::std_provider::types::ToolDisplayMeta>,
    input: &Value,
) -> Option<String> {
    if let Some(meta) = display
        && meta.tail_preview
        && let Some(key) = meta.summary_key.as_deref()
        && let Some(raw) = input[key].as_str()
    {
        return Some(raw.to_string());
    }
    if input.is_null() || input.as_object().is_some_and(|fields| fields.is_empty()) {
        return None;
    }
    serde_json::to_string_pretty(input).ok()
}

/// Parses a structured process outcome JSON payload (`exit_code`/`stdout`/`stderr`)
/// into tool card fields; returns `false` when the answer is plain text or another schema.
#[derive(serde::Deserialize)]
struct ProcessOutcome {
    exit_code: i32,
    stdout: String,
    stderr: String,
    cut: Option<bool>,
}

fn structured_process_answer(answer: &str, part: &mut ToolPart) -> bool {
    let text = answer.trim_end();
    let Ok(outcome) = serde_json::from_str::<ProcessOutcome>(text) else {
        return false;
    };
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
    true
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
pub(crate) fn record_results(records: &[Record]) -> Vec<&ToolResult> {
    let mut results = Vec::new();
    for result in records {
        for block in &result.prompt.content {
            if let ContentBlock::ToolResult(result) = block {
                results.push(result);
            }
        }
    }
    results
}

/// Who sent a record: its card, and whether it is a sub-agent's report.
fn sender(record: &Record) -> Option<(SenderView, bool)> {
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
        .map(str::to_string)
        .or_else(|| (!record.created_at.is_empty()).then(|| record.created_at.clone()));
    Some((SenderView { label, sent_at }, reported))
}

/// Every `asset:<path>` a record names, in its text, its images and its tool
/// results.
pub(crate) fn media_paths(records: &[Record]) -> Vec<String> {
    let mut paths = std::collections::HashSet::new();
    for record in records {
        for block in &record.prompt.content {
            match block {
                ContentBlock::Text(text) => collect_media_paths(text, &mut paths),
                ContentBlock::Image(source) => collect_image_path(source, &mut paths),
                ContentBlock::ToolResult(result) => {
                    for inner in &result.content {
                        match inner {
                            ToolResultBlock::Text(text) => collect_media_paths(text, &mut paths),
                            ToolResultBlock::Image(source) => {
                                collect_image_path(source, &mut paths)
                            }
                            ToolResultBlock::Info(_) => {}
                        }
                    }
                }
                _ => {}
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
    use crate::protocol::types_ext::Extra;
    use crate::ride::std_provider::types::Prompt as CorePrompt;

    fn record_with(extra: Extra) -> Record {
        Record {
            id: uuid::Uuid::now_v7().to_string(),
            parent_id: None,
            created_at: Utc::now().to_rfc3339(),
            prompt: CorePrompt::with_extra(CoreRole::User, vec![], extra),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: State::Done,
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

    #[test]
    fn structured_process_answer_extracts_streams_and_timeout() {
        let mut part = ToolPart {
            call_id: "1".into(),
            name: "any_runner".into(),
            verb: None,
            summary: None,
            location: None,
            display_style: ToolDisplayStyle::Code,
            tail_preview: false,
            arguments: None,
            media: Vec::new(),
            output: None,
            stderr: None,
            exit_code: None,
            status: ToolStatus::Succeeded,
            started_at: None,
            elapsed_ms: None,
        };
        let payload = r#"{"exit_code":1,"stdout":"out\n","stderr":"err\n","cut":true}"#;
        assert!(structured_process_answer(payload, &mut part));
        assert_eq!(part.output.as_deref(), Some("out"));
        assert_eq!(part.stderr.as_deref(), Some("err"));
        assert_eq!(part.exit_code, Some(1));
        assert!(matches!(part.status, ToolStatus::TimedOut));
        assert!(!structured_process_answer("plain text", &mut part));
    }

    #[test]
    fn tool_arguments_uses_display_summary_key_when_tail_preview() {
        use crate::ride::std_provider::types::{ToolDisplayMeta, ToolDisplayStyle as CoreStyle};
        let meta = ToolDisplayMeta {
            verb: Some("run".into()),
            style: CoreStyle::Code,
            tail_preview: true,
            summary_key: Some("command".into()),
            location_key: None,
        };
        let input = serde_json::json!({ "command": "echo hi" });
        assert_eq!(
            tool_arguments(Some(&meta), &input).as_deref(),
            Some("echo hi")
        );
        assert!(
            tool_arguments(None, &input)
                .as_deref()
                .is_some_and(|s| s.contains("\"command\""))
        );
    }

    #[test]
    fn info_blocks_never_leak_into_view_rows_or_drafts() {
        let user_content = vec![
            ContentBlock::Info("[time: 2026-12-06T05:30:00Z]".into()),
            ContentBlock::Info("[machine: m1@host:/repo]".into()),
            ContentBlock::Info("[source: user]".into()),
            ContentBlock::Text("actual user text".into()),
        ];
        assert_eq!(draft_of(&user_content).text, "actual user text");

        let user_rec = Record {
            id: "u1".into(),
            parent_id: None,
            created_at: Utc::now().to_rfc3339(),
            prompt: CorePrompt {
                role: CoreRole::User,
                content: user_content,
                extra_json: None,
            },
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: State::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        };
        let user_view = row(
            &user_rec,
            &HashMap::new(),
            0,
            1,
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(
            user_view.parts,
            vec![ChatPart::Content(ContentPart {
                text: "actual user text".into(),
                image_sizes: Vec::new(),
            })]
        );

        let tool_res = ToolResult {
            tool_use_id: "c1".into(),
            name: "bash".into(),
            content: vec![
                ToolResultBlock::Info(
                    "[time: started=2026-12-06T05:30:00Z ended=2026-12-06T05:30:01Z elapsed=1000ms]"
                        .into(),
                ),
                ToolResultBlock::Text(
                    r#"{"exit_code":0,"stdout":"ok\n","stderr":""}"#.into(),
                ),
            ],
            is_error: false,
            started_at: Some("2026-12-06T05:30:00Z".into()),
            ended_at: Some("2026-12-06T05:30:01Z".into()),
        };
        let asst_rec = Record {
            id: "a1".into(),
            parent_id: None,
            created_at: Utc::now().to_rfc3339(),
            prompt: CorePrompt {
                role: CoreRole::Assistant,
                content: vec![
                    ContentBlock::Info("internal annotation".into()),
                    ContentBlock::ToolCall(crate::ride::std_provider::types::ToolCall {
                        id: "c1".into(),
                        name: "bash".into(),
                        input_json: r#"{"command":"echo ok"}"#.into(),
                        display: None,
                    }),
                ],
                extra_json: None,
            },
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: State::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        };
        let mut ans = HashMap::new();
        ans.insert("c1".to_string(), &tool_res);
        let asst_view = row(&asst_rec, &ans, 1, 2, &HashMap::new(), &HashMap::new());
        assert_eq!(asst_view.parts.len(), 1);
        let ChatPart::Tool(part) = &asst_view.parts[0] else {
            panic!("expected Tool part");
        };
        assert_eq!(part.output.as_deref(), Some("ok"));
        assert_eq!(part.exit_code, Some(0));
        assert_eq!(part.elapsed_ms, Some(1000));
    }
}
