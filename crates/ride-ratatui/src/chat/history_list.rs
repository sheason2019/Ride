use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::chat::compact_summary;
use crate::chat::control;
use crate::chat::help_card::{self, HelpCard};
use crate::chat::mcp_card;
use crate::chat::tool_card::ToolView;
use crate::chat::user_prompt;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_ai::{ContentBlock, Role, ToolCall, ToolResult};
use ride_daemon::prompts::Replica;
use ride_daemon::view::{self, ChatPart, ChatRow, Running};
use ride_runtime::store::model::prompts;
use ride_runtime::{Prompt, State};
use uuid::Uuid;

use crate::text::{CONTENT_PAD, blank_line, wrapped};
use crate::theme::{BG, ERROR_FG};

const MSG_GAP: usize = 1;

/// The row of the help card the client shows on its own.
pub(crate) const HELP_ID: Uuid = Uuid::from_u128(u128::MAX - 1);

/// The row of the MCP servers card `/mcp` shows.
pub(crate) const MCP_ID: Uuid = Uuid::from_u128(u128::MAX - 2);

/// What the chat shows, in order: the history, the answer being written as
/// its last record, then the help card.
pub struct Rows<'a> {
    pub replica: Option<&'a Replica>,
    pub help: Option<&'a HelpCard>,
    pub mcp: Option<&'a mcp_card::McpCard>,
}

/// Each tool call's answer, by the call's id.
type Answers<'a> = HashMap<&'a str, &'a ToolResult>;

#[derive(Clone, Default)]
struct RenderedRow {
    lines: Arc<[Line<'static>]>,
    /// Each thinking header's line offset and content block index.
    thinking_headers: Arc<[(usize, usize)]>,
    /// Each tool header's line offset and content block index.
    tool_headers: Arc<[(usize, usize)]>,
}

impl From<Vec<Line<'static>>> for RenderedRow {
    fn from(lines: Vec<Line<'static>>) -> Self {
        Self {
            lines: lines.into(),
            thinking_headers: Arc::default(),
            tool_headers: Arc::default(),
        }
    }
}

pub struct HistoryList {
    ordered: Vec<(Uuid, std::ops::Range<usize>, RenderedRow)>,
    total_lines: usize,
    pub dirty: bool,
    width: usize,
    /// One rendered row each, keyed by id, with the version it was rendered
    /// at: a matching version is reused instead of re-rendered. Only the rows
    /// of the last rebuild are kept.
    rows: HashMap<Uuid, (u64, RenderedRow)>,
    /// Cached `(record, results)` by place, for settled rows in the current
    /// document: avoids re-deserializing every Loro map on every frame.
    decoded: Vec<Option<Arc<(prompts::Model, Vec<ToolResult>)>>>,
    doc_view: Option<ride_runtime::Conversation>,
    gap: usize,
    is_story: bool,
    /// Which thoughts the reader unfolded, by the row and block they stand at.
    /// A fold is the reader's: the document says nothing about it.
    thinking_overrides: HashMap<(Uuid, usize), bool>,
    thinking_headers: Vec<(usize, Uuid, usize)>,
    /// The same for the cards of tool calls.
    tool_overrides: HashMap<(Uuid, usize), bool>,
    tool_headers: Vec<(usize, Uuid, usize)>,
}

impl Default for HistoryList {
    fn default() -> Self {
        Self {
            ordered: Vec::new(),
            total_lines: 0,
            dirty: true,
            width: 0,
            rows: HashMap::new(),
            decoded: Vec::new(),
            doc_view: None,
            gap: MSG_GAP,
            is_story: false,
            thinking_overrides: HashMap::new(),
            thinking_headers: Vec::new(),
            tool_overrides: HashMap::new(),
            tool_headers: Vec::new(),
        }
    }
}

impl HistoryList {
    /// Render mode is part of the cache identity, even for shared fork records.
    pub fn set_story(&mut self, is_story: bool) {
        if self.is_story != is_story {
            self.is_story = is_story;
            self.rows.clear();
            self.dirty = true;
        }
    }

    /// One tool card's header, clicked: it alone turns over.
    pub fn toggle_tool_at(&mut self, line: usize) -> bool {
        let Some(&(_, id, block)) = self.tool_headers.iter().find(|(at, _, _)| *at == line) else {
            return false;
        };
        let open = self.tool_overrides.entry((id, block)).or_insert(false);
        *open = !*open;
        self.rows.remove(&id);
        self.dirty = true;
        true
    }

    pub fn toggle_thinking_at(&mut self, line: usize) -> bool {
        let Some(&(_, id, block)) = self.thinking_headers.iter().find(|(at, _, _)| *at == line)
        else {
            return false;
        };
        let open = self.thinking_overrides.entry((id, block)).or_insert(false);
        *open = !*open;
        self.rows.remove(&id);
        self.dirty = true;
        true
    }

    fn push_row(&mut self, id: Uuid, version: u64, render: impl FnOnce() -> RenderedRow) {
        let rendered = match self.rows.get(&id) {
            Some((cached_version, cached)) if *cached_version == version => cached.clone(),
            _ => {
                let fresh = render();
                self.rows.insert(id, (version, fresh.clone()));
                fresh
            }
        };
        if rendered.lines.is_empty() {
            return;
        }
        let start = self.total_lines;
        let end = start + rendered.lines.len() + self.gap;
        self.thinking_headers.extend(
            rendered
                .thinking_headers
                .iter()
                .map(|&(line, block)| (start + line, id, block)),
        );
        self.tool_headers.extend(
            rendered
                .tool_headers
                .iter()
                .map(|&(line, block)| (start + line, id, block)),
        );
        self.ordered.push((id, start..end, rendered));
        self.total_lines = end;
    }

