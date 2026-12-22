//! The chat as a screen draws it: the view model. Core keeps a conversation
//! as records of typed content; what a row looks like is decided here, once,
//! for every client. Extension-specific decorations (time badges, folded reports,
//! structured process sections) arrive progressively via `view::slots`.

use std::collections::HashMap;

use serde_json::Value;

pub use super::markdown::MediaStat;
use super::markdown::{file_name, media_kind, media_path, place_markdown};

use crate::protocol::{InboxEntry, Record, State};
use crate::ride::std_provider::types::{
    ContentBlock, ImageSource, Role as CoreRole, ToolDisplayStyle as CoreDisplayStyle, ToolResult,
    ToolResultBlock,
};

pub use crate::protocol::{
    BadgeTone, ChatPart, ContentPart, FilePart, FoldedPart, I18nLabel, ImageAttachment,
    ImageDimension, MessageDraft, NoticePart, PromptRole, PromptStatus, PromptView, SlotBadge,
    ThinkingPart, ToolDisplayStyle, ToolPart, ToolSection, ToolStatus, VideoPart,
};

/// A message draft: its words, and the media it carries as URLs.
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

#[derive(Debug, Clone, Copy)]
pub struct RecordedTool<'a> {
    pub result: &'a ToolResult,
    pub running: bool,
}

/// Shapes one base row from the record's typed prompt and tool results.
/// Extension-specific badges, folding, and structured output sections are
/// layered on afterwards by `view::slots::decorate_row`.
pub fn row(
    record: &Record,
    answers: &HashMap<String, RecordedTool<'_>>,
    index: usize,
    len: usize,
    sizes: &HashMap<String, MediaStat>,
    kinds: &HashMap<String, &'static str>,
) -> PromptView {
    let last = index + 1 == len;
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
            PromptRole::User => {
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
            PromptRole::Compaction | PromptRole::Assistant => {
                answer_parts(record, answers, last, sizes, kinds)
            }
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
        badges: Vec::new(),
        images,
        parts,
    }
}

fn convert_i18n(list: Option<&Vec<crate::ride::std_provider::types::I18nLabel>>) -> Vec<I18nLabel> {
    list.into_iter()
        .flatten()
        .map(|entry| I18nLabel {
            lang: entry.lang.clone(),
            text: entry.text.clone(),
        })
        .collect()
}

fn answer_parts(
    record: &Record,
    answers: &HashMap<String, RecordedTool<'_>>,
    last: bool,
    sizes: &HashMap<String, MediaStat>,
    kinds: &HashMap<String, &'static str>,
) -> Vec<ChatPart> {
    let content: &[ContentBlock] = &record.prompt.content;
    let mut parts = Vec::new();
    for (at, block) in content.iter().enumerate() {
        match block {
            ContentBlock::Text(text) => place_markdown(&mut parts, text, kinds, sizes),
            ContentBlock::Thinking(thought) => {
                if thought.text.trim().is_empty() {
                    continue;
                }
                let ended = record.state != State::Writing
                    || record.thinking_ended == Some(true)
                    || at + 1 < content.len();
                parts.push(ChatPart::Thinking(ThinkingPart {
                    text: thought.text.clone(),
                    ended,
                    badges: Vec::new(),
                }));
            }
            ContentBlock::ToolCall(call) => {
                let entry = answers.get(&call.id).copied();
                let result = entry.map(|e| e.result);
                let input = call.input();
                let mut part = ToolPart {
                    call_id: call.id.clone(),
                    name: call.name.clone(),
                    icon: None,
                    label: None,
                    label_i18n: Vec::new(),
                    running_label: None,
                    running_label_i18n: Vec::new(),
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
                    preview: None,
                    sections: Vec::new(),
                    badges: Vec::new(),
                    status: match entry {
                        Some(e) if e.running => ToolStatus::Running,
                        Some(e) if e.result.is_error => ToolStatus::Failed,
                        Some(_) => ToolStatus::Succeeded,
                        None if last => ToolStatus::Running,
                        None => ToolStatus::Unfinished,
                    },
                };
                match &call.display {
                    Some(display) => {
                        part.icon = display.icon.clone();
                        part.label = display.label.clone();
                        part.label_i18n = convert_i18n(display.label_i18n.as_ref());
                        part.running_label = display.running_label.clone();
                        part.running_label_i18n = convert_i18n(display.running_label_i18n.as_ref());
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
                    if !answer.is_empty() {
                        part.preview = Some(answer.clone());
                        part.sections.push(ToolSection {
                            label: "output".into(),
                            text: answer,
                            tone: BadgeTone::Muted,
                        });
                    }
                }
                parts.push(ChatPart::Tool(part));
                parts.extend(result_media(result, sizes, kinds));
            }
            ContentBlock::ToolResult(_) | ContentBlock::Image(_) | ContentBlock::Info(_) => {}
        }
    }
    parts
}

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

fn field(input: &Value, key: &str) -> Option<String> {
    input[key]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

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

pub fn answers<'a>(
    recorded: impl IntoIterator<Item = RecordedTool<'a>>,
) -> HashMap<String, RecordedTool<'a>> {
    recorded
        .into_iter()
        .map(|entry| (entry.result.tool_use_id.clone(), entry))
        .collect()
}

