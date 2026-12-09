//! Row-level cell/line formatting for `PromptView` using `ride_tui_widgets`.

use std::collections::HashMap;
use std::sync::Arc;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ride_tui_widgets::markdown::render_lines_at;
use ride_tui_widgets::markdown::stream::StreamMarkdownCache;
use ride_tui_widgets::text::{
    CONTENT_PAD, LEAD, blank_line, clip_display_width, format_elapsed, with_lead, wrapped,
};
use ride_tui_widgets::theme::{
    BG, BORDER_FG, ERROR_FG, LINK_FG, MD_NORMAL, MD_THINKING, MUTED_FG, RIDE_ORANGE, TEXT_FG,
    THINKING_FG, TOOL_ERR_BG, TOOL_FG, TOOL_HEAD_FG, TOOL_OK_BG, TOOL_RUNNING_BG, TOOL_STDERR_FG,
    TOOL_WARN_FG,
};
use unicode_width::UnicodeWidthStr;

use crate::model::{
    ChatPart, NoticePart, PromptRole, PromptStatus, PromptView, ThinkingPart, ToolPart, ToolStatus,
};

#[derive(Debug, Clone)]
pub struct ToggleSpan {
    pub local_line: usize,
    pub key: String,
}

#[derive(Clone)]
pub struct RenderedRow {
    pub width: u16,
    pub toggle_rev: u64,
    pub lines: Arc<[Line<'static>]>,
    pub toggles: Vec<ToggleSpan>,
}

pub fn render_prompt_row(
    row: &PromptView,
    width: u16,
    open_activity: &HashMap<String, bool>,
    stream_cache: &mut StreamMarkdownCache,
    toggle_rev: u64,
) -> RenderedRow {
    let w = (width as usize).max(16);
    let mut lines = Vec::new();
    let mut toggles = Vec::new();

    match row.role {
        PromptRole::User => render_user_row(row, w, &mut lines),
        PromptRole::Assistant => render_assistant_row(
            row,
            w,
            open_activity,
            stream_cache,
            &mut lines,
            &mut toggles,
        ),
        PromptRole::Report | PromptRole::Compaction | PromptRole::Notice | PromptRole::Other => {
            render_notice_row(row, w, &mut lines);
        }
    }

    lines.push(blank_line(w));
    RenderedRow {
        width,
        toggle_rev,
        lines: Arc::from(lines),
        toggles,
    }
}

fn render_user_row(row: &PromptView, w: usize, out: &mut Vec<Line<'static>>) {
    let user_style = Style::new().fg(TEXT_FG).bg(BG).add_modifier(Modifier::BOLD);
    let mark = ("›", Style::new().fg(RIDE_ORANGE).bg(BG).bold());
    if let Some(sender) = &row.sender {
        out.push(Line::from(Span::styled(
            format!(
                "  {} {}",
                sender.label,
                sender.sent_at.as_deref().unwrap_or("")
            ),
            Style::new().fg(MUTED_FG).bg(BG),
        )));
    }
    let body_w = w.saturating_sub(CONTENT_PAD + LEAD).max(1);
    let mut first = true;
    for part in &row.parts {
        if let ChatPart::Content(c) = part {
            let mut body = wrapped(&c.text, body_w, user_style, 0);
            body = with_lead(body, if first { Some(mark) } else { None }, BG);
            first = false;
            out.extend(body);
        }
    }
    if first && !row.images.is_empty() {
        out.extend(with_lead(
            vec![Line::from(Span::styled(
                format!("[{} 张图片附件]", row.images.len()),
                Style::new().fg(MUTED_FG).bg(BG),
            ))],
            Some(mark),
            BG,
        ));
    }
}

fn render_assistant_row(
    row: &PromptView,
    w: usize,
    open_activity: &HashMap<String, bool>,
    stream_cache: &mut StreamMarkdownCache,
    out: &mut Vec<Line<'static>>,
    toggles: &mut Vec<ToggleSpan>,
) {
    let streaming = row.status == PromptStatus::Streaming;
    let mut need_lead = true;
    for (idx, part) in row.parts.iter().enumerate() {
        match part {
            ChatPart::Thinking(t) => {
                let key = format!("{}:t:{idx}", row.id);
                let expanded = open_activity.get(&key).copied().unwrap_or(false);
                toggles.push(ToggleSpan {
                    local_line: out.len(),
                    key,
                });
                render_thinking_part(t, w, expanded, out);
            }
            ChatPart::Tool(tool) => {
                let key = format!("{}:tool:{idx}", row.id);
                let expanded = open_activity.get(&key).copied().unwrap_or(false);
                toggles.push(ToggleSpan {
                    local_line: out.len(),
                    key,
                });
                render_tool_part(tool, w, expanded, out);
            }
            ChatPart::Content(c) => {
                let rendered = if streaming {
                    stream_cache.render(&c.text, w, MD_NORMAL, CONTENT_PAD + LEAD, need_lead)
                } else {
                    render_markdown_block(&c.text, w, need_lead)
                };
                need_lead = false;
                out.extend(rendered);
            }
            ChatPart::Video(v) => {
                out.extend(with_lead(
                    vec![Line::from(Span::styled(
                        format!("[视频] {} ({})", v.alt, v.url),
                        Style::new().fg(LINK_FG).bg(BG),
                    ))],
                    None,
                    BG,
                ));
            }
            ChatPart::File(f) => {
                out.extend(with_lead(
                    vec![Line::from(Span::styled(
                        format!("[文件] {} ({})", f.name, f.url),
                        Style::new().fg(LINK_FG).bg(BG),
                    ))],
                    None,
                    BG,
                ));
            }
            ChatPart::Notice(notice) => {
                render_notice_part(notice, w, out);
            }
        }
    }
    if row.status == PromptStatus::Interrupted {
        out.extend(with_lead(
            vec![Line::from(Span::styled(
                "[已中断]",
                Style::new().fg(TOOL_WARN_FG).bg(BG),
            ))],
            None,
            BG,
        ));
    }
}

fn render_markdown_block(text: &str, w: usize, need_lead: bool) -> Vec<Line<'static>> {
    let mut md = render_lines_at(text, w, MD_NORMAL, CONTENT_PAD + LEAD);
    if need_lead && let Some(first) = md.first_mut() {
        let lead = Span::styled(" ● ", Style::new().fg(RIDE_ORANGE).bg(BG));
        if first.spans.is_empty() {
            first.spans.push(lead);
        } else {
            first.spans[0] = lead;
        }
    }
    md
}