    pub fn rebuild(&mut self, rows: &Rows, width: usize) {
        if self.width != width {
            self.rows.clear();
            self.width = width;
        }
        self.ordered.clear();
        self.total_lines = 0;
        self.thinking_headers.clear();
        self.tool_headers.clear();
        let replica = rows.replica;
        let same_doc = matches!(
            (&self.doc_view, replica),
            (Some(prev), Some(curr)) if prev.shares_document(curr.view())
        );
        if !same_doc {
            self.decoded.clear();
            self.doc_view = replica.map(|r| r.view().clone());
        }
        let is_story = self.is_story;
        let live = replica
            .map(|replica| replica.live_data())
            .unwrap_or_default();
        // A terminal reserves no picture box, and names a media file by its
        // extension when the view has no type: both are screen-side facts.
        let sizes = HashMap::new();
        let kinds = HashMap::new();
        let avatars = HashMap::new();
        let total = replica.map(|replica| replica.row_len()).unwrap_or(0);
        if self.decoded.len() < total {
            self.decoded.resize_with(total, || None);
        } else {
            self.decoded.truncate(total);
        }
        let folds = Folds {
            thinking: self.thinking_overrides.clone(),
            tool: self.tool_overrides.clone(),
        };
        let running = Running {
            waiting: live.waiting.is_some(),
        };
        for index in 0..total {
            let Some(replica) = replica else {
                continue;
            };
            let is_settled = index + 2 < total
                && self
                    .decoded
                    .get(index)
                    .and_then(|slot| slot.as_deref())
                    .is_some_and(|(rec, res)| {
                        rec.state != State::Writing
                            && res.iter().all(|r| r.ended_at.is_some())
                            && view::record_calls(rec).len() <= res.len()
                    });
            if !is_settled {
                self.decoded[index] = replica
                    .row_at(index)
                    .map(|(record, _)| Arc::new((record, replica.results_at(index))));
            }
            let Some(entry) = self.decoded[index].clone() else {
                continue;
            };
            let (record, recorded) = entry.as_ref();
            // A tool result is drawn inside its call's card, not as a row of its own.
            if matches!(
                &record.prompt,
                Prompt::Provider(prompt) if prompt.role == Role::ToolResult
            ) {
                continue;
            }
            let answers: Answers = recorded
                .iter()
                .map(|result| (result.tool_use_id.as_str(), result))
                .collect();
            let version =
                record_version(record, &answers, index + 1 == total, live.waiting.is_some());
            self.push_row(record.id, version, || {
                let row_answers = view::answers(recorded.iter());
                let row = view::row(
                    record,
                    &row_answers,
                    index,
                    total,
                    &running,
                    &sizes,
                    &kinds,
                    &avatars,
                );
                let prompt = (row.role == "user").then(|| {
                    row.parts
                        .iter()
                        .filter_map(|part| part.text.clone())
                        .collect::<Vec<_>>()
                        .join("\n")
                });
                row_lines(&row, width, is_story, prompt.as_deref(), &folds)
            });
        }
        if let Some(help) = rows.help {
            let help = help.clone();
            self.push_row(HELP_ID, version_of_help(&help), || {
                help_card::lines(&help).into()
            });
        }
        if let Some(mcp) = rows.mcp {
            let mcp = mcp.clone();
            self.push_row(MCP_ID, version_of_mcp(&mcp), || {
                mcp_card::lines(&mcp).into()
            });
        }
        let shown: HashSet<Uuid> = self.ordered.iter().map(|(id, _, _)| *id).collect();
        self.rows.retain(|id, _| shown.contains(id));
        self.thinking_overrides
            .retain(|(id, _), _| shown.contains(id));
        self.tool_overrides.retain(|(id, _), _| shown.contains(id));
    }

    pub fn total_lines(&self) -> usize {
        self.total_lines
    }

    #[cfg(test)]
    pub fn row_ids(&self) -> Vec<Uuid> {
        self.ordered.iter().map(|(id, _, _)| *id).collect()
    }

    #[cfg(test)]
    fn cached_ids(&self) -> Vec<Uuid> {
        let mut ids = self.rows.keys().copied().collect::<Vec<_>>();
        ids.sort();
        ids
    }

