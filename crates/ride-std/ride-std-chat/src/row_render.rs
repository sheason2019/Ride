//! Minimalist Stained Glass cell/line formatting for `PromptView`.

use std::collections::HashMap;
use std::sync::Arc;

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_tui_widgets::markdown::render_lines_at;
use ride_tui_widgets::markdown::stream::StreamMarkdownCache;
use ride_tui_widgets::text::{
    CONTENT_PAD, LEAD, blank_line_bg, clip_display_width, format_elapsed, lead_span, tildify,
    with_lead, wrap_chunks, wrapped,
};
use ride_tui_widgets::theme::WidgetTheme;
use unicode_width::UnicodeWidthStr;

use crate::model::{
    ChatPart, NoticePart, PromptRole, PromptStatus, PromptView, ThinkingPart, ToolDisplayStyle,
    ToolPart, ToolStatus, format_local_time, parse_rfc3339_ms, spinner_frame,
};

pub const TOOL_PREVIEW_LINES: usize = 16;
pub const TOOL_TAIL_LINES: usize = 3;

#[derive(Debug, Clone)]
pub struct ToggleSpan {
    pub local_line: usize,
    pub key: String,
}

#[derive(Clone)]
pub struct CachedPart {
    pub part: ChatPart,
    pub opened: bool,
    pub is_lead: bool,
    pub streaming: bool,
    pub lines: Arc<[Line<'static>]>,
    pub stream: StreamMarkdownCache,
}

#[derive(Clone)]
pub struct RenderedRow {
    pub lines: Arc<[Line<'static>]>,
    pub toggles: Vec<ToggleSpan>,
}

pub struct RenderCtx<'a> {
    pub width: u16,
    pub theme: &'a WidgetTheme,
    pub open_activity: &'a HashMap<String, bool>,
    pub tick_ms: u64,
    pub now_ms: i64,
    pub clocks_only: bool,
}

pub fn part_has_live_clock(part: &ChatPart, streaming: bool) -> bool {
    match part {
        ChatPart::Tool(tool) => tool.status == ToolStatus::Running,
        ChatPart::Thinking(t) => streaming && !t.ended && t.started_at.is_some(),
        _ => false,
    }
}

pub fn render_prompt_row(
    row: &PromptView,
    ctx: &RenderCtx<'_>,
    cached: &mut Vec<CachedPart>,
) -> RenderedRow {
    let w = (ctx.width as usize).max(16);
    let mut lines = Vec::new();
    let mut toggles = Vec::new();

    match row.role {
        PromptRole::User => render_user_row(row, w, ctx.theme, &mut lines),
        PromptRole::Assistant => {
            render_assistant_row(row, w, ctx, cached, &mut lines, &mut toggles);
        }
        PromptRole::Report => render_report_row(row, w, ctx, &mut lines, &mut toggles),
        PromptRole::Compaction => render_compaction_row(row, w, ctx.theme, &mut lines),
        PromptRole::Notice | PromptRole::Other => render_notice_row(row, w, ctx.theme, &mut lines),
    }

    RenderedRow {
        lines: Arc::from(lines),
        toggles,
    }
}

fn render_user_row(row: &PromptView, w: usize, theme: &WidgetTheme, out: &mut Vec<Line<'static>>) {
    let user_style = Style::new().fg(theme.user_fg).bg(theme.bg);
    let muted = Style::new().fg(theme.muted).bg(theme.bg);
    if let Some(sender) = &row.sender {
        let label = match sender.sent_at.as_deref().and_then(format_local_time) {
            Some(at) => format!("{} · {at}", sender.label),
            None => sender.label.clone(),
        };
        out.push(Line::from(vec![
            lead_span(None, theme.bg),
            Span::styled(label, user_style),
        ]));
    }
    let body_w = w.saturating_sub(CONTENT_PAD + LEAD).max(1);
    let text = row
        .parts
        .iter()
        .filter_map(|p| match p {
            ChatPart::Content(c) => Some(c.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        out.extend(with_lead(
            wrapped(trimmed, body_w, user_style, 0),
            Some(("◆", user_style)),
            theme.bg,
        ));
    }
    for idx in 0..row.images.len() {
        let mark = (trimmed.is_empty() && idx == 0).then_some(("◆", user_style));
        out.push(Line::from(vec![
            lead_span(mark, theme.bg),
            Span::styled("[图片]", muted),
        ]));
    }
}

fn render_assistant_row(
    row: &PromptView,
    w: usize,
    ctx: &RenderCtx<'_>,
    cached: &mut Vec<CachedPart>,
    out: &mut Vec<Line<'static>>,
    toggles: &mut Vec<ToggleSpan>,
) {
    let streaming = row.status == PromptStatus::Streaming;
    let mut marked_reply = false;
    let mut first = true;
    let mut prev_cache = std::mem::take(cached);

    for (idx, part) in row.parts.iter().enumerate() {
        let key = match part {
            ChatPart::Thinking(_) => format!("{}:t:{idx}", row.id),
            ChatPart::Tool(_) => format!("{}:tool:{idx}", row.id),
            _ => String::new(),
        };
        let opened = !key.is_empty() && ctx.open_activity.get(&key).copied().unwrap_or(false);
        let has_text = matches!(part, ChatPart::Content(c) if !c.text.trim().is_empty());
        let is_lead = has_text && !marked_reply;
        marked_reply |= has_text;
        let live_clock = part_has_live_clock(part, streaming);

        let hit = prev_cache.get(idx).is_some_and(|prev| {
            prev.part == *part
                && prev.opened == opened
                && prev.is_lead == is_lead
                && prev.streaming == streaming
                && (!live_clock || (ctx.clocks_only && matches!(part, ChatPart::Thinking(_))))
        });

        let part_lines: Arc<[Line<'static>]> = if hit {
            let mut lines = prev_cache[idx].lines.clone();
            if ctx.clocks_only
                && live_clock
                && let ChatPart::Thinking(t) = part
            {
                let mut refreshed = Vec::with_capacity(lines.len().max(1));
                refreshed.push(thinking_header_line(
                    t, opened, streaming, ctx.now_ms, ctx.theme,
                ));
                if let Some(rest) = lines.get(1..) {
                    refreshed.extend_from_slice(rest);
                }
                lines = Arc::from(refreshed);
                prev_cache[idx].lines = lines.clone();
            }
            lines
        } else {
            let mut stream = prev_cache
                .get_mut(idx)
                .map_or_else(StreamMarkdownCache::default, |s| {
                    std::mem::take(&mut s.stream)
                });
            let fresh: Arc<[Line<'static>]> = match part {
                ChatPart::Content(c) => {
                    let md_theme = ctx.theme.markdown_normal();
                    let lines = if streaming {
                        stream.render(&c.text, w, md_theme, CONTENT_PAD + LEAD, is_lead)
                    } else {
                        markdown_lines(&c.text, w, md_theme, is_lead)
                    };
                    lines.into()
                }
                ChatPart::Thinking(t) => {
                    render_thinking_part(t, w, opened, streaming, ctx.now_ms, ctx.theme).into()
                }
                ChatPart::Tool(tool) => {
                    render_tool_part(tool, w, opened, ctx.tick_ms, ctx.now_ms, ctx.theme).into()
                }
                ChatPart::Video(v) => vec![Line::from(vec![
                    lead_span(None, ctx.theme.bg),
                    Span::styled(
                        format!("[视频] {} ({})", v.alt, v.url),
                        Style::new().fg(ctx.theme.link_fg).bg(ctx.theme.bg),
                    ),
                ])]
                .into(),
                ChatPart::File(f) => vec![Line::from(vec![
                    lead_span(None, ctx.theme.bg),
                    Span::styled(
                        format!("[文件] {} ({})", f.name, f.url),
                        Style::new().fg(ctx.theme.link_fg).bg(ctx.theme.bg),
                    ),
                ])]
                .into(),
                ChatPart::Notice(n) => render_notice_part(n, w, ctx.theme).into(),
            };
            let entry = CachedPart {
                part: part.clone(),
                opened,
                is_lead,
                streaming,
                lines: fresh.clone(),
                stream: stream.keep_while_streaming(streaming),
            };
            if idx < prev_cache.len() {
                prev_cache[idx] = entry;
            } else {
                prev_cache.push(entry);
            }
            fresh
        };

        if part_lines.is_empty() {
            continue;
        }
        if !first {
            out.push(blank_line_bg(w, ctx.theme.bg));
        }
        first = false;
        if !key.is_empty() {
            toggles.push(ToggleSpan {
                local_line: out.len(),
                key,
            });
        }
        out.extend(part_lines.iter().cloned());
    }

    prev_cache.truncate(row.parts.len());
    *cached = prev_cache;

    if row.status == PromptStatus::Interrupted {
        if !out.is_empty() {
            out.push(blank_line_bg(w, ctx.theme.bg));
        }
        out.extend(with_lead(
            vec![Line::from(Span::styled(
                "[已中断]",
                Style::new().fg(ctx.theme.warning).bg(ctx.theme.bg),
            ))],
            None,
            ctx.theme.bg,
        ));
    }
}

fn markdown_lines(
    text: &str,
    w: usize,
    md_theme: ride_tui_widgets::theme::MarkdownTheme,
    lead: bool,
) -> Vec<Line<'static>> {
    let indent = CONTENT_PAD + LEAD;
    let mut lines = render_lines_at(text, w, md_theme, indent);
    lines.retain(|l| !l.spans.is_empty());
    if lines.is_empty() {
        lines.push(Line::from(""));
        return lines;
    }
    if lead
        && let Some(first) = lines.first_mut()
        && let Some(span) = first.spans.first_mut()
        && span.content.trim().is_empty()
        && span.content.len() == indent
    {
        *span = lead_span(Some(("●", Style::new().fg(md_theme.text_fg))), md_theme.bg);
    }
    lines
}

fn thinking_elapsed_label(t: &ThinkingPart, writing: bool, now_ms: i64) -> Option<String> {
    let started = t.started_at.as_deref().and_then(parse_rfc3339_ms)?;
    let ended = match t.ended_at.as_deref().and_then(parse_rfc3339_ms) {
        Some(at) => at,
        None if writing => now_ms,
        None => return None,
    };
    let ms = ended - started;
    (ms > 0).then(|| format_elapsed(ms))
}

fn thinking_header_line(
    t: &ThinkingPart,
    open: bool,
    writing: bool,
    now_ms: i64,
    theme: &WidgetTheme,
) -> Line<'static> {
    let arrow = if open { "▾ " } else { "▸ " };
    let label = match thinking_elapsed_label(t, writing, now_ms) {
        Some(elapsed) => format!("思考 · {elapsed}"),
        None => "思考".to_string(),
    };
    let st = Style::new().fg(theme.fg_secondary).bg(theme.bg);
    Line::from(vec![
        Span::styled(format!("{}{arrow}", " ".repeat(CONTENT_PAD)), st),
        Span::styled(label, st),
    ])
}

fn render_thinking_part(
    t: &ThinkingPart,
    w: usize,
    open: bool,
    writing: bool,
    now_ms: i64,
    theme: &WidgetTheme,
) -> Vec<Line<'static>> {
    let mut out = vec![thinking_header_line(t, open, writing, now_ms, theme)];
    if open && !t.text.trim().is_empty() {
        out.push(blank_line_bg(w, theme.bg));
        let mut body = render_lines_at(&t.text, w, theme.markdown_thinking(), CONTENT_PAD + LEAD);
        body.retain(|l| !l.spans.is_empty());
        out.extend(body);
    }
    out
}

