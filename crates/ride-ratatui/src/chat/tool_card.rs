use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_daemon::view::ChatPart;

use crate::text::{CONTENT_PAD, format_elapsed, format_timeout_ms, tildify, wrap_chunks};
use crate::theme::*;

/// How many lines of an answer an opened call shows, and how many a
/// collapsed running one trails under its header.
const TOOL_PREVIEW_LINES: usize = 16;
const TOOL_TAIL_LINES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolBlockState {
    #[default]
    Running,
    Ok,
    Err,
    /// The turn ended without an answer.
    Unfinished,
}

/// A tool card's whole world, as the view shaped it: what the call was, what
/// it said, and what came back. Nothing here reads a tool's own arguments to
/// guess at it.
pub struct ToolView<'a> {
    pub name: &'a str,
    pub category: Option<&'a str>,
    pub verb: Option<&'a str>,
    pub tag: Option<&'a str>,
    pub target: Option<&'a str>,
    pub location: Option<&'a str>,
    pub detail: Option<&'a str>,
    pub arguments: Option<&'a str>,
    pub output: Option<&'a str>,
    pub stderr: Option<&'a str>,
    pub exit_code: Option<i32>,
    pub cut: bool,
    pub reference_images: u32,
    pub connection: Option<&'a str>,
    pub budget_ms: Option<u64>,
    pub elapsed_ms: Option<i64>,
    pub running: bool,
    pub unfinished: bool,
    pub failed: bool,
    pub open: bool,
}

impl<'a> From<&'a ChatPart> for ToolView<'a> {
    fn from(part: &'a ChatPart) -> Self {
        Self {
            name: part.name.as_deref().unwrap_or_default(),
            category: part.category.as_deref(),
            verb: part.verb.as_deref(),
            tag: part.tag.as_deref(),
            target: part.target.as_deref(),
            location: part.location.as_deref(),
            detail: part.detail.as_deref(),
            arguments: part.arguments.as_deref(),
            output: part.output.as_deref(),
            stderr: part.stderr.as_deref(),
            exit_code: part.exit_code,
            cut: part.cut,
            reference_images: part.reference_images,
            connection: part.connection.as_deref(),
            budget_ms: part.budget_ms,
            elapsed_ms: part.elapsed_ms,
            running: part.running,
            unfinished: part.unfinished,
            failed: part.failed,
            open: part.open,
        }
    }
}

impl ToolView<'_> {
    pub fn state(&self) -> ToolBlockState {
        if self.failed {
            ToolBlockState::Err
        } else if self.unfinished {
            ToolBlockState::Unfinished
        } else if self.running {
            ToolBlockState::Running
        } else {
            ToolBlockState::Ok
        }
    }

    pub fn budget_label(&self) -> Option<String> {
        self.budget_ms.map(format_timeout_ms)
    }

    /// The card's one-line account of the call, on its header: the verb the
    /// view names it by — an MCP call by its server — and the line that says
    /// what it concerned.
    fn headline(&self) -> String {
        if self.category == Some("mcp") {
            format!("mcp:{}", self.name.trim_start_matches("mcp_"))
        } else {
            match self.verb {
                Some(verb) => verb.to_string(),
                None if !self.name.is_empty() => self.name.to_string(),
                None => "tool".to_string(),
            }
        }
    }

    /// The header row: the arrow a disclosure turns on, the call's headline,
    /// its target, and how it stands — its time, its exit, its want of an
    /// answer.
    fn header_line(&self, width: usize) -> Line<'static> {
        let state = self.state();
        let lead = if self.running {
            crate::loader::frame_now().to_string()
        } else if self.open {
            "▾".to_string()
        } else {
            "▸".to_string()
        };
        let head = Style::new()
            .fg(if state == ToolBlockState::Err {
                ERROR_FG
            } else {
                TOOL_HEAD_FG
            })
            .bg(BG)
            .bold();
        let body = Style::new().fg(TOOL_FG).bg(BG);
        let warn = Style::new().fg(TOOL_WARN_FG).bg(BG);
        let mut spans = vec![
            Span::styled(" ".repeat(CONTENT_PAD), body),
            Span::styled(lead, body),
            Span::styled(" ", body),
            Span::styled(self.headline(), head),
        ];
        if let Some(target) = self.target.filter(|text| !text.is_empty()) {
            let shown = if self.verb == Some("run") {
                target.to_string()
            } else if matches!(self.verb, Some("read") | Some("write") | Some("edit")) {
                tildify(target)
            } else {
                target.to_string()
            };
            spans.push(Span::styled(" ", body));
            spans.push(Span::styled(
                wrap_chunks(&shown, width.saturating_sub(CONTENT_PAD + 2).max(4))
                    .into_iter()
                    .next()
                    .unwrap_or_default(),
                body,
            ));
        }
        let mut tail = String::new();
        if let Some(ms) = self.elapsed_ms.filter(|ms| *ms > 0) {
            tail.push_str(&format_elapsed(ms));
        }
        if self.failed {
            let ending = match self.exit_code {
                Some(code) => format!("exit {code}"),
                None => "failed".to_string(),
            };
            tail.push_str(&format!(" ✗ {ending}"));
        } else if self.unfinished {
            tail.push_str(" · unfinished");
        }
        if self.reference_images > 0 {
            tail.push_str(&format!(" · {} images", self.reference_images));
        }
        if !tail.is_empty() {
            let style = if self.failed { warn } else { body };
            spans.push(Span::styled(format!(" ·{tail}"), style));
        }
        Line::from(spans)
    }

    pub fn lines(&self, width: usize, open: bool) -> Vec<Line<'static>> {
        let width = width.max(1);
        let mut out = vec![self.header_line(width)];
        // A running call keeps what it last printed under its header, the
        // way it always did — collapsed or not, the reader watches it work.
        // Opened, the same lines are the whole answer's head, so only a
        // collapsed running call trails them.
        if !open && self.running {
            let stdout = self.output.unwrap_or_default().trim_end();
            let stderr = self.stderr.unwrap_or_default().trim_end();
            for text in [stdout, stderr] {
                if !text.is_empty() {
                    out.extend(tail_lines(text, width));
                }
            }
        }
        if open {
            let mut info = format!("tool:{}", self.name);
            if let Some(connection) = self.connection {
                info.push_str(&format!(" on {connection}"));
            }
            if let Some(b) = self.budget_label() {
                info.push_str(&format!(" · {b}"));
            }
            let accent = Style::new().fg(RIDE_ORANGE).bg(BG);
            out.push(wrapped_info(&info, width, accent));
            out.extend(title_lines(self, width));
            out.extend(answer_lines(self, width));
        }
        out
    }
}