    pub fn for_each_visible_line(
        &self,
        from: usize,
        to: usize,
        mut f: impl FnMut(usize, &Line<'static>),
    ) {
        let from = from.min(self.total_lines);
        let to = to.min(self.total_lines);
        if from >= to {
            return;
        }
        let blank = blank_line(self.width);
        let start_idx = self
            .ordered
            .partition_point(|(_, range, _)| range.end <= from);
        for (_, range, rendered) in &self.ordered[start_idx..] {
            if range.start >= to {
                break;
            }
            let row_from = from.max(range.start);
            let row_to = to.min(range.end);
            for line_idx in row_from..row_to {
                let offset = line_idx - range.start;
                let line = rendered.lines.get(offset).unwrap_or(&blank);
                f(line_idx - from, line);
            }
        }
    }

    #[cfg(test)]
    pub fn render_lines(&self, from: usize, to: usize) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        self.for_each_visible_line(from, to, |_, line| out.push(line.clone()));
        out
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn resolve_top(&self, top_row: Uuid, lines_from_top: usize) -> Option<usize> {
        let (_, range, _) = self.ordered.iter().find(|(id, _, _)| *id == top_row)?;
        Some(range.start + lines_from_top.min(range.len().saturating_sub(1)))
    }

    pub fn visible_rows(&self, top_line: usize, bottom_line: usize) -> Vec<Uuid> {
        self.ordered
            .iter()
            .filter(|(_, range, _)| range.start < bottom_line && range.end > top_line)
            .map(|(id, _, _)| *id)
            .collect()
    }

    pub fn row_range(&self, row: Uuid) -> Option<&std::ops::Range<usize>> {
        self.ordered
            .iter()
            .find(|(id, _, _)| *id == row)
            .map(|(_, r, _)| r)
    }
}

/// One record's version: what a re-render would change. A record changes
/// only while it is written and as it ends; past that, only a call's answer,
/// its start or its output growing changes the picture, and so does the
/// record ceasing to be the last one.
fn record_version(record: &prompts::Model, answers: &Answers, last: bool, waiting: bool) -> u64 {
    let tools = match &record.prompt {
        Prompt::Provider(ride_ai::Prompt {
            role: Role::Assistant,
            content,
        }) => answer_version(
            content,
            answers,
            last,
            record.thinking_started_at.map(|started| {
                (
                    started,
                    record.thinking_ended_at,
                    record.state == State::Writing,
                )
            }),
        ),
        _ => 0,
    };
    // The view marks an ask call pending while the live state says the run
    // waits on it, so the last row's version carries that: a cached picture
    // would otherwise outlive the question it draws.
    hash_version(&(tools, record.state, last, last && waiting))
}

fn answer_version(
    content: &[ContentBlock],
    answers: &Answers,
    last: bool,
    thinking: Option<(
        chrono::DateTime<chrono::Utc>,
        Option<chrono::DateTime<chrono::Utc>>,
        bool,
    )>,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // A clock still running — a thought of a record still being written, a
    // call not yet answered — reads the moment of each frame, so its bucket
    // keeps the cached row honest about the time it shows. A record the run
    // has left shows no clock, and its version holds still.
    let clock = clock_bucket();
    if let Some((_, ended, writing)) = thinking
        && ended.is_none()
        && writing
        && matches!(content.last(), Some(ContentBlock::Thinking(_)))
    {
        clock.hash(&mut h);
    }
    for block in content {
        // What a block says is part of what a row draws, and a block only ever
        // grows: a length that changed is a block that moved, for the cost of
        // a number rather than the cost of the whole text.
        match block {
            ContentBlock::Text { text } => text.len().hash(&mut h),
            ContentBlock::Thinking(thinking) => {
                thinking.text.len().hash(&mut h);
                thinking.signature.hash(&mut h);
            }
            _ => {}
        }
        if let ContentBlock::ToolCall(ToolCall { id, .. }) = block {
            let answered = answers.contains_key(id.as_str());
            let failed = answers
                .get(id.as_str())
                .is_some_and(|result| result.is_error);
            // A call still running is one whose result has not answered yet:
            // its own record says when it began, and what it printed is that
            // record's content, which a row reads whether it answered or not.
            // Only the last row ticks a running clock.
            let result = answers.get(id.as_str());
            let running =
                last && (!answered || result.is_some_and(|result| result.ended_at.is_none()));
            (
                answered,
                failed,
                result.map(|result| {
                    result
                        .content
                        .iter()
                        .map(|b| match b {
                            ContentBlock::Text { text } => text.len(),
                            _ => 1,
                        })
                        .sum::<usize>()
                }),
                result.and_then(|result| result.started_at),
                running.then_some(clock),
            )
                .hash(&mut h);
        }
    }
    h.finish()
}

/// The frame the clock sits in: one spinner interval wide, the cadence the
/// busy list is already laid out at.
fn clock_bucket() -> i64 {
    chrono::Utc::now().timestamp_millis() / crate::loader::SPINNER_INTERVAL.as_millis() as i64
}

fn hash_version<T: std::hash::Hash>(value: &T) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

fn version_of_help(help: &HelpCard) -> u64 {
    hash_version(help)
}

fn version_of_mcp(mcp: &mcp_card::McpCard) -> u64 {
    hash_version(mcp)
}

/// Which of a row's blocks are unfolded, as this list decided them.
///
/// The document holds every thought whole and says nothing about which are on
/// show: a fold is the reader's, and where it is kept is the side that draws
/// it. This is that side.
pub struct Folds {
    pub thinking: HashMap<(Uuid, usize), bool>,
    pub tool: HashMap<(Uuid, usize), bool>,
}

impl Folds {
    /// Whether the block at `id`/`block` is unfolded: a block nobody turned
    /// over is folded, and each one is turned on its own.
    fn is_open(&self, id: Uuid, block: usize, thinking: bool) -> bool {
        let overrides = if thinking { &self.thinking } else { &self.tool };
        overrides.get(&(id, block)).copied().unwrap_or(false)
    }
}

/// One row's lines, as the view model shapes it: its text, its thinking, a
/// card for each tool call, its questions and its notices.
fn row_lines(
    row: &ChatRow,
    width: usize,
    is_story: bool,
    user_text: Option<&str>,
    folds: &Folds,
) -> RenderedRow {
    match row.role.as_str() {
        "compaction" => {
            let text = row
                .parts
                .iter()
                .filter_map(|part| part.text.as_deref())
                .collect::<Vec<_>>()
                .join("\n");
            compact_summary::lines(&text, width, !row.live && !row.cut).into()
        }
        "notice" => {
            let part = row.parts.first();
            let text = match part.and_then(|part| part.notice.as_deref()) {
                Some("interrupted") => "interrupted".to_string(),
                _ => part
                    .and_then(|part| part.text.as_deref())
                    .unwrap_or_default()
                    .to_string(),
            };
            notice_lines(&text, width)
        }
        "control" => row
            .parts
            .first()
            .and_then(|part| part.action.as_deref())
            .map_or_else(RenderedRow::default, |action| {
                control::lines_of(action, width).into()
            }),
        "report" => {
            let text = row
                .parts
                .iter()
                .filter_map(|part| part.text.as_deref())
                .collect::<Vec<_>>()
                .join("\n");
            let label = row
                .sender
                .as_ref()
                .map(|sender| sender.label.as_str())
                .unwrap_or_default();
            notice_lines(&format!("{label} reported new progress: {text}"), width)
        }
        "user" => {
            let body = user_text.unwrap_or_default();
            let chrome = if is_story {
                None
            } else {
                row.sender.as_ref().map(user_prompt::info_chrome_label)
            };
            let mut lines = user_prompt::lines(body.trim(), chrome, width);
            for _ in &row.images {
                lines.push(Line::from(Span::styled(
                    " ".repeat(CONTENT_PAD) + "[image]",
                    Style::new().fg(crate::theme::MUTED_FG).bg(BG),
                )));
            }
            lines.into()
        }
        _ => answer_lines(row, width, is_story, folds),
    }
}

/// An answer, written or being written: its parts, separated by a blank line.
fn answer_lines(row: &ChatRow, width: usize, is_story: bool, folds: &Folds) -> RenderedRow {
    let mut out_lines = Vec::new();
    let mut thinking_headers = Vec::new();
    let mut tool_headers = Vec::new();
    let mut first = true;
    for part in &row.parts {
        let lines: Vec<Line<'static>> = match part.kind.as_str() {
            "markdown" => markdown_lines(part, width, is_story),
            "say" => say_lines(part, row.live, width),
            "thinking" => {
                let opened = folds.is_open(
                    Uuid::parse_str(&row.id).unwrap_or_default(),
                    part.block.unwrap_or(0) as usize,
                    true,
                );
                crate::chat::thinking_block::lines(part, width, opened, row.live)
            }
            "tool" => tool_lines(part, width, row, folds),
            "ask" => ask_lines(part, width),
            "image" => vec![Line::from(Span::styled(
                " ".repeat(CONTENT_PAD) + "[image]",
                Style::new().fg(crate::theme::MUTED_FG).bg(BG),
            ))],
            "file" => vec![Line::from(Span::styled(
                " ".repeat(CONTENT_PAD) + &file_placeholder(part),
                Style::new().fg(crate::theme::MUTED_FG).bg(BG),
            ))],
            "video" => vec![Line::from(Span::styled(
                " ".repeat(CONTENT_PAD) + "▶ video",
                Style::new().fg(crate::theme::MUTED_FG).bg(BG),
            ))],
            _ => Vec::new(),
        };
        if lines.is_empty() {
            continue;
        }
        if !first {
            out_lines.push(blank_line(width));
        }
        first = false;
        if part.kind == "thinking" {
            thinking_headers.push((out_lines.len(), part.block.unwrap_or_default() as usize));
        }
        if part.kind == "tool" {
            tool_headers.push((out_lines.len(), part.block.unwrap_or_default() as usize));
        }
        out_lines.extend(lines);
    }
    RenderedRow {
        lines: out_lines.into(),
        thinking_headers: thinking_headers.into(),
        tool_headers: tool_headers.into(),
    }
}