pub fn render_tool_part(
    tool: &ToolPart,
    w: usize,
    open: bool,
    tick_ms: u64,
    now_ms: i64,
    theme: &WidgetTheme,
) -> Vec<Line<'static>> {
    let w = w.max(1);
    let mut out = vec![tool_header_line(tool, w, open, tick_ms, now_ms, theme)];
    if !open && tool.status == ToolStatus::Running {
        let stdout = tool.output.as_deref().unwrap_or_default().trim_end();
        let stderr = tool.stderr.as_deref().unwrap_or_default().trim_end();
        for text in [stdout, stderr] {
            if !text.is_empty() {
                out.extend(tool_tail_lines(text, w, theme));
            }
        }
    }
    if open {
        let mut body = tool_title_lines(tool, w, theme);
        body.extend(tool_answer_lines(tool, w, theme));
        if !body.is_empty() {
            out.push(blank_line_bg(w, theme.bg));
            out.extend(body);
        }
    }
    out
}

fn tool_header_line(
    tool: &ToolPart,
    width: usize,
    open: bool,
    tick_ms: u64,
    now_ms: i64,
    theme: &WidgetTheme,
) -> Line<'static> {
    let lead = if tool.status == ToolStatus::Running {
        spinner_frame(tick_ms)
    } else if open {
        "▾"
    } else {
        "▸"
    };
    let head = Style::new()
        .fg(if tool.status == ToolStatus::Failed {
            theme.error
        } else {
            theme.fg
        })
        .bg(theme.bg)
        .bold();
    let body = Style::new().fg(theme.fg_secondary).bg(theme.bg);
    let warn = Style::new().fg(theme.warning).bg(theme.bg);

    let mut verdict = String::new();
    let live_ms = if tool.status == ToolStatus::Running {
        tool.started_at
            .as_deref()
            .and_then(parse_rfc3339_ms)
            .map(|since| now_ms - since)
    } else {
        None
    };
    let settled_ms = tool.elapsed_ms.map(|m| m as i64).filter(|m| *m > 0);
    if let Some(ms) = live_ms.or(settled_ms).filter(|ms| *ms > 0) {
        verdict.push_str(&format_elapsed(ms));
    }
    match tool.status {
        ToolStatus::Failed => verdict.push_str(" ✗"),
        ToolStatus::TimedOut => verdict.push_str(" · 已超时"),
        ToolStatus::Unfinished => verdict.push_str(" · 未完成"),
        ToolStatus::Succeeded => verdict.push_str(" ✓"),
        ToolStatus::Running => {}
    }
    if !tool.media.is_empty() {
        verdict.push_str(&format!(" · {} 张图片", tool.media.len()));
    }
    let tail = if verdict.is_empty() {
        String::new()
    } else {
        format!(" · {verdict}")
    };

    let headline =
        tool.verb
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(if tool.name.is_empty() {
                "工具"
            } else {
                tool.name.as_str()
            });
    let front = CONTENT_PAD + lead.width() + 1;
    let room = width
        .saturating_sub(front + headline.width() + tail.width())
        .max(1);
    let mut spans = vec![
        Span::styled(" ".repeat(CONTENT_PAD), body),
        Span::styled(lead.to_string(), body),
        Span::styled(" ", body),
        Span::styled(headline.to_string(), head),
    ];
    let target = tool
        .summary
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| tool.location.as_deref().filter(|s| !s.is_empty()));
    if let Some(raw_target) = target {
        let shown = if tool.display_style == ToolDisplayStyle::Path {
            tildify(raw_target)
        } else {
            raw_target.to_string()
        };
        spans.push(Span::styled(" ", body));
        spans.push(Span::styled(
            clip_display_width(&shown, room.saturating_sub(1).max(1)),
            body,
        ));
    }
    if !tail.is_empty() {
        let st = if tool.status == ToolStatus::Failed {
            warn
        } else {
            body
        };
        spans.push(Span::styled(tail, st));
    }
    Line::from(spans)
}

