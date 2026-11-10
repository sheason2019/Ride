use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_daemon::view::ChatPart;

use unicode_width::UnicodeWidthStr;

use crate::text::{
    CONTENT_PAD, blank_line, body_width, format_elapsed, lead_span, tildify, with_lead, wrap_chunks,
};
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
    pub reference_images: u32,
    /// The anchor the call ran on, when it named one.
    pub anchor: Option<&'a str>,
    pub budget_ms: Option<u64>,
    /// When the running call began, as the view said: what a live count of
    /// its time is counted from, so the number walks while the call does.
    pub since: Option<chrono::DateTime<chrono::Utc>>,
    pub elapsed_ms: Option<i64>,
    pub running: bool,
    pub unfinished: bool,
    pub failed: bool,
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
            reference_images: part.reference_images,
            anchor: part.connection.as_deref(),
            budget_ms: part.budget_ms,
            since: part
                .since
                .as_deref()
                .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                .map(|at| at.with_timezone(&chrono::Utc)),
            elapsed_ms: part.elapsed_ms,
            running: part.running,
            unfinished: part.unfinished,
            failed: part.failed,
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

    /// The card's one-line account of the call, on its header: the verb the
    /// view names it by — and the line that says
    /// what it concerned.
    fn headline(&self) -> String {
        match self.verb {
            Some(verb) => verb.to_string(),
            None if !self.name.is_empty() => self.name.to_string(),
            None => "tool".to_string(),
        }
    }

    /// The header row: the arrow a disclosure turns on, the call's headline,
    /// its target, and how it stands — its time, its exit, its want of an
    /// answer.
    fn header_line(&self, width: usize, open: bool) -> Line<'static> {
        let state = self.state();
        let lead = if self.running {
            crate::loader::frame_now().to_string()
        } else if open {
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
        // The tail is built first: a header that does not leave room for it
        // pushes it off the row, and what stands to its right is never seen.
        let mut tail = String::new();
        // A running call's clock is the screen's, not a snapshot the daemon
        // sent once: the count walks with every redraw.
        let live = self
            .running
            .then(|| {
                self.since.map(|since| {
                    chrono::Utc::now()
                        .signed_duration_since(since)
                        .num_milliseconds()
                })
            })
            .flatten();
        let settled = self.elapsed_ms.filter(|ms| *ms > 0);
        if let Some(ms) = live.or(settled).filter(|ms| *ms > 0) {
            tail.push_str(&format_elapsed(ms));
        }
        if self.failed {
            tail.push_str(" ✗");
        } else if self.unfinished {
            tail.push_str(" · unfinished");
        } else if !self.running {
            // A settled call says how it went either way: a failure names
            // its exit, a success shows its check.
            tail.push_str(" ✓");
        }
        if self.reference_images > 0 {
            tail.push_str(&format!(" · {} images", self.reference_images));
        }
        let tail = if tail.is_empty() {
            String::new()
        } else {
            format!(" · {tail}")
        };
        // The row is one line: where the call runs is what gives way when
        // the row is short, so the name of the call and how it ended stay
        // whole and in sight. A target cut short says so with an ellipsis.
        let headline = self.headline();
        let front = CONTENT_PAD + UnicodeWidthStr::width(lead.as_str()) + 1;
        let room = width
            .saturating_sub(
                front
                    + UnicodeWidthStr::width(headline.as_str())
                    + UnicodeWidthStr::width(tail.as_str()),
            )
            .max(1);
        let mut spans = vec![
            Span::styled(" ".repeat(CONTENT_PAD), body),
            Span::styled(lead, body),
            Span::styled(" ", body),
            Span::styled(headline, head),
        ];
        if let Some(target) = self.target.filter(|text| !text.is_empty()) {
            let shown = if self.verb == Some("run") {
                target.to_string()
            } else if matches!(self.verb, Some("read") | Some("write") | Some("edit")) {
                tildify(target)
            } else {
                target.to_string()
            };
            // The space before it is part of the row too.
            spans.push(Span::styled(" ", body));
            spans.push(Span::styled(
                fit_one_line(&shown, room.saturating_sub(1).max(1)),
                body,
            ));
        }
        if !tail.is_empty() {
            let style = if self.failed { warn } else { body };
            spans.push(Span::styled(tail, style));
        }
        Line::from(spans)
    }

    pub fn lines(&self, width: usize, open: bool) -> Vec<Line<'static>> {
        let width = width.max(1);
        let mut out = vec![self.header_line(width, open)];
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
            let mut body = Vec::new();
            body.extend(title_lines(self, width));
            body.extend(answer_lines(self, width));
            if !body.is_empty() {
                out.push(blank_line(width));
                out.extend(body);
            }
        }
        out
    }
}