fn markdown_lines(part: &ChatPart, width: usize, is_story: bool) -> Vec<Line<'static>> {
    let text = part.text.as_deref().unwrap_or_default();
    let mut lines = if is_story {
        let theme = crate::theme::MarkdownTheme {
            text_fg: crate::theme::MUTED_FG,
            ..crate::theme::MD_NORMAL
        };
        crate::markdown::render_lines_styled(text, width, theme)
    } else {
        crate::markdown::render_lines(text, width)
    };
    lines.retain(|line| !line.spans.is_empty());
    if lines.is_empty() {
        lines.push(Line::from(""));
    }
    lines
}

/// A speech: its name, then its body; the cursor stays while it is written.
fn say_lines(part: &ChatPart, live: bool, width: usize) -> Vec<Line<'static>> {
    let name = part.name.as_deref().unwrap_or_default();
    let body = part.text.as_deref().unwrap_or_default();
    crate::chat::character_dialogue::say_lines(name, body, live && part.streaming, width)
}

/// A tool call, as the view shaped it: what it was, what it said, and what
/// came back — a header that folds, and the account behind it.
fn tool_lines(part: &ChatPart, width: usize, row: &ChatRow, folds: &Folds) -> Vec<Line<'static>> {
    let open = folds.is_open(
        Uuid::parse_str(&row.id).unwrap_or_default(),
        part.block.unwrap_or(0) as usize,
        false,
    );
    ToolView::from(part).lines(width, open)
}