pub(crate) fn record_results(records: &[Record]) -> Vec<RecordedTool<'_>> {
    let mut results = Vec::new();
    for record in records {
        let running = record.state == State::Writing;
        for block in &record.prompt.content {
            if let ContentBlock::ToolResult(result) = block {
                results.push(RecordedTool { result, running });
            }
        }
    }
    results
}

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
    use crate::ride::std_provider::types::{Prompt as CorePrompt, ToolDisplayMeta};
    use chrono::Utc;

    #[test]
    fn tool_display_meta_copies_self_describing_fields_and_generic_output_section() {
        let meta = ToolDisplayMeta {
            icon: Some("terminal".into()),
            label: Some("Command".into()),
            label_i18n: Some(vec![crate::ride::std_provider::types::I18nLabel {
                lang: "zh".into(),
                text: "执行命令".into(),
            }]),
            running_label: Some("Running".into()),
            running_label_i18n: None,
            style: CoreDisplayStyle::Code,
            tail_preview: true,
            summary_key: Some("command".into()),
            location_key: None,
        };
        let input = serde_json::json!({ "command": "echo hi" });
        assert_eq!(
            tool_arguments(Some(&meta), &input).as_deref(),
            Some("echo hi")
        );

        let tool_res = ToolResult {
            tool_use_id: "c1".into(),
            name: "bash".into(),
            content: vec![
                ToolResultBlock::Info("[time: elapsed=1000ms]".into()),
                ToolResultBlock::Text("hello".into()),
            ],
            is_error: false,
        };
        let asst_rec = Record {
            id: "a1".into(),
            parent_id: None,
            created_at: Utc::now().to_rfc3339(),
            prompt: CorePrompt {
                role: CoreRole::Assistant,
                content: vec![
                    ContentBlock::Info("internal".into()),
                    ContentBlock::ToolCall(crate::ride::std_provider::types::ToolCall {
                        id: "c1".into(),
                        name: "bash".into(),
                        input_json: r#"{"command":"echo ok"}"#.into(),
                        display: Some(meta),
                    }),
                ],
                extra_json: None,
            },
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: State::Done,
            thinking_ended: None,
        };
        let mut ans = HashMap::new();
        ans.insert(
            "c1".to_string(),
            RecordedTool {
                result: &tool_res,
                running: false,
            },
        );
        let view = row(&asst_rec, &ans, 1, 2, &HashMap::new(), &HashMap::new());
        assert!(view.badges.is_empty());
        let ChatPart::Tool(part) = &view.parts[0] else {
            panic!("expected Tool part");
        };
        assert_eq!(part.icon.as_deref(), Some("terminal"));
        assert_eq!(part.label.as_deref(), Some("Command"));
        assert_eq!(part.label_i18n[0].text, "执行命令");
        assert_eq!(part.preview.as_deref(), Some("hello"));
        assert_eq!(part.sections.len(), 1);
        assert_eq!(part.sections[0].label, "output");
        assert!(part.badges.is_empty());
    }

    #[test]
    fn info_blocks_never_leak_into_base_rows_or_drafts() {
        let user_content = vec![
            ContentBlock::Info("[time: 2026-12-06T05:30:00Z]".into()),
            ContentBlock::Text("actual user text".into()),
        ];
        assert_eq!(draft_of(&user_content).text, "actual user text");
        let rec = Record {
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
            thinking_ended: None,
        };
        let view = row(
            &rec,
            &HashMap::new(),
            0,
            1,
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(
            view.parts,
            vec![ChatPart::Content(ContentPart {
                text: "actual user text".into(),
                image_sizes: Vec::new(),
            })]
        );
    }

    #[test]
    fn thinking_part_marks_ended_for_closed_thought_done_or_cut_records() {
        let make = |state: State, thinking_ended: Option<bool>| Record {
            id: "a1".into(),
            parent_id: None,
            created_at: Utc::now().to_rfc3339(),
            prompt: CorePrompt {
                role: CoreRole::Assistant,
                content: vec![ContentBlock::Thinking(
                    crate::ride::std_provider::types::Thinking {
                        text: "reasoning".into(),
                        signature: None,
                    },
                )],
                extra_json: None,
            },
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state,
            thinking_ended,
        };
        let is_ended =
            |rec: &Record| match row(rec, &HashMap::new(), 0, 1, &HashMap::new(), &HashMap::new())
                .parts
                .first()
            {
                Some(ChatPart::Thinking(t)) => t.ended,
                other => panic!("expected thinking part, got {other:?}"),
            };

        assert!(!is_ended(&make(State::Writing, None)));
        assert!(!is_ended(&make(State::Writing, Some(false))));
        assert!(is_ended(&make(State::Writing, Some(true))));
        assert!(is_ended(&make(State::Cut, None)));
        assert!(is_ended(&make(State::Done, None)));
    }
}