fn wrapped_info(text: &str, width: usize, style: Style) -> Line<'static> {
    let first = wrap_chunks(text, width)
        .into_iter()
        .next()
        .unwrap_or_default();
    Line::from(Span::styled(first, style))
}

/// The call's headline, as the view names it: a command, a path, a search, a
/// sub-agent, or what a story tool touched.
fn title_lines(call: &ToolView, width: usize) -> Vec<Line<'static>> {
    let head = Style::new().fg(TOOL_HEAD_FG).bg(BG).bold();
    let body = Style::new().fg(TOOL_FG).bg(BG);
    let padded = |text: String, style: Style| -> Vec<Line<'static>> {
        crate::text::wrapped(&text, width.saturating_sub(CONTENT_PAD).max(1), style, 0)
            .into_iter()
            .map(|l| {
                let mut spans = vec![Span::styled(" ".repeat(CONTENT_PAD), body)];
                spans.extend(l.spans);
                Line::from(spans)
            })
            .collect()
    };
    let mut out: Vec<Line<'static>> = Vec::new();
    let target = call.target.unwrap_or_default();
    let story = call.category == Some("story");
    for lines in if story {
        let title = [call.tag, call.target]
            .into_iter()
            .flatten()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        if title.is_empty() {
            Vec::new()
        } else {
            vec![padded(title, head)]
        }
    } else {
        match call.verb.unwrap_or_default() {
            "run" => vec![padded(target.to_string(), head)],
            "delegate" => {
                let mut out = vec![padded(format!("Sub-agent: {target}"), head)];
                if let Some(detail) = call.detail.filter(|p| !p.is_empty()) {
                    out.push(padded(detail.to_string(), body));
                }
                out
            }
            "read" | "write" | "edit" => vec![padded(tildify(target), head)],
            "search" => {
                let title = match call.location {
                    Some(path) => format!("{target}  in {}", tildify(path)),
                    None => target.to_string(),
                };
                vec![padded(title, head)]
            }
            _ => {
                if !target.is_empty() {
                    vec![padded(target.to_string(), head)]
                } else {
                    match call.arguments.filter(|text| !text.is_empty()) {
                        Some(arguments) => vec![padded(arguments.to_string(), body)],
                        None => Vec::new(),
                    }
                }
            }
        }
    } {
        out.extend(lines);
    }
    if call.reference_images > 0 {
        out.extend(padded(
            format!("[{} reference images]", call.reference_images),
            body,
        ));
    }
    out
}