fn tool_title_lines(tool: &ToolPart, width: usize, theme: &WidgetTheme) -> Vec<Line<'static>> {
    let body_w = width.saturating_sub(CONTENT_PAD + LEAD).max(1);
    let body = Style::new().fg(theme.fg_secondary).bg(theme.bg);
    let target = tool
        .summary
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| tool.location.as_deref().filter(|s| !s.is_empty()));
    let title = match (tool.verb.as_deref().unwrap_or_default(), target) {
        ("delegate", Some(t)) => format!("子任务：{t}"),
        ("read" | "write" | "edit", Some(t)) => tildify(t),
        (_, Some(t)) => t.to_string(),
        (_, None) => tool.arguments.clone().unwrap_or_default(),
    };
    let mut out = Vec::new();
    if !title.is_empty() {
        out.extend(with_lead(wrapped(&title, body_w, body, 0), None, theme.bg));
    }
    if !tool.media.is_empty() {
        out.extend(with_lead(
            wrapped(
                &format!("[{} 张参考图片]", tool.media.len()),
                body_w,
                body,
                0,
            ),
            None,
            theme.bg,
        ));
    }
    out
}

fn tool_answer_lines(tool: &ToolPart, width: usize, theme: &WidgetTheme) -> Vec<Line<'static>> {
    let warn = Style::new().fg(theme.warning).bg(theme.bg);
    let body = Style::new().fg(theme.fg_secondary).bg(theme.bg);
    let err_body = Style::new().fg(theme.error).bg(theme.bg);
    let mut out = Vec::new();
    let stdout = tool.output.as_deref().unwrap_or_default().trim_end();
    let stderr = tool.stderr.as_deref().unwrap_or_default().trim_end();
    if !stdout.is_empty() {
        let st = if tool.status == ToolStatus::Failed {
            warn
        } else {
            body
        };
        out.extend(preview_lines(stdout, st, tool.tail_preview, width, theme));
    }
    if !stderr.is_empty() {
        out.extend(preview_lines(
            stderr,
            err_body,
            tool.tail_preview,
            width,
            theme,
        ));
    }
    if tool.status == ToolStatus::Unfinished {
        out.push(Line::from(vec![
            lead_span(None, theme.bg),
            Span::styled("未完成", warn),
        ]));
    }
    out
}

