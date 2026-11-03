//! The chat as a screen draws it: the view model. Core keeps a conversation
//! as records of plain content; what a row looks like — narration against
//! dialogue, a call's state, a thought folded away — is decided here, once,
//! for every client. The GUI and the TUI read these values and only lay them
//! out.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;

use ride_ai::{ContentBlock, ToolResult};
use ride_runtime::ToolOutput;
use ride_runtime::say::{TextSegment, split_say_segments};
use ride_runtime::store::model::prompts;

use crate::media::MediaStat;

/// One row of the chat, as a screen draws it.
#[derive(Debug, Clone)]
pub struct ChatRow {
    pub id: String,
    pub role: String,
    pub sender: Option<SenderView>,
    /// Whether the answer is still being written.
    pub live: bool,
    /// Whether it stopped before it was written whole: a summary cut short
    /// replaced nothing.
    pub cut: bool,
    /// The images a person attached, with the size a screen reserves.
    pub images: Vec<ChatImage>,
    pub parts: Vec<ChatPart>,
}

/// One prompt in the inbox, as a screen lists it: what kind it is, the
/// control it names, and the words it carries.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InboxLine {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    pub text: String,
}

/// What content reads as on one line: its text, each image as `[image]`.
fn blocks_text(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            ContentBlock::Image { .. } => Some("[image]"),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(
            "
",
        )
}

/// The line a take-back puts back, from what the agent's queue returned: a
/// prompt's words, a compaction as the command that asks for one, a control
/// as the move it names. The inbox a screen lists is the document's alone —
/// this is only where a taken-back message returns to the composer from.
pub fn take_back_line(item: &ride_runtime::InboxItem) -> InboxLine {
    match item {
        ride_runtime::InboxItem::Prompt(content) => InboxLine {
            kind: "prompt".into(),
            action: None,
            text: blocks_text(content),
        },
        ride_runtime::InboxItem::Control(action) => InboxLine {
            kind: "control".into(),
            action: Some(action.name().to_string()),
            text: String::new(),
        },
        ride_runtime::InboxItem::Compaction => InboxLine {
            kind: "compact".into(),
            action: None,
            text: "/compact".into(),
        },
    }
}

/// One image a row draws: its reference, and the size reserved for it.
#[derive(Debug, Clone, Default)]
pub struct ChatImage {
    pub url: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// Who sent a message, as the values a screen formats.
#[derive(Debug, Clone)]
pub struct SenderView {
    /// A client's connect id, an agent's name, or `channel:id`.
    pub label: String,
    pub sent_at: Option<String>,
}

/// One piece of a row: text, dialogue, a thought, a call, a question, an
/// image, a notice or a control. One struct, with only the fields its kind
/// uses: a screen switches on `kind` and reads what it needs.
#[derive(Debug, Clone, Default)]
pub struct ChatPart {
    pub kind: String,
    pub text: Option<String>,
    /// A speaker's name, for dialogue.
    pub name: Option<String>,
    /// The avatar that speaker's card names, when the cast has one.
    pub avatar: Option<String>,
    /// A speech whose closing tag has not arrived.
    pub streaming: bool,
    pub block: Option<u32>,
    pub open: bool,
    pub ended: bool,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub call: Option<String>,
    /// What a running call has printed, and what it printed to its error
    /// stream; once it answered, what its answer carries as text.
    pub output: Option<String>,
    pub stderr: Option<String>,
    /// What a call did, as a verb a screen labels: `run`, `read`,
    /// `cast-add`, `memory-read` … The map lives here, not in a client.
    pub verb: Option<String>,
    /// How a screen lays the line out: `story` and `prose` read as text, an
    /// `mcp` call keeps its own name, anything else is a plain call.
    pub category: Option<String>,
    /// The one line that says who or what the call concerned.
    pub target: Option<String>,
    /// What the call said beyond its line, when it says more: a sub-agent's
    /// brief.
    pub detail: Option<String>,
    /// The anchor a call ran on, when it named one, and the budget it was
    /// given in milliseconds.
    pub connection: Option<String>,
    pub budget_ms: Option<u64>,
    /// Where the target sits, when it says something of its own: a search's
    /// path, beside its pattern.
    pub location: Option<String>,
    /// What kind of thing the call touched, as a name a client localizes: a
    /// log's kind.
    pub tag: Option<String>,
    /// How the call was made, as the text its arguments panel shows.
    pub arguments: Option<String>,
    /// The media sizes a markdown part places, by path: what a screen
    /// reserves before the bytes arrive.
    pub sizes: Option<Value>,
    /// A shell's exit code and whether it was cut short, read from its
    /// answer here so no client parses the envelope.
    pub exit_code: Option<i32>,
    pub cut: bool,
    /// How many images the call was given.
    pub reference_images: u32,
    pub elapsed_ms: Option<i64>,
    pub running: bool,
    /// A call whose turn ended without it: no answer came back.
    pub unfinished: bool,
    pub since: Option<String>,
    pub url: Option<String>,
    pub alt: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// A file part's bytes, for the size a card shows beside its name.
    pub size: Option<u64>,
    /// The questions an `ask_user` call asks.
    pub questions: Option<Vec<AskQuestionView>>,
    /// Whether the question waits at the conversation's end, and the run
    /// waits on this one.
    pub pending: bool,
    /// How the call ended for the user: `answered`, `skipped` or `cancelled`.
    pub outcome: Option<String>,
    /// The answers the human gave, each naming its question's index.
    pub answers: Option<Vec<AskAnswerView>>,
    pub action: Option<String>,
    pub notice: Option<String>,
    pub failed: bool,
}

impl ChatPart {
    fn of(kind: &str) -> Self {
        Self {
            kind: kind.to_string(),
            ..Self::default()
        }
    }
}

/// What the live state says about the calls beside the rows: those still
/// running, what they print, and what they already answered before their
/// turn was recorded.
#[derive(Debug)]
pub struct Running<'a> {
    pub started: &'a BTreeMap<String, DateTime<Utc>>,
    pub output: &'a BTreeMap<String, ToolOutput>,
    /// Whether the run waits on a question now: the ask it belongs to is the
    /// one a screen shows as pending.
    pub waiting: bool,
}