/// While the call runs: the newest of what it has printed. Once it answered:
/// its streams, how it ended, or the text it answered with.
fn answer_lines(call: &ToolView, width: usize) -> Vec<Line<'static>> {
    let warn = Style::new().fg(TOOL_WARN_FG).bg(BG);
    let body = Style::new().fg(TOOL_FG).bg(BG);
    let err_body = Style::new().fg(TOOL_STDERR_FG).bg(BG);
    let newest = call.verb == Some("run");
    let mut out = Vec::new();
    let stdout = call.output.unwrap_or_default().trim_end();
    let stderr = call.stderr.unwrap_or_default().trim_end();
    if !stdout.is_empty() {
        out.extend(preview_lines(
            stdout,
            if call.failed { warn } else { body },
            newest,
            width,
        ));
    }
    if !stderr.is_empty() {
        out.extend(preview_lines(stderr, err_body, newest, width));
    }
    if let Some(ending) = ending(call) {
        out.push(line_of(ending, warn));
    }
    if call.unfinished {
        out.push(line_of("unfinished".to_string(), warn));
    }
    out
}

fn ending(call: &ToolView) -> Option<String> {
    if call.cut {
        return Some("cut at its budget".to_string());
    }
    match call.exit_code {
        Some(0) => None,
        Some(code) => Some(format!("exit {code}")),
        None => None,
    }
}

fn line_of(text: String, style: Style) -> Line<'static> {
    Line::from(vec![
        Span::styled(" ".repeat(CONTENT_PAD), style),
        Span::styled(text, style),
    ])
}

/// At most [`TOOL_PREVIEW_LINES`] lines of `text`: its newest when `newest`,
/// else its first, with a note of how many more there are.
fn preview_lines(text: &str, style: Style, newest: bool, width: usize) -> Vec<Line<'static>> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return Vec::new();
    }
    let more = lines.len().saturating_sub(TOOL_PREVIEW_LINES);
    let mut rows: Vec<String> = Vec::new();
    if newest {
        if more > 0 {
            rows.push(format!("… +{more} earlier"));
        }
        rows.extend(lines[more..].iter().map(|l| l.to_string()));
    } else {
        rows.extend(lines[..lines.len() - more].iter().map(|l| l.to_string()));
        if more > 0 {
            rows.push(format!("… +{more} more"));
        }
    }
    let inner = width.saturating_sub(CONTENT_PAD + 1).max(1);
    let lead = " ".repeat(CONTENT_PAD);
    let mut out = Vec::new();
    for row in rows {
        for chunk in wrap_chunks(&row, inner) {
            out.push(Line::from(Span::styled(format!("{lead}{chunk}"), style)));
        }
    }
    out
}