fn preview_lines(
    text: &str,
    style: Style,
    newest: bool,
    width: usize,
    theme: &WidgetTheme,
) -> Vec<Line<'static>> {
    let lines: Vec<&str> = text.lines().collect();
    let hidden = lines.len().saturating_sub(TOOL_PREVIEW_LINES);
    let mut rows: Vec<String> = Vec::with_capacity(TOOL_PREVIEW_LINES + 1);
    if newest && hidden > 0 {
        rows.push(format!("… +{hidden} 条更早"));
    }
    let slice = if newest {
        &lines[hidden..]
    } else {
        &lines[..lines.len().min(TOOL_PREVIEW_LINES)]
    };
    rows.extend(slice.iter().map(|line| (*line).to_string()));
    if !newest && hidden > 0 {
        rows.push(format!("… +{hidden} 条更多"));
    }
    let inner = width.saturating_sub(CONTENT_PAD + LEAD + 1).max(1);
    rows.into_iter()
        .flat_map(|r| wrap_chunks(&r, inner))
        .map(|chunk| Line::from(vec![lead_span(None, theme.bg), Span::styled(chunk, style)]))
        .collect()
}

fn tool_tail_lines(text: &str, width: usize, theme: &WidgetTheme) -> Vec<Line<'static>> {
    let whole = text.strip_suffix('\n').unwrap_or(text);
    if whole.is_empty() {
        return Vec::new();
    }
    let body = Style::new().fg(theme.fg_secondary).bg(theme.bg);
    let inner = width.saturating_sub(CONTENT_PAD + LEAD + 1).max(1);
    let mut rows: Vec<&str> = whole
        .rsplit('\n')
        .take(TOOL_TAIL_LINES)
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    rows.reverse();
    rows.into_iter()
        .flat_map(|r| wrap_chunks(r, inner))
        .map(|chunk| Line::from(vec![lead_span(None, theme.bg), Span::styled(chunk, body)]))
        .collect()
}