/// The avatars a Narrator's cast gives, by the name a speech names.
pub fn avatars(info: &crate::narrators::NarratorInfo) -> HashMap<String, String> {
    info.characters
        .iter()
        .filter(|card| !card.name.trim().is_empty())
        .filter_map(|card| {
            card.avatar
                .clone()
                .map(|avatar| (card.name.trim().to_string(), avatar))
        })
        .collect()
}

/// The cast a conversation's rows draw with, once its listing has arrived:
/// a Narrator's characters, or none for another conversation. `None` while
/// the Narrator listing is still on its way.
pub fn conversation_avatars(
    id: &str,
    narrators: Option<&[crate::narrators::NarratorInfo]>,
) -> Option<HashMap<String, String>> {
    let narrators = narrators?;
    Some(
        narrators
            .iter()
            .find(|info| info.record.id == id)
            .map(avatars)
            .unwrap_or_default(),
    )
}

/// One question a call asks, as a screen shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AskQuestionView {
    pub header: String,
    pub question: String,
    pub multi_select: bool,
    /// Whether the user may write an answer instead of picking an option.
    pub free_text: bool,
    pub options: Vec<AskOptionView>,
}

/// One option a question offers.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AskOptionView {
    pub label: String,
    pub description: String,
}

/// One question's answer, as the human gave it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AskAnswerView {
    /// The question's position in the call: repeated texts cannot answer each
    /// other.
    pub index: usize,
    pub answers: Vec<String>,
}

/// The questions a call asked, as a screen shows them.
fn ask_questions(input: &Value) -> Vec<AskQuestionView> {
    input["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|question| AskQuestionView {
            header: question["header"].as_str().unwrap_or_default().to_string(),
            question: question["question"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            multi_select: question["multi_select"] == true,
            free_text: question["disable_custom_input"] != true,
            options: question["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|option| AskOptionView {
                    label: option["label"].as_str().unwrap_or_default().to_string(),
                    description: option["description"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                })
                .filter(|option| !option.label.is_empty())
                .collect(),
        })
        .filter(|question| !question.question.is_empty())
        .collect()
}