/// A call's questions where the call stands. The one the run waits on is
/// owned by the panel that answers it, so nothing is drawn here; a settled
/// call keeps its questions with the answers they got — or the mark of going
/// without them — and one still running keeps its options, the asking not
/// yet come or already gone from the live state's sight.
fn ask_lines(part: &ChatPart, width: usize) -> Vec<Line<'static>> {
    if part.pending {
        return Vec::new();
    }
    let body = Style::new()
        .fg(crate::theme::TOOL_FG)
        .bg(crate::theme::TOOL_OK_BG);
    let muted = Style::new()
        .fg(crate::theme::MUTED_FG)
        .bg(crate::theme::TOOL_OK_BG);
    let chosen = Style::new()
        .fg(crate::theme::TEXT_FG)
        .bg(crate::theme::TOOL_OK_BG);
    let inner = width.saturating_sub(CONTENT_PAD).max(1);
    let mut out = Vec::new();
    for (at, question) in part.questions.iter().flatten().enumerate() {
        if at > 0 {
            out.push(Line::from(Span::styled(" ".repeat(width.max(1)), body)));
        }
        out.extend(
            wrapped(&question.question, inner, body, 0)
                .into_iter()
                .map(|line| padded(line, body)),
        );
        let given: Vec<&str> = part
            .answers
            .iter()
            .flatten()
            .filter(|row| row.index == at)
            .flat_map(|row| row.answers.iter().map(String::as_str))
            .collect();
        if part.outcome.is_none() {
            // The call has not come back: its options are all there is to
            // say, exactly as they were asked.
            for option in &question.options {
                out.extend(
                    wrapped(&format!("· {}", option.label), inner, body, 0)
                        .into_iter()
                        .map(|line| padded(line, body)),
                );
            }
        } else if given.is_empty() {
            let mark = if part.outcome.as_deref() == Some("cancelled") {
                "✗ cancelled"
            } else {
                "· skipped"
            };
            out.extend(
                wrapped(mark, inner, muted, 0)
                    .into_iter()
                    .map(|line| padded(line, muted)),
            );
        } else {
            for answer in given {
                out.extend(
                    wrapped(&format!("✓ {answer}"), inner, chosen, 0)
                        .into_iter()
                        .map(|line| padded(line, chosen)),
                );
                // A picked answer points somewhere; a written one has no
                // direction to show.
                if let Some(option) = question
                    .options
                    .iter()
                    .find(|option| option.label == answer)
                    && !option.description.is_empty()
                {
                    out.extend(
                        wrapped(&option.description, inner.saturating_sub(2), muted, 0)
                            .into_iter()
                            .map(|line| padded(line, muted)),
                    );
                }
            }
        }
    }
    out
}