fn render_thinking_part(t: &ThinkingPart, w: usize, expanded: bool, out: &mut Vec<Line<'static>>) {
    let arrow = if expanded { "▼" } else { "▶" };
    let state = if t.ended { "已思考" } else { "思考中…" };
    let header = Line::from(vec![
        Span::styled(format!(" {arrow} "), Style::new().fg(THINKING_FG).bg(BG)),
        Span::styled(
            format!("[{state}]"),
            Style::new().fg(THINKING_FG).bg(BG).italic(),
        ),
    ]);
    out.push(header);
    if expanded && !t.text.trim().is_empty() {
        out.extend(render_lines_at(&t.text, w, MD_THINKING, CONTENT_PAD + LEAD));
    }
}

fn render_tool_part(tool: &ToolPart, w: usize, expanded: bool, out: &mut Vec<Line<'static>>) {
    let (icon, card_bg, fg) = match tool.status {
        ToolStatus::Running => ("●", TOOL_RUNNING_BG, RIDE_ORANGE),
        ToolStatus::Succeeded => ("✓", TOOL_OK_BG, TOOL_HEAD_FG),
        ToolStatus::Failed => ("✗", TOOL_ERR_BG, ERROR_FG),
        ToolStatus::TimedOut => ("⏱", TOOL_ERR_BG, TOOL_WARN_FG),
        ToolStatus::Unfinished => ("○", TOOL_RUNNING_BG, TOOL_FG),
    };
    let arrow = if expanded { "▼" } else { "▶" };
    let verb = tool.verb.as_deref().unwrap_or(&tool.name);
    let summary = tool
        .summary
        .as_deref()
        .or(tool.location.as_deref())
        .unwrap_or("");
    let elapsed = tool
        .elapsed_ms
        .map(|ms| format!(" ({})", format_elapsed(ms as i64)))
        .unwrap_or_default();
    let raw_header = if summary.is_empty() {
        format!(" {arrow} {icon} {verb}{elapsed}")
    } else {
        format!(" {arrow} {icon} {verb}: {summary}{elapsed}")
    };
    let header_text = clip_display_width(&raw_header, w);
    let pad = " ".repeat(w.saturating_sub(header_text.width()));
    out.push(Line::from(vec![
        Span::styled(header_text, Style::new().fg(fg).bg(card_bg).bold()),
        Span::styled(pad, Style::new().bg(card_bg)),
    ]));
    if expanded {
        let body_w = w.saturating_sub(CONTENT_PAD + LEAD).max(1);
        if let Some(args) = &tool.arguments {
            let arg_lines = wrapped(args, body_w, Style::new().fg(TOOL_FG).bg(BG), 0);
            out.extend(with_lead(arg_lines, None, BG));
        }
        if let Some(output) = &tool.output {
            let out_lines = wrapped(output, body_w, Style::new().fg(TEXT_FG).bg(BG), 0);
            out.extend(with_lead(out_lines, None, BG));
        }
        if let Some(stderr) = &tool.stderr {
            let err_lines = wrapped(stderr, body_w, Style::new().fg(TOOL_STDERR_FG).bg(BG), 0);
            out.extend(with_lead(err_lines, None, BG));
        }
        if let Some(code) = tool.exit_code {
            out.extend(with_lead(
                vec![Line::from(Span::styled(
                    format!("退出码 {code}"),
                    Style::new().fg(MUTED_FG).bg(BG),
                ))],
                None,
                BG,
            ));
        }
    } else if tool.tail_preview
        && tool.status == ToolStatus::Running
        && let Some(tail) = tool.output.as_deref().and_then(|s| s.lines().last())
    {
        let body_w = w.saturating_sub(CONTENT_PAD + LEAD).max(1);
        let preview = wrapped(tail, body_w, Style::new().fg(TOOL_FG).bg(BG), 0);
        out.extend(with_lead(preview, None, BG));
    }
}

fn render_notice_row(row: &PromptView, w: usize, out: &mut Vec<Line<'static>>) {
    let body_w = w.saturating_sub(CONTENT_PAD + LEAD).max(1);
    for part in &row.parts {
        match part {
            ChatPart::Content(c) => {
                out.extend(with_lead(
                    wrapped(&c.text, body_w, Style::new().fg(BORDER_FG).bg(BG), 0),
                    Some(("·", Style::new().fg(MUTED_FG).bg(BG))),
                    BG,
                ));
            }
            ChatPart::Notice(n) => render_notice_part(n, w, out),
            _ => {}
        }
    }
}

fn render_notice_part(notice: &NoticePart, w: usize, out: &mut Vec<Line<'static>>) {
    let body_w = w.saturating_sub(CONTENT_PAD + LEAD).max(1);
    let (text, color) = match notice {
        NoticePart::Interrupted => ("运行已中断".to_string(), TOOL_WARN_FG),
        NoticePart::Failed(err) => (format!("错误：{err}"), ERROR_FG),
    };
    out.extend(with_lead(
        wrapped(&text, body_w, Style::new().fg(color).bg(BG), 0),
        Some(("!", Style::new().fg(color).bg(BG).bold())),
        BG,
    ));
}