/// The call's headline, as the view names it — one line: a command, a
/// path, a search, a sub-agent, or what a story tool touched — and a
/// delegate's detail under it.
/// `text` as one row of at most `width` columns: cut with an ellipsis when it
/// does not fit, so what stands to its right is never pushed off the row.
fn fit_one_line(text: &str, width: usize) -> String {
    let width = width.max(1);
    if UnicodeWidthStr::width(text) <= width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > width.saturating_sub(1) {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

fn title_lines(call: &ToolView, width: usize) -> Vec<Line<'static>> {
    let body = Style::new().fg(TOOL_FG).bg(BG);
    let padded = |text: String| {
        with_lead(
            crate::text::wrapped(&text, body_width(width), body, 0),
            None,
            BG,
        )
    };
    let target = call.target.unwrap_or_default();
    let title = if call.category == Some("story") {
        [call.tag, call.target]
            .into_iter()
            .flatten()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    } else {
        match call.verb.unwrap_or_default() {
            "run" => target.to_string(),
            "delegate" => format!("Sub-agent: {target}"),
            "read" | "write" | "edit" => tildify(target),
            "search" => match call.location {
                Some(path) => format!("{target}  in {}", tildify(path)),
                None => target.to_string(),
            },
            _ if !target.is_empty() => target.to_string(),
            _ => call
                .arguments
                .filter(|text| !text.is_empty())
                .unwrap_or_default()
                .to_string(),
        }
    };
    let mut out = Vec::new();
    if !title.is_empty() {
        out.extend(padded(title));
    }
    if call.verb == Some("delegate") {
        if let Some(detail) = call.detail.filter(|text| !text.is_empty()) {
            out.extend(padded(detail.to_string()));
        }
    }
    if call.reference_images > 0 {
        out.extend(padded(format!(
            "[{} reference images]",
            call.reference_images
        )));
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
    if call.unfinished {
        out.push(line_of("unfinished".to_string(), warn));
    }
    out
}

fn line_of(text: String, style: Style) -> Line<'static> {
    Line::from(vec![lead_span(None, BG), Span::styled(text, style)])
}

/// Rows of an answer, each wrapped to its width and given the body's lead.
fn body_rows<I>(rows: I, inner: usize, style: Style) -> Vec<Line<'static>>
where
    I: IntoIterator,
    I::Item: AsRef<str>,
{
    rows.into_iter()
        .flat_map(|row| wrap_chunks(row.as_ref(), inner))
        .map(|chunk| Line::from(vec![lead_span(None, BG), Span::styled(chunk, style)]))
        .collect()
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
    body_rows(rows, body_width(width).saturating_sub(1).max(1), style)
}

/// The last lines of what a running call printed, newest at the bottom: the
/// collapsed card's short tail of the work in progress.
fn tail_lines(text: &str, width: usize) -> Vec<Line<'static>> {
    let body = Style::new().fg(TOOL_FG).bg(BG);
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(TOOL_TAIL_LINES);
    body_rows(
        &lines[from..],
        width.saturating_sub(CONTENT_PAD + 1).max(1),
        body,
    )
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
            reference_images: 0,
            anchor: None,
            budget_ms: None,
            since: None,
            elapsed_ms: None,
            running: false,
            unfinished: false,
            failed: false,
        }
    }

    /// The row is one line wide: a target longer than its room is cut and
    /// says so, so the verdict to its right stays on the row and in sight.
    #[test]
    fn a_long_target_gives_way_to_the_verdict() {
        let mut tool = view("read", "read");
        tool.target = Some("/a/very/long/path/that/keeps/going/and/going/for/a/while/notes.md");
        tool.elapsed_ms = Some(17);
        let width = 40;
        let lines = tool.lines(width, false);
        let text = text_of(&lines);
        let cells = unicode_width::UnicodeWidthStr::width(text.as_str());
        assert!(
            cells <= width,
            "the row fits its width ({cells} > {width}): {text}"
        );
        assert!(text.contains('…'), "the cut target says so: {text}");
        assert!(
            text.contains("17ms"),
            "the verdict is still on the row: {text}"
        );
    }

    /// The time stands after a dot with a space behind it: the row reads
    /// `run make · 8.4s`, not `run make ·8.4s`.
    #[test]
    fn the_verdict_keeps_a_space_behind_its_dot() {
        let mut tool = view("bash", "run");
        tool.target = Some("make");
        tool.elapsed_ms = Some(8_400);
        let text = text_of(&tool.lines(80, false));
        assert!(text.contains(" · 8.4s"), "a space behind the dot: {text:?}");
        assert!(
            !text.contains(" ·8.4s"),
            "no dot without its space: {text:?}"
        );
    }

    #[test]
    fn a_collapsed_call_keeps_one_line_with_its_verdict() {
        let mut tool = view("bash", "run");
        tool.target = Some("make");
        tool.elapsed_ms = Some(8_400);
        tool.failed = true;
        tool.stderr = Some("boom");
        let lines = tool.lines(80, false);
        assert_eq!(lines.len(), 1, "collapsed is the header alone");
        let text = text_of(&lines);
        assert!(text.contains("run") && text.contains("make"), "{text}");
        assert!(text.contains("8.4s"), "{text}");
        assert!(text.contains("✗"), "the failure shows its mark: {text}");
        assert!(
            !text.contains("exit"),
            "the code is not the reader's: {text}"
        );
        assert!(!text.contains("boom"), "the answer stays folded: {text}");
    }

    /// A running call's clock is the screen's own: given its start, the
    /// number walks with every redraw instead of sitting at the snapshot
    /// the daemon last sent.
    #[test]
    fn a_running_calls_clock_walks_with_the_screen() {
        let mut tool = view("bash", "run");
        tool.target = Some("make");
        tool.running = true;
        tool.since = Some(chrono::Utc::now() - chrono::Duration::seconds(9));
        let text = text_of(&tool.lines(80, false));
        assert!(text.contains("9.0s"), "the live count is drawn: {text}");
    }

    /// A settled call says how it went either way: a check for success, a
    /// cross for failure — no exit code, which is not the reader's.
    #[test]
    fn a_settled_call_shows_its_verdict_either_way() {
        let mut ok = view("bash", "run");
        ok.target = Some("date");
        ok.elapsed_ms = Some(1_700);
        let ok_text = text_of(&ok.lines(80, false));
        assert!(
            ok_text.contains("\u{2713}"),
            "a success shows its check: {ok_text}"
        );

        let mut failed = view("bash", "run");
        failed.target = Some("date");
        failed.failed = true;
        let failed_text = text_of(&failed.lines(80, false));
        assert!(
            failed_text.contains("\u{2717}"),
            "a failure shows its cross: {failed_text}"
        );
        assert!(
            !failed_text.contains("exit"),
            "no code is the reader's: {failed_text}"
        );
    }

    #[test]
    fn an_opened_call_shows_its_answer() {
        let mut tool = view("bash", "run");
        tool.target = Some("make");
        tool.output = Some("done\n");
        let text = text_of(&tool.lines(80, true));
        assert!(text.contains("done"), "{text}");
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
    fn a_failed_command_shows_its_mark_not_its_code() {
        let mut tool = view("bash", "run");
        tool.target = Some("false");
        tool.stderr = Some("boom");
        tool.failed = true;
        let text = text_of(&tool.lines(80, true));
        assert!(text.contains("boom") && text.contains("✗"), "{text}");
        assert!(!text.contains("exit"), "no code is the reader's: {text}");
    }

    #[test]
    fn bash_preview_keeps_the_newest_lines() {
        let mut tool = view("bash", "run");
        tool.target = Some("seq");
        let output: String = (1..=40).map(|i| format!("line {i}\n")).collect();
        tool.output = Some(&output);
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