/// The answers an ask answered with, as the human gave them.
fn ask_answers(answer: &Value) -> Vec<AskAnswerView> {
    answer["answers"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(at, row)| {
            Some(AskAnswerView {
                // A row names the question it answers by its place in the
                // questions; an answer that came without one stands where
                // it was written.
                index: row["index"]
                    .as_u64()
                    .and_then(|value| usize::try_from(value).ok())
                    .unwrap_or(at),
                answers: row["answers"]
                    .as_array()
                    .map(|list| {
                        list.iter()
                            .filter_map(|answer| answer.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default(),
            })
        })
        .filter(|answer| !answer.answers.is_empty())
        .collect()
}

/// What a row drawing the running calls depends on: which calls answered,
/// when each began and how much each printed. It moves exactly when that
/// picture does, so a screen reads the row again only then.
pub fn calls_revision(
    returned: &BTreeMap<String, ride_ai::ToolResult>,
    started: &BTreeMap<String, DateTime<Utc>>,
    output: &BTreeMap<String, ToolOutput>,
) -> String {
    use std::fmt::Write as _;
    let mut revision = String::new();
    for (call, result) in returned {
        let _ = write!(revision, "{call}:{};", result.is_error);
    }
    for (call, at) in started {
        let _ = write!(revision, "{call}@{at};");
    }
    for (call, printed) in output {
        let _ = write!(
            revision,
            "{call}+{}:{};",
            printed.stdout.len(),
            printed.stderr.len()
        );
    }
    revision
}

/// Shapes one row: `record` and the results its calls returned, as the
/// document holds them.
pub fn row(
    record: &prompts::Model,
    answers: &HashMap<String, Value>,
    index: usize,
    len: usize,
    open: &[u32],
    running: &Running<'_>,
    sizes: &std::collections::HashMap<String, MediaStat>,
    kinds: &HashMap<String, &'static str>,
    avatars: &HashMap<String, String>,
) -> ChatRow {
    let last = index + 1 == len;
    let value = serde_json::to_value(&record.prompt).unwrap_or(Value::Null);
    let kind = value["kind"].as_str().unwrap_or_default();
    let (sender, reported) = match sender(record) {
        Some((sender, reported)) => (Some(sender), reported),
        None => (None, false),
    };
    let role = match kind {
        "notice" => "notice",
        "control" => "control",
        "compaction" => "compaction",
        _ => match value["role"].as_str().unwrap_or_default() {
            // A sub-agent's report is a message the task sent, not a person:
            // it reads as a report on the task, not as a turn of the chat.
            "user" if reported => "report",
            "user" => "user",
            "assistant" => "assistant",
            _ => "other",
        },
    };
    let content = value["content"].as_array().cloned().unwrap_or_default();
    // A thought's moments are the record's, beside the prompt rather than in
    // it: a screen formats them, so they leave as the moments they name.
    let thinking_started = record.thinking_started_at.map(|at| at.to_rfc3339());
    let thinking_ended = record.thinking_ended_at.map(|at| at.to_rfc3339());
    let mut parts: Vec<ChatPart> = Vec::new();
    match kind {
        "notice" => {
            let mut part = ChatPart::of("notice");
            if value["notice"].as_str() == Some("interrupted") {
                part.notice = Some("interrupted".into());
            } else {
                part.text = Some(value["message"].as_str().unwrap_or_default().into());
                part.failed = true;
            }
            parts.push(part);
        }
        "control" => {
            let mut part = ChatPart::of("control");
            part.action = Some(value["action"].as_str().unwrap_or_default().into());
            parts.push(part);
        }
        "provider" if role == "user" || role == "report" => {
            let mut part = ChatPart::of("text");
            part.text = Some(text_of(&content));
            if !part.text.as_deref().unwrap_or_default().is_empty() {
                parts.push(part);
            }
        }
        "compaction" => answer_parts(
            &content,
            answers,
            last,
            open,
            running,
            sizes,
            kinds,
            avatars,
            &mut parts,
            thinking_started.as_deref(),
            thinking_ended.as_deref(),
        ),
        _ if role == "assistant" => answer_parts(
            &content,
            answers,
            last,
            open,
            running,
            sizes,
            kinds,
            avatars,
            &mut parts,
            thinking_started.as_deref(),
            thinking_ended.as_deref(),
        ),
        _ => {}
    }
    let images = if role == "user" {
        content
            .iter()
            .filter(|block| block["type"] == "image")
            .filter_map(|block| image_url(&block["source"]))
            .map(|url| ChatImage {
                width: sizes.get(media_path(&url)).and_then(|size| size.width),
                height: sizes.get(media_path(&url)).and_then(|size| size.height),
                url,
            })
            .collect()
    } else {
        Vec::new()
    };
    ChatRow {
        id: record.id.to_string(),
        role: role.to_string(),
        sender,
        live: matches!(record.state, ride_runtime::State::Writing),
        cut: matches!(record.state, ride_runtime::State::Cut),
        images,
        parts,
    }
}

#[allow(clippy::too_many_arguments)]
fn answer_parts(
    content: &[Value],
    answers: &HashMap<String, Value>,
    last: bool,
    open: &[u32],
    running: &Running<'_>,
    sizes: &HashMap<String, MediaStat>,
    kinds: &HashMap<String, &'static str>,
    avatars: &HashMap<String, String>,
    parts: &mut Vec<ChatPart>,
    thinking_started: Option<&str>,
    thinking_ended: Option<&str>,
) {
    let last_call = content
        .iter()
        .filter(|block| block["type"] == "tool_call")
        .filter_map(|block| block["id"].as_str())
        .last();
    let mut thinking_shown = false;
    for (at, block) in content.iter().enumerate() {
        match block["type"].as_str().unwrap_or_default() {
            "text" => {
                let text = block["text"].as_str().unwrap_or_default();
                let segments = split_say_segments(text);
                if segments
                    .iter()
                    .all(|segment| matches!(segment, TextSegment::Narration(_)))
                {
                    place_markdown(parts, text, kinds, sizes);
                    continue;
                }
                for segment in segments {
                    match segment {
                        TextSegment::Narration(text) => {
                            place_markdown(parts, &text, kinds, sizes);
                        }
                        TextSegment::Say { name, body, closed } => {
                            let mut part = ChatPart::of("say");
                            part.avatar = avatars.get(name.trim()).cloned();
                            part.name = Some(name);
                            part.text = Some(body);
                            part.streaming = !closed;
                            part.sizes = sizes_of(sizes);
                            parts.push(part);
                        }
                    }
                }
            }
            "thinking" => {
                let text = block["text"].as_str().unwrap_or_default();
                if text.trim().is_empty() {
                    continue;
                }
                let opened = open.contains(&(at as u32));
                let mut part = ChatPart::of("thinking");
                part.block = Some(at as u32);
                part.open = opened;
                part.ended = at + 1 < content.len() || thinking_ended.is_some();
                if !thinking_shown {
                    part.started_at = thinking_started.map(str::to_string);
                    part.ended_at = thinking_ended.map(str::to_string);
                }
                if opened {
                    part.text = Some(text.to_string());
                }
                parts.push(part);
                thinking_shown = true;
            }
            "tool_call" => {
                let call = block["id"].as_str().unwrap_or_default();
                let name = block["name"].as_str().unwrap_or_default();
                let input = &block["input"];
                let result = answers.get(call);
                let questions = ask_questions(input);
                let asking = name == "ask_user"
                    && (result.is_some() || last_call == Some(call))
                    && !questions.is_empty();
                if asking {
                    let mut part = ChatPart::of("ask");
                    part.call = Some(call.to_string());
                    part.questions = Some(questions);
                    let tail = last && last_call == Some(call);
                    part.pending = running.waiting && tail && result.is_none();
                    if let Some(result) = result {
                        let answer = match tool_json(result) {
                            Value::Null if result["is_error"] == true => {
                                serde_json::json!({"cancelled": true})
                            }
                            value => value,
                        };
                        part.outcome = Some(
                            if answer["cancelled"] == true {
                                "cancelled"
                            } else if answer["skipped"] == true {
                                "skipped"
                            } else {
                                "answered"
                            }
                            .into(),
                        );
                        part.answers = Some(ask_answers(&answer));
                    }
                    parts.push(part);
                    continue;
                }
                let mut part = ChatPart::of("tool");
                part.name = Some(name.to_string());
                part.call = Some(call.to_string());
                // A call folds like a thought: the same open list names the
                // blocks a screen has unfolded, tool calls and thinking
                // alike, by their place in the content.
                part.block = Some(at as u32);
                part.open = open.contains(&(at as u32));
                part.failed = result.is_some_and(|result| result["is_error"] == true);
                part.unfinished = result.is_none() && !last;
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
                timed(&mut part, call, result, running, last);
                if result.is_none()
                    && let Some(printed) = running.output.get(call)
                {
                    if !printed.stdout.is_empty() {
                        part.output = Some(printed.stdout.clone());
                    }
                    if !printed.stderr.is_empty() {
                        part.stderr = Some(printed.stderr.clone());
                    }
                }
                parts.push(part);
                if name != "sub_agent" {
                    parts.extend(result_media(result, sizes, kinds));
                }
            }
            _ => {}
        }
    }
}

/// Media a viewing tool returned: the videos join the row, so the reader
/// sees what the Narrator saw — an image does not, for it went to the
/// model's input already, and where it is stands written in the tool's own
/// answer: a picture is not shown twice.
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
        let kind = media_kind(&url, kinds);
        if kind == "image" {
            continue;
        }
        {
            let mut part = ChatPart::of(kind);
            let size = sizes.get(media_path(&url));
            part.width = size.and_then(|size| size.width);
            part.height = size.and_then(|size| size.height);
            part.size = size.and_then(|size| size.bytes);
            part.url = Some(url);
            parts.push(part);
        }
    }
    parts
}

/// Adds to `part` how long its call took: a result carries its own moments;
/// a call still running is counted only in the last row.
fn timed(
    part: &mut ChatPart,
    call: &str,
    result: Option<&Value>,
    running: &Running<'_>,
    last: bool,
) {
    let started = result
        .and_then(|result| result["started_at"].as_str())
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok());
    let ended = result
        .and_then(|result| result["ended_at"].as_str())
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok());
    if let (Some(started), Some(ended)) = (started, ended) {
        let ms = ended.signed_duration_since(started).num_milliseconds();
        if ms >= 0 {
            part.elapsed_ms = Some(ms);
        }
        return;
    }
    if result.is_some() {
        return;
    }
    let Some(since) = running.started.get(call) else {
        return;
    };
    let ms = Utc::now().signed_duration_since(*since).num_milliseconds();
    if last {
        part.running = true;
        part.since = Some(since.to_rfc3339());
    }
    if ms > 0 {
        part.elapsed_ms = Some(ms);
    }
}