fn render_report_row(
    row: &PromptView,
    w: usize,
    ctx: &RenderCtx<'_>,
    out: &mut Vec<Line<'static>>,
    toggles: &mut Vec<ToggleSpan>,
) {
    let key = format!("{}:report", row.id);
    let open = ctx.open_activity.get(&key).copied().unwrap_or(false);
    toggles.push(ToggleSpan {
        local_line: out.len(),
        key,
    });
    let theme = ctx.theme;
    let head = Style::new().fg(theme.fg).bg(theme.bg);
    let body = Style::new().fg(theme.fg_secondary).bg(theme.bg);
    let muted = Style::new().fg(theme.muted).bg(theme.bg);
    let name = row
        .sender
        .as_ref()
        .map(|s| s.label.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("子任务");
    let arrow = if open { "▾" } else { "▸" };
    out.push(Line::from(vec![
        lead_span(Some((arrow, head)), theme.bg),
        Span::styled("新进度汇报", head.bold()),
        Span::styled(" ", body),
        Span::styled(name.to_string(), body),
    ]));
    if open {
        let text = row
            .parts
            .iter()
            .filter_map(|p| match p {
                ChatPart::Content(c) => Some(c.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let body_w = w.saturating_sub(CONTENT_PAD + LEAD).max(1);
        out.push(blank_line_bg(w, theme.bg));
        out.extend(with_lead(wrapped(&text, body_w, muted, 0), None, theme.bg));
    }
}

fn render_compaction_row(
    row: &PromptView,
    w: usize,
    theme: &WidgetTheme,
    out: &mut Vec<Line<'static>>,
) {
    let accent = Style::new().fg(theme.accent).bg(theme.bg);
    let dim = Style::new().fg(theme.border).bg(theme.bg);
    out.push(rule_line(Some("上下文压缩开始"), w, accent, dim));
    let text = row
        .parts
        .iter()
        .filter_map(|p| match p {
            ChatPart::Content(c) => Some(c.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    if !text.trim().is_empty() {
        out.push(blank_line_bg(w, theme.bg));
        let mut md = render_lines_at(&text, w, theme.markdown_normal(), CONTENT_PAD);
        md.retain(|l| !l.spans.is_empty());
        out.extend(md);
    }
    if row.status == PromptStatus::Complete {
        out.push(blank_line_bg(w, theme.bg));
        out.push(rule_line(Some("上下文压缩完成"), w, accent, dim));
    }
}

fn rule_line(label: Option<&str>, width: usize, accent: Style, dim: Style) -> Line<'static> {
    match label.filter(|s| !s.is_empty()) {
        Some(text) => {
            let lw = text.width();
            let tail = width.saturating_sub(lw + 3);
            Line::from(vec![
                Span::styled("─", dim),
                Span::styled(format!(" {text} "), accent),
                Span::styled("─".repeat(tail), dim),
            ])
        }
        None => Line::from(Span::styled("─".repeat(width), dim)),
    }
}

fn render_notice_row(
    row: &PromptView,
    w: usize,
    theme: &WidgetTheme,
    out: &mut Vec<Line<'static>>,
) {
    let body_w = w.saturating_sub(CONTENT_PAD + LEAD).max(1);
    for part in &row.parts {
        match part {
            ChatPart::Notice(n) => out.extend(render_notice_part(n, w, theme)),
            ChatPart::Content(c) => out.extend(with_lead(
                wrapped(
                    &c.text,
                    body_w,
                    Style::new().fg(theme.muted).bg(theme.bg),
                    0,
                ),
                Some(("·", Style::new().fg(theme.muted).bg(theme.bg))),
                theme.bg,
            )),
            _ => {}
        }
    }
}

fn render_notice_part(notice: &NoticePart, w: usize, theme: &WidgetTheme) -> Vec<Line<'static>> {
    let body_w = w.saturating_sub(CONTENT_PAD + LEAD).max(1);
    let (text, color) = match notice {
        NoticePart::Interrupted => ("运行已中断".to_string(), theme.warning),
        NoticePart::Failed(err) => (format!("错误：{err}"), theme.error),
    };
    let style = Style::new().fg(color).bg(theme.bg);
    with_lead(
        wrapped(&text, body_w, style, 0),
        Some(("!", style.bold())),
        theme.bg,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ContentPart, PromptRole};

    fn line_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn tool_card_uses_transparent_bg_hides_raw_json_and_windows_output() {
        let many_lines: Vec<String> = (1..=24).map(|i| format!("line-{i}")).collect();
        let tool = ToolPart {
            call_id: "c1".into(),
            name: "bash".into(),
            verb: Some("运行".into()),
            summary: Some("/Users/demo/project/really/long/file.rs".into()),
            location: None,
            display_style: ToolDisplayStyle::Path,
            tail_preview: true,
            arguments: Some(r#"{"cmd":"ls -la","secret":"json"}"#.into()),
            media: vec!["asset:a.png".into()],
            output: Some(many_lines.join("\n")),
            stderr: None,
            exit_code: Some(0),
            status: ToolStatus::Succeeded,
            started_at: None,
            elapsed_ms: Some(8_400),
        };
        let light = WidgetTheme::LIGHT_DEFAULT;

        let collapsed = render_tool_part(&tool, 48, false, 0, 0, &light);
        assert_eq!(collapsed.len(), 1);
        let head = line_text(&collapsed[0]);
        assert!(head.contains("▸ 运行"), "{head}");
        assert!(head.contains("8.4s ✓ · 1 张图片"), "{head}");
        assert!(!head.contains("\"cmd\""), "{head}");
        assert_eq!(collapsed[0].spans[0].style.bg, Some(light.bg));

        let opened = render_tool_part(&tool, 80, true, 0, 0, &light);
        let joined: Vec<String> = opened.iter().map(line_text).collect();
        assert!(
            joined.iter().any(|l| l.contains("… +8 条更早")),
            "{joined:?}"
        );
        assert!(joined.iter().any(|l| l.contains("line-24")), "{joined:?}");
        assert!(!joined.iter().any(|l| l.contains("\"cmd\"")), "{joined:?}");
    }

    #[test]
    fn running_tool_card_trails_last_three_lines_and_live_spinner() {
        let tool = ToolPart {
            call_id: "c2".into(),
            name: "bash".into(),
            verb: Some("运行".into()),
            summary: Some("cargo test".into()),
            location: None,
            display_style: ToolDisplayStyle::Code,
            tail_preview: true,
            arguments: None,
            media: vec![],
            output: Some("l1\nl2\nl3\nl4\nl5".into()),
            stderr: None,
            exit_code: None,
            status: ToolStatus::Running,
            started_at: Some("2026-12-09T00:00:00Z".into()),
            elapsed_ms: None,
        };
        let dark = WidgetTheme::DARK_DEFAULT;
        let now_ms = parse_rfc3339_ms("2026-12-09T00:00:03.500Z").unwrap();
        let lines = render_tool_part(&tool, 80, false, 100, now_ms, &dark);
        assert_eq!(lines.len(), 4);
        assert!(line_text(&lines[0]).contains("⠙ 运行 cargo test · 3.5s"));
        assert!(line_text(&lines[1]).contains("l3"));
        assert!(line_text(&lines[3]).contains("l5"));
    }

    #[test]
    fn compaction_report_and_thinking_blocks_render_adaptively() {
        let light = WidgetTheme::LIGHT_DEFAULT;
        let ctx = RenderCtx {
            width: 50,
            theme: &light,
            open_activity: &HashMap::new(),
            tick_ms: 0,
            now_ms: parse_rfc3339_ms("2026-12-09T00:00:05.000Z").unwrap(),
            clocks_only: false,
        };
        let row = PromptView {
            id: "r1".into(),
            role: PromptRole::Compaction,
            status: PromptStatus::Complete,
            sender: None,
            images: vec![],
            parts: vec![ChatPart::Content(ContentPart {
                text: "已压缩旧消息".into(),
            })],
        };
        let mut cache = Vec::new();
        let rendered = render_prompt_row(&row, &ctx, &mut cache);
        let texts: Vec<String> = rendered.lines.iter().map(line_text).collect();
        assert!(texts[0].contains("上下文压缩开始"));
        assert!(texts.last().unwrap().contains("上下文压缩完成"));
        assert_eq!(rendered.lines[0].spans[0].style.bg, Some(light.bg));
    }

    #[test]
    fn tool_call_without_output_keeps_one_gap_under_its_header() {
        let tool = ToolPart {
            call_id: "c3".into(),
            name: "bash".into(),
            verb: Some("run".into()),
            summary: Some("true".into()),
            location: None,
            display_style: ToolDisplayStyle::Code,
            tail_preview: false,
            arguments: Some("true".into()),
            media: vec![],
            output: None,
            stderr: None,
            exit_code: None,
            status: ToolStatus::Succeeded,
            started_at: None,
            elapsed_ms: None,
        };
        let dark = WidgetTheme::DARK_DEFAULT;
        let collapsed = render_tool_part(&tool, 80, false, 0, 0, &dark);
        assert_eq!(
            collapsed.len(),
            1,
            "a folded card with no answer is its header alone"
        );

        let lines = render_tool_part(&tool, 80, true, 0, 0, &dark);
        let rows: Vec<String> = lines.iter().map(line_text).collect();
        assert!(rows.len() >= 2, "an opened card has a body: {rows:?}");
        assert!(
            rows[1].trim().is_empty(),
            "one blank line holds the gap under the header: {rows:?}"
        );
        assert!(
            rows.iter().skip(2).all(|r| !r.trim().is_empty()),
            "nothing blank trails the gap: {rows:?}"
        );
    }
}