/// One line moved in by the card's left padding.
fn padded(line: Line<'static>, style: Style) -> Line<'static> {
    let mut spans = vec![Span::styled(" ".repeat(CONTENT_PAD), style)];
    spans.extend(line.spans);
    Line::from(spans)
}

fn notice_lines(text: &str, width: usize) -> RenderedRow {
    let style = Style::new().fg(ERROR_FG).bg(BG);
    wrapped(text, width.saturating_sub(CONTENT_PAD).max(1), style, 0)
        .into_iter()
        .map(|l| {
            let mut spans = vec![Span::styled(" ".repeat(CONTENT_PAD), style)];
            spans.extend(l.spans);
            Line::from(spans)
        })
        .collect::<Vec<_>>()
        .into()
}

#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;
    use chrono::{DateTime, Utc};
    use ride_runtime::store::model::prompts;

    /// A stable test id: uuid order follows the number.
    pub fn uid(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    pub fn record(n: u128, prompt: Prompt) -> prompts::Model {
        prompts::Model {
            id: uid(n),
            parent_id: None,
            created_at: DateTime::<Utc>::from_timestamp_millis(0).unwrap(),
            sender: None,
            prompt,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: Default::default(),
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    pub fn text(text: &str) -> Vec<ContentBlock> {
        vec![ContentBlock::Text { text: text.into() }]
    }

    pub fn user(n: u128, said: &str) -> prompts::Model {
        record(n, provider(Role::User, text(said)))
    }

    pub fn assistant(n: u128, content: Vec<ContentBlock>) -> prompts::Model {
        record(n, provider(Role::Assistant, content))
    }

    pub fn provider(role: Role, content: Vec<ContentBlock>) -> Prompt {
        Prompt::Provider(ride_ai::Prompt { role, content })
    }

    /// `record`, still being written.
    pub fn writing(mut record: prompts::Model) -> prompts::Model {
        record.state = State::Writing;
        record
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use ride_ai::ToolCall;
    use ride_runtime::store::model::prompts;
    use ride_runtime::{Notice, Sender, SenderInfo};

    /// The id of the answer being written.
    const WRITING: u128 = 99;

    fn history(records: &[prompts::Model], answer: &str) -> Replica {
        if answer.is_empty() {
            return ride_daemon::prompts::history_of(records);
        }
        let writing = with_answer(assistant(WRITING, vec![]), answer);
        history_with(records, &writing)
    }

    /// The history of `records` with `writing` as the answer being written:
    /// the record is in the document as it starts, and its draft is what
    /// streams into it.
    fn history_with(records: &[prompts::Model], writing: &prompts::Model) -> Replica {
        let mut all = records.to_vec();
        all.push(writing.clone());
        ride_daemon::prompts::history_of(&all)
    }

    /// The answer being written, with `answer` its words so far.
    fn with_answer(mut record: prompts::Model, answer: &str) -> prompts::Model {
        if let Prompt::Provider(prompt) = &mut record.prompt {
            prompt.content.push(ContentBlock::Text {
                text: answer.into(),
            });
        }
        record
    }

    fn build(records: &[prompts::Model], answer: &str) -> HistoryList {
        let mut buf = HistoryList::default();
        buf.rebuild(
            &Rows {
                replica: Some(&history(records, answer)),
                help: None,
                mcp: None,
            },
            80,
        );
        buf
    }

    fn all_text(buf: &HistoryList) -> String {
        buf.render_lines(0, buf.total_lines())
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect()
    }

    #[test]
    fn rebuild_produces_flat_lines_and_spans() {
        let buf = build(&[user(1, "hello"), assistant(2, text("world"))], "");
        assert_eq!(buf.row_ids(), vec![uid(1), uid(2)]);
        assert_eq!(buf.ordered[0].1.end, buf.ordered[1].1.start);
    }

    #[test]
    fn a_prompt_with_a_sender_paints_the_chrome_row() {
        let mut prompt = user(1, "hello");
        prompt.sender = Some(SenderInfo::now(Sender::Client {
            connect_id: "771dd5c9".into(),
        }));
        let buf = build(&[prompt], "");
        assert!(all_text(&buf).contains("771dd5c9"));
    }

    #[test]
    fn the_answer_being_written_follows_the_history() {
        let buf = build(&[user(1, "hi")], "partial");
        assert_eq!(buf.row_ids(), vec![uid(1), uid(WRITING)]);
        assert!(all_text(&buf).contains("partial"));
    }

    #[test]
    fn tool_call_joins_its_result_row() {
        let call = assistant(
            1,
            vec![ContentBlock::ToolCall(ToolCall {
                id: "toolu_1".into(),
                name: "bash".into(),
                input: serde_json::json!({ "command": "echo hi" }),
            })],
        );
        let outcome = ride_daemon::tools::BashOutcome {
            exit_code: 0,
            stdout: "hi\n".into(),
            stderr: String::new(),
            cut: false,
        };
        let result = record(
            2,
            provider(
                Role::ToolResult,
                vec![ContentBlock::ToolResult(ToolResult {
                    tool_use_id: "toolu_1".into(),
                    name: "bash".into(),
                    content: text(&serde_json::to_string(&outcome).unwrap()),
                    is_error: false,
                    ..Default::default()
                })],
            ),
        );
        let buf = build(&[call, result], "");
        assert_eq!(
            buf.row_ids(),
            vec![uid(1)],
            "the result renders in the card"
        );
        let text = all_text(&buf);
        assert!(text.contains("echo hi"), "tool title renders: {text}");
    }

    /// A result record that has not answered is drawn inside its call's card,
    /// like one that has: a screen walking the places finds one row, not two.
    #[test]
    fn a_result_that_has_not_answered_is_still_its_call_card() {
        let call = assistant(
            1,
            vec![ContentBlock::ToolCall(ToolCall {
                id: "toolu_1".into(),
                name: "bash".into(),
                input: serde_json::json!({ "command": "echo hi" }),
            })],
        );
        let mut result = record(
            2,
            provider(
                Role::ToolResult,
                vec![ContentBlock::ToolResult(ToolResult {
                    tool_use_id: "toolu_1".into(),
                    name: "bash".into(),
                    content: text("printed so far"),
                    is_error: false,
                    ..Default::default()
                })],
            ),
        );
        result.state = State::Writing;
        let buf = build(&[call, result], "");
        assert_eq!(
            buf.row_ids(),
            vec![uid(1)],
            "a running call is drawn once, in its own card"
        );
    }

    #[test]
    fn a_tool_card_folds_to_its_header_and_opens_on_its_own() {
        let call = assistant(
            1,
            vec![ContentBlock::ToolCall(ToolCall {
                id: "toolu_1".into(),
                name: "bash".into(),
                input: serde_json::json!({ "command": "echo hi" }),
            })],
        );
        let outcome = ride_daemon::tools::BashOutcome {
            exit_code: 0,
            stdout: "hi\n".into(),
            stderr: String::new(),
            cut: false,
        };
        let result = record(
            2,
            provider(
                Role::ToolResult,
                vec![ContentBlock::ToolResult(ToolResult {
                    tool_use_id: "toolu_1".into(),
                    name: "bash".into(),
                    content: text(&serde_json::to_string(&outcome).unwrap()),
                    is_error: false,
                    ..Default::default()
                })],
            ),
        );
        let records = [call, result];
        let history = history(&records, "");
        let rows = Rows {
            replica: Some(&history),
            help: None,
            mcp: None,
        };
        let mut buf = build(&records, "");
        let folded = all_text(&buf);
        assert!(folded.contains("echo hi"), "the header keeps the command");
        assert!(
            !folded.contains("tool:bash"),
            "the answer stays folded: {folded}"
        );

        let header = buf.tool_headers[0].0;
        assert!(buf.toggle_tool_at(header));
        buf.rebuild(&rows, 80);
        let opened = all_text(&buf);
        assert!(
            opened.contains("tool:bash"),
            "the info line opens: {opened}"
        );
        assert!(opened.contains("hi"), "the answer opens: {opened}");

        // The same card's header folds it back, and a rebuild keeps the fold:
        // a fold is each card's own, and nothing folds them together.
        let header = buf.tool_headers[0].0;
        assert!(buf.toggle_tool_at(header));
        buf.rebuild(&rows, 80);
        assert!(
            !all_text(&buf).contains("tool:bash"),
            "the card folds by its own header"
        );
    }

    #[test]
    fn notices_render() {
        let failed = record(
            1,
            Prompt::Notice(Notice::Failed {
                message: "provider down".into(),
            }),
        );
        let buf = build(&[failed], "");
        assert!(all_text(&buf).contains("provider down"));
    }

    #[test]
    fn a_streaming_answer_rerenders_every_rebuild() {
        let records = vec![user(1, "hi")];
        let mut history = history(&records, "hel");
        let mut buf = HistoryList::default();
        buf.rebuild(
            &Rows {
                replica: Some(&history),
                help: None,
                mcp: None,
            },
            80,
        );
        let first = buf.total_lines();

        // What streams in is the record's content, so the record the document
        // holds is what it is written over.
        let grown = with_answer(
            assistant(WRITING, vec![]),
            "hello more text that wraps across the eighty column viewport width for sure yes it does",
        );
        history = history_with(&records, &grown);
        buf.rebuild(
            &Rows {
                replica: Some(&history),
                help: None,
                mcp: None,
            },
            80,
        );
        assert!(
            buf.total_lines() > first,
            "the streamed answer must grow the buffer, not replay the first frame"
        );
    }

    #[test]
    fn cache_survives_rebuild_with_same_width() {
        let records = [user(1, "hello"), assistant(2, text("world"))];
        let mut buf = build(&records, "");
        let before = buf.cached_ids();
        buf.rebuild(
            &Rows {
                replica: Some(&history(&records, "")),
                help: None,
                mcp: None,
            },
            80,
        );
        assert_eq!(buf.cached_ids(), before, "a no-change rebuild must hit");
    }

    fn thinking(text: &str) -> ContentBlock {
        ContentBlock::Thinking(ride_ai::Thinking {
            text: text.into(),
            signature: None,
        })
    }

    #[test]
    fn a_thought_a_ended_run_left_open_keeps_a_still_version() {
        let thought = |state: State, ended: Option<chrono::DateTime<chrono::Utc>>| {
            let mut record = assistant(2, vec![thinking("left open")]);
            record.thinking_started_at = Some("2026-10-25T02:00:00Z".parse().unwrap());
            record.thinking_ended_at = ended;
            record.state = state;
            record
        };
        let version =
            |record: &prompts::Model| record_version(record, &HashMap::new(), true, false);
        // A record the run has left reads no clock, whether it kept when its
        // thought gave way or not: both versions hold still, and equal.
        assert_eq!(
            version(&thought(State::Cut, None)),
            version(&thought(
                State::Cut,
                Some("2026-10-25T02:00:04Z".parse().unwrap())
            )),
        );
        // A record still being written reads the moment: its version differs
        // from the one that has stopped.
        assert_ne!(
            version(&thought(State::Writing, None)),
            version(&thought(State::Cut, None)),
        );
    }

    #[test]
    fn thinking_toggles_independently_across_cached_rebuilds_and_resize() {
        let records = [assistant(
            1,
            vec![thinking("first thought"), thinking("second thought")],
        )];
        let history = history(&records, "");
        let rows = Rows {
            replica: Some(&history),
            help: None,
            mcp: None,
        };
        let mut buf = build(&records, "");
        assert!(all_text(&buf).contains("THINKING"));
        assert!(!all_text(&buf).contains("first thought"));
        assert!(!all_text(&buf).contains("second thought"));
        assert!(!buf.toggle_thinking_at(1), "the gap is not a header");
        assert!(buf.toggle_thinking_at(0));
        buf.rebuild(&rows, 80);
        assert!(all_text(&buf).contains("first thought"));
        assert!(!all_text(&buf).contains("second thought"));

        buf.rebuild(&rows, 80);
        buf.rebuild(&rows, 40);
        assert!(all_text(&buf).contains("first thought"));
        assert!(!all_text(&buf).contains("second thought"));

        let second = buf
            .thinking_headers
            .iter()
            .find(|(_, _, block)| *block == 1)
            .unwrap()
            .0;
        assert!(buf.toggle_thinking_at(second));
        buf.rebuild(&rows, 40);
        assert!(all_text(&buf).contains("second thought"));
        // The first stayed as it was: one block turning over says nothing of
        // the other, which is the whole of what a fold being each block's own
        // means.
        assert!(all_text(&buf).contains("first thought"));

        // Each closes by its own header, and only itself.
        let first = buf
            .thinking_headers
            .iter()
            .find(|(_, _, block)| *block == 0)
            .unwrap()
            .0;
        assert!(buf.toggle_thinking_at(first));
        buf.rebuild(&rows, 40);
        assert!(!all_text(&buf).contains("first thought"));
        assert!(all_text(&buf).contains("second thought"));
        let second = buf
            .thinking_headers
            .iter()
            .find(|(_, _, block)| *block == 1)
            .unwrap()
            .0;
        assert!(buf.toggle_thinking_at(second));
        buf.rebuild(&rows, 40);
        assert!(!all_text(&buf).contains("second thought"));
    }

    #[test]
    fn streaming_and_completion_keep_the_chosen_thinking_state() {
        let mut history = history(&[writing(assistant(1, vec![thinking("initial")]))], "");
        let mut buf = HistoryList::default();
        let rebuild = |buf: &mut HistoryList, history: &Replica| {
            buf.rebuild(
                &Rows {
                    replica: Some(history),
                    help: None,
                    mcp: None,
                },
                80,
            );
        };
        rebuild(&mut buf, &history);
        assert!(buf.toggle_thinking_at(0));
        rebuild(&mut buf, &history);
        // The answer joins the document as it starts, and what streams into
        // it is what the row draws while the draft says it is being written.
        let streamed = assistant(1, vec![thinking("initial continuation")]);
        history = history_with(&[], &streamed);
        rebuild(&mut buf, &history);
        assert!(all_text(&buf).contains("initial continuation"));
        assert!(buf.toggle_thinking_at(0));
        rebuild(&mut buf, &history);
        history = ride_daemon::prompts::history_of(&[assistant(
            1,
            vec![thinking("initial continuation")],
        )]);
        rebuild(&mut buf, &history);
        assert!(!all_text(&buf).contains("initial"));
        assert!(buf.toggle_thinking_at(0));
        rebuild(&mut buf, &history);
        assert!(all_text(&buf).contains("initial continuation"));
    }

    #[test]
    fn story_mode_drops_sender_chrome_and_invalidates_cached_agent_rows() {
        let mut prompt = user(1, "hello");
        prompt.sender = Some(SenderInfo::now(Sender::Client {
            connect_id: "sender123".into(),
        }));
        let records = [prompt, assistant(2, text("<say name='Sophy'>Hi</say>"))];
        let mut buf = build(&records, "");
        assert!(all_text(&buf).contains("sender123"));
        let history = history(&records, "");
        let rows = Rows {
            replica: Some(&history),
            help: None,
            mcp: None,
        };
        buf.set_story(true);
        buf.rebuild(&rows, 80);
        assert!(!all_text(&buf).contains("sender123"));
        assert!(all_text(&buf).contains("Sophy") && all_text(&buf).contains("Hi"));
        buf.set_story(false);
        buf.rebuild(&rows, 80);
        assert!(all_text(&buf).contains("sender123"));
    }

    #[test]
    fn rebuilding_a_long_conversation_while_streaming_stays_under_frame_budget() {
        let mut records = Vec::with_capacity(500);
        for i in 1..=500u128 {
            if i % 2 == 1 {
                records.push(user(
                    i,
                    "please analyze this module and explain how it works",
                ));
            } else {
                records.push(assistant(
                    i,
                    vec![
                        thinking("checking the structure and dependencies of the crate"),
                        ContentBlock::Text {
                            text: "Here is the detailed analysis:\n\n- First item\n- Second item\n\n```rust\nfn example() {}\n```"
                                .into(),
                        },
                    ],
                ));
            }
        }
        let mut stream_text = String::from("Streaming the final answer");
        records.push(writing(assistant(
            501,
            vec![ContentBlock::Text {
                text: stream_text.clone(),
            }],
        )));
        let replica = ride_daemon::prompts::history_of(&records);
        let mut buf = HistoryList::default();
        buf.rebuild(
            &Rows {
                replica: Some(&replica),
                help: None,
                mcp: None,
            },
            80,
        );

        // Simulate 20 streamed tokens on the same Loro document.
        let start = std::time::Instant::now();
        for n in 0..20 {
            stream_text.push_str(&format!(" token_{n}"));
            let mut updated = assistant(
                501,
                vec![ContentBlock::Text {
                    text: stream_text.clone(),
                }],
            );
            updated.state = State::Writing;
            buf.decoded.pop();
            buf.rebuild(
                &Rows {
                    replica: Some(&replica),
                    help: None,
                    mcp: None,
                },
                80,
            );
        }
        let each = start.elapsed() / 20;
        assert!(
            each < std::time::Duration::from_millis(5),
            "each streaming rebuild over 500 rows took {each:?}"
        );
    }
}

/// What a file part reads as before a client opens it: its name and, when it
/// knows them, its bytes. The file itself waits for a client that downloads.
fn file_placeholder(part: &ChatPart) -> String {
    let name = part.name.as_deref().unwrap_or_default();
    match part.size {
        Some(bytes) => format!("[附件] {name} ({})", human_bytes(bytes)),
        None => format!("[附件] {name}"),
    }
}

/// How many bytes a file holds, as a person reads them.
fn human_bytes(bytes: u64) -> String {
    let mut size = bytes as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if size < 1024.0 || unit == "TB" {
            return if unit == "B" || size < 10.0 {
                format!("{size:.0} {unit}")
            } else {
                format!("{size:.1} {unit}")
            };
        }
        size /= 1024.0;
    }
    unreachable!()
}