/// The last lines of what a running call printed, newest at the bottom: the
/// collapsed card's short tail of the work in progress.
fn tail_lines(text: &str, width: usize) -> Vec<Line<'static>> {
    let body = Style::new().fg(TOOL_FG).bg(BG);
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(TOOL_TAIL_LINES);
    let mut out = Vec::new();
    for row in &lines[from..] {
        for chunk in wrap_chunks(row, width.saturating_sub(CONTENT_PAD + 1).max(1)) {
            out.push(Line::from(Span::styled(
                format!("{}{chunk}", " ".repeat(CONTENT_PAD + 2)),
                body,
            )));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::text::Line;

    fn text_of(lines: &[Line<'_>]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn view<'a>(name: &'a str, verb: &'a str) -> ToolView<'a> {
        ToolView {
            name,
            category: None,
            verb: Some(verb),
            tag: None,
            target: None,
            location: None,
            detail: None,
            arguments: None,
            output: None,
            stderr: None,
            exit_code: None,
            cut: false,
            reference_images: 0,
            connection: None,
            budget_ms: None,
            elapsed_ms: None,
            running: false,
            unfinished: false,
            failed: false,
            open: false,
        }
    }

    #[test]
    fn the_info_line_carries_tool_connection_and_budget() {
        let mut tool = view("bash", "run");
        tool.target = Some("ls");
        tool.connection = Some("4f1c2a9e");
        tool.budget_ms = Some(10_000);
        let text = text_of(&tool.lines(100, true));
        assert!(
            text.contains("tool:bash on 4f1c2a9e · "),
            "info line: {text}"
        );
        assert!(text.contains("10s"), "info line budget: {text}");
    }

    #[test]
    fn a_server_tool_has_no_machine_clause() {
        let tool = view("connections", "list-agents");
        let text = text_of(&tool.lines(100, true));
        assert!(text.contains("tool:connections"), "info line: {text}");
        assert!(!text.contains(" on "), "no machine clause: {text}");
    }

    #[test]
    fn a_collapsed_call_keeps_one_line_with_its_verdict() {
        let mut tool = view("bash", "run");
        tool.target = Some("make");
        tool.elapsed_ms = Some(8_400);
        tool.exit_code = Some(3);
        tool.failed = true;
        tool.stderr = Some("boom");
        let lines = tool.lines(80, false);
        assert_eq!(lines.len(), 1, "collapsed is the header alone");
        let text = text_of(&lines);
        assert!(text.contains("run") && text.contains("make"), "{text}");
        assert!(text.contains("8.4s"), "{text}");
        assert!(text.contains("exit 3"), "{text}");
        assert!(!text.contains("boom"), "the answer stays folded: {text}");
    }

    #[test]
    fn an_opened_call_shows_its_answer() {
        let mut tool = view("bash", "run");
        tool.target = Some("make");
        tool.output = Some("done\n");
        tool.exit_code = Some(0);
        let text = text_of(&tool.lines(80, true));
        assert!(text.contains("done"), "{text}");
    }

    #[test]
    fn an_mcp_call_reads_as_its_server() {
        let mut tool = view("mcp_github", "mcp");
        tool.category = Some("mcp");
        let collapsed = text_of(&tool.lines(80, false));
        assert!(collapsed.contains("mcp:github"), "{collapsed}");
    }

    #[test]
    fn a_running_command_trails_what_it_printed() {
        let mut tool = view("bash", "run");
        tool.target = Some("make");
        tool.output = Some("compiling a\ncompiling b\ncompiling c\ncompiling d\n");
        tool.running = true;
        let lines = tool.lines(80, false);
        let text = text_of(&lines);
        assert!(text.contains("compiling d"), "{text}");
        assert!(!text.contains("compiling a"), "only the tail: {text}");
        assert_eq!(
            lines.len(),
            1 + TOOL_TAIL_LINES,
            "header plus the tail: {text}"
        );
    }

    #[test]
    fn a_failed_command_shows_its_exit_code() {
        let mut tool = view("bash", "run");
        tool.target = Some("false");
        tool.stderr = Some("boom");
        tool.exit_code = Some(3);
        tool.failed = true;
        let text = text_of(&tool.lines(80, true));
        assert!(text.contains("boom") && text.contains("exit 3"), "{text}");
    }

    #[test]
    fn bash_preview_keeps_the_newest_lines() {
        let mut tool = view("bash", "run");
        tool.target = Some("seq");
        let output: String = (1..=40).map(|i| format!("line {i}\n")).collect();
        tool.output = Some(&output);
        tool.exit_code = Some(0);
        let text = text_of(&tool.lines(100, true));
        assert!(text.contains("… +24 earlier"), "missing head note: {text}");
        assert!(text.contains("line 40"), "newest line missing: {text}");
        let shown = text
            .lines()
            .filter(|l| l.trim().starts_with("line "))
            .count();
        assert_eq!(shown, 16, "expected the last 16 lines, got {shown}");
    }

    #[test]
    fn an_answer_that_is_not_json_shows_as_text() {
        let mut tool = view("read", "read");
        tool.target = Some("/tmp/x");
        tool.output = Some("no such file: /tmp/x");
        tool.failed = true;
        let text = text_of(&tool.lines(80, true));
        assert!(text.contains("no such file"), "{text}");
    }

    #[test]
    fn sub_agent_title_shows_the_agent_then_the_prompt() {
        let mut tool = view("sub_agent", "delegate");
        tool.target = Some("researcher");
        tool.detail = Some("Read the docs.");
        let text = text_of(&tool.lines(60, true));
        assert!(text.contains("Sub-agent: researcher"), "{text}");
        assert!(text.contains("Read the docs."), "{text}");
    }

    #[test]
    fn an_unfinished_call_says_so() {
        let mut tool = view("read", "read");
        tool.target = Some("/tmp/x");
        tool.unfinished = true;
        let collapsed = text_of(&tool.lines(80, false));
        assert!(collapsed.contains("unfinished"), "{collapsed}");
        assert_eq!(tool.state(), ToolBlockState::Unfinished);
    }

    #[test]
    fn every_shape_renders_rows() {
        let mut ok = view("bash", "run");
        ok.target = Some("date");
        ok.output = Some("ok\nsecond\n");
        ok.exit_code = Some(0);
        let mut failed = view("bash", "run");
        failed.target = Some("date");
        failed.output = Some("transport: connection refused");
        failed.failed = true;
        let cards = [
            view("bash", "run"),
            ok,
            failed,
            view("connections", "list-agents"),
        ];
        for width in [13usize, 30, 80] {
            for card in &cards {
                for open in [true, false] {
                    let out = card.lines(width, open);
                    assert!(!out.is_empty(), "tool block must render rows");
                }
            }
        }
    }
}