/// What a call is, as a screen names it: how the row reads, the verb it
/// labels, the line that says what it concerned, and the arguments it opens
/// to. Every client reads this one answer.
fn tool_semantics(name: &str, input: &Value, result: Option<&Value>, part: &mut ChatPart) {
    part.category = Some(
        match name {
            "cast" | "log" => "story",
            "persona" | "memory" => "prose",
            _ if name.starts_with("mcp_") => "mcp",
            _ => "plain",
        }
        .into(),
    );
    part.verb = tool_verb(name, input).map(str::to_string);
    let (target, location, tag) = tool_target(name, input, result);
    part.target = target;
    part.location = location;
    part.tag = tag;
    part.arguments = tool_arguments(name, input);
    part.reference_images = input["attachments"]
        .as_array()
        .map_or(0, |list| list.len() as u32);
    part.budget_ms = input["timeout_ms"].as_u64();
    part.connection = field(input, "dispatch_anchor");
    part.detail = match name {
        "sub_agent" | "agent" => field(input, "prompt"),
        _ => None,
    };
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
        "cast" => match input["action"].as_str() {
            Some("create") => "cast-add",
            Some("delete") => "cast-remove",
            _ => "cast-update",
        },
        "log" => "log-add",
        "bash" => "run",
        "read" => "read",
        "write" => "write",
        "edit" => "edit",
        "grep" | "glob" => "search",
        "web_search" => "web-search",
        "web_fetch" | "fetch" => "fetch",
        "sub_agent" | "agent" => "delegate",
        "sub_agents" | "agents" => "list-agents",
        "logs" => "logs",
        "instructions" => "instructions",
        "dispatch_anchors" => match input["action"].as_str() {
            Some("set") => "anchors-set",
            Some("delete") => "anchors-delete",
            _ => "anchors-list",
        },
        "story" => match input["action"].as_str() {
            Some("read") => "script-read",
            Some("publish") => "script-publish",
            _ => "script-update",
        },
        "reference" => "reference",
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
        "casts" => "cast-list",
        "sources" => match input["action"].as_str() {
            Some("set") => "sources-set",
            Some("remove") => "sources-remove",
            _ => "sources-read",
        },
        "archive_story" => "archive",
        _ if name.starts_with("mcp_") => "mcp",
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

/// The one line a call reads as, what it says beside the line, and the name
/// of the kind of thing it touched.
fn tool_target(
    name: &str,
    input: &Value,
    result: Option<&Value>,
) -> (Option<String>, Option<String>, Option<String>) {
    let answer = result.map(tool_json);
    let answered = answer.as_ref();
    match name {
        "cast" => (
            field(input, "name").or_else(|| answered.and_then(|held| field(held, "name"))),
            None,
            None,
        ),
        "log" => (field(input, "title"), None, field(input, "kind")),
        "bash" => (field(input, "command"), None, None),
        "read" | "write" | "edit" => (field(input, "path"), None, None),
        "grep" | "glob" => (field(input, "pattern"), field(input, "path"), None),
        "logs" => (field(input, "query"), None, None),
        "sub_agent" | "agent" => (field(input, "name"), None, None),
        "story" => (
            answered.and_then(|held| field(held, "name").or_else(|| field(held, "story_id"))),
            None,
            None,
        ),
        "reference" => (
            field(input, "path").or_else(|| field(input, "asset")),
            None,
            None,
        ),
        "persona" => {
            if let Some(text) = field(input, "text") {
                return (Some(text), None, None);
            }
            let profile = [field(input, "name"), field(input, "description")]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            if !profile.is_empty() {
                return (Some(profile), None, None);
            }
            if input.get("avatar").is_some() || field(input, "avatar_asset").is_some() {
                return (answered.and_then(|held| field(held, "avatar")), None, None);
            }
            (None, None, None)
        }
        "memory" => {
            if input["action"].as_str() == Some("record") {
                return (field(input, "record"), None, None);
            }
            if let Some(query) = field(input, "query") {
                return (Some(query), None, None);
            }
            if let Some(node) = field(input, "name") {
                return (Some(node), None, None);
            }
            (
                answered
                    .and_then(|held| held.get("node"))
                    .and_then(|node| field(node, "name")),
                None,
                None,
            )
        }
        "dispatch_anchors" => {
            if matches!(input["action"].as_str(), Some("set" | "delete")) {
                return (field(input, "name"), None, None);
            }
            let names = answered
                .and_then(|held| held["anchors"].as_array())
                .map(|list| {
                    list.iter()
                        .filter_map(|anchor| field(anchor, "name"))
                        .collect::<Vec<_>>()
                        .join(" · ")
                })
                .filter(|joined| !joined.is_empty());
            (names, None, None)
        }
        "sources" => {
            if matches!(input["action"].as_str(), Some("set" | "remove")) {
                return (field(input, "name"), None, None);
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
            (names, None, None)
        }
        _ if name.starts_with("mcp_") => (Some(name["mcp_".len()..].to_string()), None, None),
        _ => (None, None, None),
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

/// A shell's outcome, read from its answer envelope: its two streams, its
/// exit code, and whether it was cut short. Anything else is the text it is.
fn bash_answer(answer: &str, part: &mut ChatPart) {
    let text = answer.trim_end();
    if let Ok(outcome) = serde_json::from_str::<crate::tools::BashOutcome>(text) {
        let stdout = outcome.stdout.trim_end();
        if !stdout.is_empty() {
            part.output = Some(stdout.to_string());
        }
        let stderr = outcome.stderr.trim_end();
        if !stderr.is_empty() {
            part.stderr = Some(stderr.to_string());
        }
        part.exit_code = Some(outcome.exit_code);
        part.cut = outcome.cut;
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

/// The text a record's prompt carries, its content blocks joined: what a
/// picker shows of a message, and what goes back into a composer.
pub fn prompt_text(record: &prompts::Model) -> String {
    let ride_runtime::Prompt::Provider(prompt) = &record.prompt else {
        return String::new();
    };
    blocks_text(&prompt.content)
}

/// The first message among `records` a rewind took out: what a composer
/// starts again with.
pub fn first_user_text(records: &[prompts::Model]) -> Option<String> {
    records.iter().find_map(|record| {
        let ride_runtime::Prompt::Provider(prompt) = &record.prompt else {
            return None;
        };
        if prompt.role != ride_ai::Role::User {
            return None;
        }
        let text = prompt_text(record);
        (!text.trim().is_empty()).then_some(text)
    })
}

/// The media sizes a markdown part places, as the map a screen looks a
/// reference up in. Only an image's pixels reserve a box; a plain file's
/// bytes stay with the file part that carries them.
fn sizes_of(sizes: &HashMap<String, MediaStat>) -> Option<Value> {
    if sizes.is_empty() {
        return None;
    }
    let map: serde_json::Map<String, Value> = sizes
        .iter()
        .filter_map(|(path, size)| {
            let (width, height) = (size.width?, size.height?);
            Some((path.clone(), serde_json::json!([width, height])))
        })
        .collect();
    Some(Value::Object(map))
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
                let mut part = ChatPart::of("markdown");
                part.text = Some(text.to_string());
                part.sizes = sizes_of(sizes);
                parts.push(part);
            }
            MediaSegment::Video { url, alt } => {
                let mut part = ChatPart::of("video");
                let size = sizes.get(media_path(&url));
                part.width = size.and_then(|size| size.width);
                part.height = size.and_then(|size| size.height);
                part.url = Some(url);
                part.alt = Some(alt);
                parts.push(part);
            }
            MediaSegment::File { url, name } => {
                let mut part = ChatPart::of("file");
                part.name = Some(name);
                part.size = sizes.get(media_path(&url)).and_then(|size| size.bytes);
                part.url = Some(url);
                parts.push(part);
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
        "base64" => Some(format!(
            "data:{};base64,{}",
            source["media_type"].as_str().unwrap_or_default(),
            source["data"].as_str().unwrap_or_default()
        )),
        "url" => source["url"].as_str().map(str::to_string),
        _ => None,
    }
}

/// What each call answered, as a row reads it: the results the document
/// holds, and those the live store holds before their turn is written.
pub fn answers<'a>(
    recorded: impl IntoIterator<Item = &'a ToolResult>,
    returned: impl IntoIterator<Item = &'a ToolResult>,
) -> HashMap<String, Value> {
    let mut map = HashMap::new();
    for result in recorded.into_iter().chain(returned) {
        if let Ok(value) = serde_json::to_value(result) {
            map.insert(result.tool_use_id.clone(), value);
        }
    }
    map
}

/// The calls a record makes, in order.
pub fn record_calls(record: &prompts::Model) -> Vec<&str> {
    let mut calls = Vec::new();
    if let ride_runtime::Prompt::Provider(prompt) = &record.prompt {
        for block in &prompt.content {
            if let ContentBlock::ToolCall(call) = block {
                calls.push(call.id.as_str());
            }
        }
    }
    calls
}

/// Every tool result a record's content carries.
pub(crate) fn record_results(records: &[prompts::Model]) -> Vec<&ToolResult> {
    let mut results = Vec::new();
    for result in records {
        if let ride_runtime::Prompt::Provider(prompt) = &result.prompt {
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
        ride_runtime::Sender::Client { connect_id } => (connect_id.clone(), false),
        ride_runtime::Sender::Agent { name } => (format!("agent:{name}"), false),
        ride_runtime::Sender::Report { name } => (name.clone(), true),
        ride_runtime::Sender::Anonymous => ("anonymous".to_string(), false),
        ride_runtime::Sender::Channel {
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
    use ride_ai::{ImageSource, Prompt as AiPrompt, Role, Thinking, ToolCall};
    use ride_runtime::store::model::prompts;
    use ride_runtime::{Notice, Prompt, Sender, SenderInfo, State};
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

    const EMPTY: &[u32] = &[];

    type Answers = HashMap<String, Value>;

    fn shape(record: &prompts::Model, results: &[ToolResult], last: bool) -> ChatRow {
        let started = BTreeMap::new();
        let output = BTreeMap::new();
        let running = Running {
            started: &started,
            output: &output,
            waiting: false,
        };
        let answers: Answers = answers(results.iter(), &[]);
        row(
            record,
            &answers,
            0,
            if last { 1 } else { 2 },
            EMPTY,
            &running,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        )
    }

    fn find_part<'a>(row: &'a ChatRow, kind: &str) -> &'a ChatPart {
        row.parts
            .iter()
            .find(|part| part.kind == kind)
            .unwrap_or_else(|| panic!("no {kind} part"))
    }

    #[test]
    fn a_user_prompt_carries_its_text_images_and_sender() {
        let mut record = model(
            1,
            Role::User,
            vec![
                text("Look at this"),
                ContentBlock::Image {
                    source: ImageSource::Base64 {
                        media_type: "image/png".into(),
                        data: "abc".into(),
                    },
                },
            ],
        );
        record.sender = Some(SenderInfo {
            from: Sender::Client {
                connect_id: "desk".into(),
            },
            sent_at: "2026-10-20T08:00:00Z".parse().unwrap(),
        });
        let shaped = shape(&record, &[], true);
        assert_eq!(shaped.role, "user");
        assert_eq!(shaped.images.len(), 1);
        assert_eq!(shaped.images[0].url, "data:image/png;base64,abc");
        let sender = shaped.sender.expect("a sender");
        assert_eq!(sender.label, "desk");
        assert!(sender.sent_at.is_some());
        assert_eq!(shaped.parts.len(), 1);
        assert_eq!(shaped.parts[0].kind, "text");
        assert_eq!(shaped.parts[0].text.as_deref(), Some("Look at this"));
    }

    #[test]
    fn a_user_prompt_with_only_an_attachment_has_no_text_part() {
        let record = model(
            1,
            Role::User,
            vec![ContentBlock::Image {
                source: ImageSource::Base64 {
                    media_type: "image/png".into(),
                    data: "abc".into(),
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
        let running = find_part(&live, "tool");
        assert!(!running.unfinished && !running.failed);
        let stale = shape(&record, &[], false);
        assert!(find_part(&stale, "tool").unfinished);
        let results = [answered("c1", vec![text("{\"ok\":true}")])];
        let done = shape(&record, &results, true);
        let finished = find_part(&done, "tool");
        assert!(!finished.unfinished && !finished.failed);
    }

    #[test]
    fn a_call_carries_how_long_it_took_and_when_a_running_one_began() {
        let record = model(1, Role::Assistant, vec![call("c1", "bash", json!({}))]);
        let since: DateTime<Utc> = "2026-10-23T09:00:00Z".parse().unwrap();
        let started = BTreeMap::from([("c1".to_string(), since)]);
        let output = BTreeMap::new();
        let running = Running {
            started: &started,
            output: &output,
            waiting: false,
        };
        let none = HashMap::new();
        let live = row(
            &record,
            &none,
            0,
            1,
            EMPTY,
            &running,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        let part = find_part(&live, "tool");
        assert!(part.running);
        assert_eq!(part.since.as_deref(), Some(since.to_rfc3339().as_str()));
        assert!(part.elapsed_ms.is_some_and(|ms| ms > 0));

        // A result that carries no moments ends the ticker and reports none.
        let results = [answered("c1", vec![])];
        let settled: Answers = answers(results.iter(), &[]);
        let done = row(
            &record,
            &settled,
            0,
            1,
            EMPTY,
            &running,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        let part = find_part(&done, "tool");
        assert!(!part.running);
        assert!(part.since.is_none());
        assert!(part.elapsed_ms.is_none());
    }

    #[test]
    fn a_call_in_an_older_row_does_not_keep_ticking() {
        let record = model(1, Role::Assistant, vec![call("c1", "bash", json!({}))]);
        let since: DateTime<Utc> = "2026-10-23T09:00:00Z".parse().unwrap();
        let started = BTreeMap::from([("c1".to_string(), since)]);
        let output = BTreeMap::new();
        let running = Running {
            started: &started,
            output: &output,
            waiting: false,
        };
        let none = HashMap::new();
        let old = row(
            &record,
            &none,
            0,
            2,
            EMPTY,
            &running,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        let part = find_part(&old, "tool");
        assert!(!part.running);
        assert!(part.since.is_none());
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
        let part = find_part(&shaped, "tool");
        assert_eq!(part.elapsed_ms, Some(2500));
        assert!(!part.running);
    }

    #[test]
    fn a_result_the_live_store_holds_answers_its_call() {
        let record = model(1, Role::Assistant, vec![call("c1", "bash", json!({}))]);
        let started = BTreeMap::new();
        let output = BTreeMap::new();
        let returned = [answered("c1", vec![])];
        let running = Running {
            started: &started,
            output: &output,
            waiting: false,
        };
        let answers: Answers = answers(std::iter::empty(), &returned);
        let shaped = row(
            &record,
            &answers,
            0,
            1,
            EMPTY,
            &running,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert!(!find_part(&shaped, "tool").failed);
    }

    #[test]
    fn a_worker_image_stays_out_until_the_narrator_places_it() {
        let record = model(
            1,
            Role::Assistant,
            vec![
                text("She steps onto the bridge."),
                call("c1", "sub_agent", json!({"name": "media"})),
            ],
        );
        let results = [answered(
            "c1",
            vec![
                text("![A wide shot](asset:p1)"),
                ContentBlock::Image {
                    source: ImageSource::Base64 {
                        media_type: "image/png".into(),
                        data: "abc".into(),
                    },
                },
            ],
        )];
        let shaped = shape(&record, &results, true);
        assert!(
            shaped.parts.iter().all(|part| part.kind != "image"),
            "a worker's pictures are its answer to the narrator"
        );
        assert!(
            shaped.parts.iter().all(|part| !part
                .text
                .as_deref()
                .is_some_and(|text| text.contains("asset:p1"))),
            "the worker's text is not the narrator's"
        );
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
            .filter(|part| {
                part.text
                    .as_deref()
                    .is_some_and(|text| text.contains("asset:p1"))
            })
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
        let started = BTreeMap::new();
        let output = BTreeMap::new();
        let running = Running {
            started: &started,
            output: &output,
            waiting: false,
        };
        let answered_map: Answers = answers(results.iter(), &[]);
        let shaped = row(
            &record,
            &answered_map,
            0,
            1,
            EMPTY,
            &running,
            &sizes,
            &HashMap::new(),
            &HashMap::new(),
        );
        // The picture went to the model's input; the chat shows none of it,
        // only what the tool's own answer says about it.
        assert!(shaped.parts.iter().all(|part| part.kind != "image"));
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
            find_part(&shaped, "video").url.as_deref(),
            Some("asset:clips/clip.mp4")
        );
        assert!(shaped.parts.iter().all(|part| part.kind != "image"));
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
        let part = find_part(&shaped, "tool");
        assert!(!part.failed);
        assert_eq!(
            part.output.as_deref(),
            Some("{\"exit_code\":0,\"cut\":false,\"stdout\":\"a\\n\"}")
        );
    }

    #[test]
    fn a_waiting_question_becomes_an_ask_part_and_settles_with_answers() {
        let questions = json!([{
            "question": "Where?",
            "header": "Road",
            "options": [{"label": "North", "description": "Cold"}],
        }]);
        let record = model(
            1,
            Role::Assistant,
            vec![call("c1", "ask_user", json!({"questions": questions}))],
        );
        let waiting = shape(&record, &[], true);
        let part = find_part(&waiting, "ask");
        assert!(part.questions.is_some());

        let results = [answered(
            "c1",
            vec![text(
                "{\"answers\":[{\"header\":\"Road\",\"question\":\"Where?\",\"answers\":[\"North\"]}]}",
            )],
        )];
        let settled = shape(&record, &results, true);
        let part = find_part(&settled, "ask");
        assert_eq!(part.outcome.as_deref(), Some("answered"));
        assert_eq!(part.answers.as_ref().unwrap().len(), 1);
    }

    #[test]
    fn a_cancelled_question_keeps_the_question_it_asked() {
        let questions = json!([{"question": "Where?", "options": []}]);
        let record = model(
            1,
            Role::Assistant,
            vec![call("c1", "ask_user", json!({"questions": questions}))],
        );
        let mut result = answered("c1", vec![text("tool call did not return")]);
        result.is_error = true;
        let shaped = shape(&record, &[result], true);
        let part = find_part(&shaped, "ask");
        assert_eq!(part.outcome.as_deref(), Some("cancelled"));
        assert_eq!(part.questions.as_ref().unwrap().len(), 1);
    }

    #[test]
    fn a_cast_update_keeps_the_name_its_answer_saved() {
        let record = model(
            1,
            Role::Assistant,
            vec![call(
                "c1",
                "cast",
                json!({"action": "update", "character_id": "5d10"}),
            )],
        );
        let results = [answered(
            "c1",
            vec![text("{\"id\":\"5d10\",\"name\":\"林彻\"}")],
        )];
        let shaped = shape(&record, &results, true);
        let part = find_part(&shaped, "tool");
        assert!(!part.failed);
        assert_eq!(part.target.as_deref(), Some("林彻"));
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
        let thinking: Vec<&ChatPart> = shaped
            .parts
            .iter()
            .filter(|part| part.kind == "thinking")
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

    #[test]
    fn thinking_text_is_sent_only_while_the_block_is_open() {
        let record = model(
            1,
            Role::Assistant,
            vec![ContentBlock::Thinking(Thinking {
                text: "weigh it".into(),
                signature: None,
            })],
        );
        let closed = shape(&record, &[], true);
        let part = find_part(&closed, "thinking");
        assert!(!part.open);
        assert!(part.text.is_none());

        let started = BTreeMap::new();
        let output = BTreeMap::new();
        let running = Running {
            started: &started,
            output: &output,
            waiting: false,
        };
        let none = HashMap::new();
        let opened = row(
            &record,
            &none,
            0,
            1,
            &[0],
            &running,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        let part = find_part(&opened, "thinking");
        assert!(part.open);
        assert_eq!(part.text.as_deref(), Some("weigh it"));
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
        let started = BTreeMap::new();
        let output = BTreeMap::new();
        let running = Running {
            started: &started,
            output: &output,
            waiting: false,
        };
        let none: Answers = HashMap::new();
        let shaped = row(
            &record,
            &none,
            0,
            1,
            &[1],
            &running,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        let part = find_part(&shaped, "tool");
        assert!(part.open, "the call's block is on the open list");
        assert_eq!(
            part.block,
            Some(1),
            "the part names its place in the content"
        );
    }

    #[test]
    fn a_video_an_answer_places_leaves_the_markdown() {
        let record = model(
            1,
            Role::Assistant,
            vec![text("The shot:\n\n![clip](asset:clips/clip.mp4)\n\nDone.")],
        );
        let shaped = shape(&record, &[], true);
        let kinds: Vec<&str> = shaped.parts.iter().map(|part| part.kind.as_str()).collect();
        assert_eq!(kinds, ["markdown", "video", "markdown"]);
        assert_eq!(shaped.parts[1].url.as_deref(), Some("asset:clips/clip.mp4"));
        assert_eq!(shaped.parts[1].alt.as_deref(), Some("clip"));
        assert!(
            shaped.parts[0]
                .text
                .as_deref()
                .unwrap_or_default()
                .contains("The shot:")
        );
        assert!(
            shaped.parts[2]
                .text
                .as_deref()
                .unwrap_or_default()
                .contains("Done.")
        );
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
        assert_eq!(shaped.parts[0].kind, "markdown");
        assert!(
            shaped.parts[0]
                .text
                .as_deref()
                .unwrap_or_default()
                .contains("clip.mp4")
        );
    }

    #[test]
    fn an_image_an_answer_places_stays_markdown() {
        let record = model(1, Role::Assistant, vec![text("![a](asset:images/a.png)")]);
        let shaped = shape(&record, &[], true);
        assert_eq!(shaped.parts.len(), 1);
        assert_eq!(shaped.parts[0].kind, "markdown");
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
        let started = BTreeMap::new();
        let output = BTreeMap::new();
        let running = Running {
            started: &started,
            output: &output,
            waiting: false,
        };
        let shaped = row(
            &record,
            &HashMap::new(),
            0,
            1,
            EMPTY,
            &running,
            &sizes,
            &HashMap::new(),
            &HashMap::new(),
        );
        let kinds: Vec<&str> = shaped.parts.iter().map(|part| part.kind.as_str()).collect();
        assert_eq!(kinds, ["markdown", "file", "markdown"]);
        let file = find_part(&shaped, "file");
        assert_eq!(file.name.as_deref(), Some("季度报告"));
        assert_eq!(file.url.as_deref(), Some("asset:files/report.zip"));
        assert_eq!(file.size, Some(1200));
    }

    #[test]
    fn a_file_without_a_label_is_called_by_its_name() {
        let record = model(1, Role::Assistant, vec![text("[](asset:files/report.zip)")]);
        let shaped = shape(&record, &[], true);
        let file = find_part(&shaped, "file");
        assert_eq!(file.name.as_deref(), Some("report.zip"));
    }

    #[test]
    fn an_image_link_to_an_asset_is_a_file_part_too() {
        let record = model(1, Role::Assistant, vec![text("[图](asset:images/a.png)")]);
        let shaped = shape(&record, &[], true);
        let file = find_part(&shaped, "file");
        assert_eq!(file.url.as_deref(), Some("asset:images/a.png"));
    }

    #[test]
    fn a_non_media_image_reference_is_a_file_part() {
        let record = model(
            1,
            Role::Assistant,
            vec![text("![打包](asset:files/report.zip)")],
        );
        let shaped = shape(&record, &[], true);
        let file = find_part(&shaped, "file");
        assert_eq!(file.name.as_deref(), Some("打包"));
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
        assert_eq!(shaped.parts[0].kind, "markdown");
    }

    #[test]
    fn a_sniffed_video_is_a_video_whatever_its_name() {
        let record = model(1, Role::Assistant, vec![text("![clip](asset:clips/a.bin)")]);
        let kinds = HashMap::from([("clips/a.bin".to_string(), "video/mp4")]);
        let started = BTreeMap::new();
        let output = BTreeMap::new();
        let running = Running {
            started: &started,
            output: &output,
            waiting: false,
        };
        let shaped = row(
            &record,
            &HashMap::new(),
            0,
            1,
            EMPTY,
            &running,
            &HashMap::new(),
            &kinds,
            &HashMap::new(),
        );
        assert_eq!(
            find_part(&shaped, "video").url.as_deref(),
            Some("asset:clips/a.bin")
        );
    }

    #[test]
    fn say_text_becomes_dialogue_and_notices_stay_notices() {
        let record = model(
            1,
            Role::Assistant,
            vec![text("The door opens.\n<say name=\"Sophy\">Hello</say>")],
        );
        let shaped = shape(&record, &[], true);
        assert_eq!(shaped.parts[0].kind, "markdown");
        assert_eq!(shaped.parts[1].kind, "say");
        assert_eq!(shaped.parts[1].name.as_deref(), Some("Sophy"));
        assert_eq!(shaped.parts[1].text.as_deref(), Some("Hello"));

        let mut notice = model(2, Role::User, vec![]);
        notice.prompt = Prompt::Notice(Notice::Interrupted);
        let shaped = shape(&notice, &[], true);
        assert_eq!(shaped.role, "notice");
        assert_eq!(shaped.parts[0].notice.as_deref(), Some("interrupted"));
    }

    #[test]
    fn a_result_without_moments_never_leaves_a_ticker_behind() {
        let record = model(1, Role::Assistant, vec![call("c1", "log", json!({}))]);
        let since: DateTime<Utc> = "2026-10-23T09:00:00Z".parse().unwrap();
        let started = BTreeMap::from([("c1".to_string(), since)]);
        let output = BTreeMap::new();
        let running = Running {
            started: &started,
            output: &output,
            waiting: false,
        };
        let results = [answered("c1", vec![])];
        let settled: Answers = answers(results.iter(), &[]);
        let done = row(
            &record,
            &settled,
            0,
            1,
            EMPTY,
            &running,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        let part = find_part(&done, "tool");
        assert!(!part.running);
        assert!(part.elapsed_ms.is_none());
    }

    #[test]
    fn a_tool_call_reads_as_its_verb_and_line() {
        let input = serde_json::json!({
            "action": "create",
            "name": "Ash",
            "attachments": [1, 2],
        });
        let mut part = ChatPart::of("tool");
        tool_semantics("cast", &input, None, &mut part);
        assert_eq!(part.verb.as_deref(), Some("cast-add"));
        assert_eq!(part.category.as_deref(), Some("story"));
        assert_eq!(part.target.as_deref(), Some("Ash"));
        assert_eq!(part.reference_images, 2);

        let input = serde_json::json!({"pattern": "scroll", "path": "lib/chat"});
        let mut part = ChatPart::of("tool");
        tool_semantics("grep", &input, None, &mut part);
        assert_eq!(part.verb.as_deref(), Some("search"));
        assert_eq!(part.target.as_deref(), Some("scroll"));
        assert_eq!(part.location.as_deref(), Some("lib/chat"));
    }

    #[test]
    fn a_shells_answer_is_read_as_its_streams() {
        let mut part = ChatPart::of("tool");
        bash_answer(
            r#"{"exit_code":3,"cut":true,"stdout":"out\n","stderr":"err\n"}"#,
            &mut part,
        );
        assert_eq!(part.output.as_deref(), Some("out"));
        assert_eq!(part.stderr.as_deref(), Some("err"));
        assert_eq!(part.exit_code, Some(3));
        assert!(part.cut);
    }

    #[test]
    fn an_answer_that_is_not_an_envelope_is_the_text_it_is() {
        let mut part = ChatPart::of("tool");
        bash_answer("plain output\n", &mut part);
        assert_eq!(part.output.as_deref(), Some("plain output"));
        assert_eq!(part.exit_code, None);
        assert!(!part.cut);
    }
}
