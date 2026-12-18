//! Direct WIT `ride:ratatui@0.1.2` node builders for `PromptView` rows inside `/chat`.

use std::collections::HashMap;

use crate::model::{
    ChatPart, NoticePart, PromptRole, PromptStatus, PromptView, ThinkingPart, ToolDisplayStyle,
    ToolPart, ToolStatus, format_elapsed, format_local_time, now_utc_ms, parse_rfc3339_ms, tildify,
};
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{CollapsibleProps, Tone};
use crate::ui;

pub const TOOL_PREVIEW_LINES: usize = 16;
pub const TOOL_TAIL_LINES: usize = 3;

pub fn part_key(row_id: &str, idx: usize, part: &ChatPart) -> Option<String> {
    match part {
        ChatPart::Thinking(_) => Some(format!("{row_id}:t:{idx}")),
        ChatPart::Tool(_) => Some(format!("{row_id}:tool:{idx}")),
        _ => None,
    }
}

pub fn build_prompt_row(
    surface: &Surface,
    row: &PromptView,
    open_activity: &HashMap<String, bool>,
) -> (Node, HashMap<usize, Node>) {
    let now_ms = now_utc_ms();
    match row.role {
        PromptRole::User => (build_user_row(surface, row), HashMap::new()),
        PromptRole::Assistant => build_assistant_row(surface, row, open_activity, now_ms),
        PromptRole::Report => (
            build_report_row(surface, row, open_activity),
            HashMap::new(),
        ),
        PromptRole::Compaction => (build_compaction_row(surface, row), HashMap::new()),
        PromptRole::Notice | PromptRole::Other => (build_notice_row(surface, row), HashMap::new()),
    }
}

fn build_user_row(surface: &Surface, row: &PromptView) -> Node {
    let root = surface.create_box(&ui::col());
    if let Some(sender) = &row.sender {
        let label = match sender.sent_at.as_deref().and_then(format_local_time) {
            Some(at) => format!("{} · {at}", sender.label),
            None => sender.label.clone(),
        };
        root.append_child(&ui::text(surface, &format!("  {label}"), Tone::User));
    }
    let text = collect_content_text(row);
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        let mut rs = ui::row();
        rs.gap = 1;
        rs.padding = ui::pad(2, 0);
        let msg_row = surface.create_box(&rs);
        msg_row.append_child(&ui::text(surface, "◆", Tone::User));
        let mut ts = ui::col();
        ts.fg = Tone::User;
        ts.flex_grow = 1.0;
        msg_row.append_child(&surface.create_text(
            trimmed,
            crate::ride::ratatui::types::TextWrap::Wrap,
            crate::ride::ratatui::types::TextAlign::Left,
            &ts,
        ));
        root.append_child(&msg_row);
    }
    for idx in 0..row.images.len() {
        let mark = if trimmed.is_empty() && idx == 0 {
            "◆ "
        } else {
            "  "
        };
        root.append_child(&ui::text(surface, &format!("  {mark}[图片]"), Tone::Muted));
    }
    root
}

fn build_assistant_row(
    surface: &Surface,
    row: &PromptView,
    open_activity: &HashMap<String, bool>,
    now_ms: i64,
) -> (Node, HashMap<usize, Node>) {
    let streaming = row.status == PromptStatus::Streaming;
    let mut marked_reply = false;
    let mut root_s = ui::col();
    root_s.gap = 1;
    let root = surface.create_box(&root_s);
    let mut md_nodes = HashMap::new();

    for (idx, part) in row.parts.iter().enumerate() {
        let key = part_key(&row.id, idx, part);
        let opened = key
            .as_deref()
            .is_some_and(|k| open_activity.get(k).copied().unwrap_or(false));
        let has_text = matches!(part, ChatPart::Content(c) if !c.text.trim().is_empty());
        let is_lead = has_text && !marked_reply;
        marked_reply |= has_text;

        let node = match part {
            ChatPart::Content(c) => {
                let mut md_s = ui::col();
                md_s.flex_grow = 1.0;
                let md = surface.create_markdown(&c.text, streaming, false, &md_s);
                md_nodes.insert(idx, md);
                let md_ref = md_nodes.get(&idx).expect("just inserted");
                if is_lead {
                    let mut rs = ui::row();
                    rs.gap = 1;
                    rs.padding = ui::pad(2, 0);
                    let wrapper = surface.create_box(&rs);
                    wrapper.append_child(&ui::text(surface, "●", Tone::Default));
                    wrapper.append_child(md_ref);
                    wrapper
                } else {
                    let mut cs = ui::col();
                    cs.padding = ui::pad(2, 0);
                    let wrapper = surface.create_box(&cs);
                    wrapper.append_child(md_ref);
                    wrapper
                }
            }
            ChatPart::Thinking(t) => {
                build_thinking_node(surface, t, key.unwrap(), opened, streaming, now_ms)
            }
            ChatPart::Tool(tool) => build_tool_node(surface, tool, key.unwrap(), opened, now_ms),
            ChatPart::Video(v) => ui::text(
                surface,
                &format!("    [视频] {} ({})", v.alt, v.url),
                Tone::Accent,
            ),
            ChatPart::File(f) => ui::text(
                surface,
                &format!("    [文件] {} ({})", f.name, f.url),
                Tone::Accent,
            ),
            ChatPart::Notice(n) => build_notice_part(surface, n),
        };
        root.append_child(&node);
    }

    if row.status == PromptStatus::Interrupted {
        root.append_child(&ui::text(surface, "    [已中断]", Tone::Warning));
    }
    if streaming {
        let mut sp_s = ui::col();
        sp_s.padding = ui::pad(2, 0);
        root.append_child(&surface.create_spinner(Some("回复中…"), Tone::Accent, &sp_s));
    }
    (root, md_nodes)
}

fn build_thinking_node(
    surface: &Surface,
    t: &ThinkingPart,
    key: String,
    open: bool,
    streaming: bool,
    now_ms: i64,
) -> Node {
    let badge = thinking_elapsed_label(t, streaming, now_ms);
    let mut cs = ui::col();
    cs.padding = ui::pad(2, 0);
    cs.id = Some(key);
    let card = surface.create_collapsible(
        &CollapsibleProps {
            header: "思考".to_string(),
            summary: None,
            badge,
            badge_tone: Tone::Muted,
            collapsed: !open,
        },
        &cs,
    );
    if !t.text.trim().is_empty() {
        let md = surface.create_markdown(&t.text, streaming && !t.ended, true, &ui::col());
        card.append_child(&md);
    }
    card
}

fn tool_headline_and_target(tool: &ToolPart) -> (String, Option<String>) {
    let headline = tool
        .verb
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(if tool.name.is_empty() {
            "工具"
        } else {
            tool.name.as_str()
        })
        .to_string();
    let target = tool
        .summary
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| tool.location.as_deref().filter(|s| !s.is_empty()))
        .map(|raw| {
            if tool.display_style == ToolDisplayStyle::Path {
                tildify(raw)
            } else {
                raw.to_string()
            }
        });
    (headline, target)
}

fn build_tool_node(
    surface: &Surface,
    tool: &ToolPart,
    key: String,
    open: bool,
    now_ms: i64,
) -> Node {
    let (headline, target) = tool_headline_and_target(tool);
    let (badge, badge_tone) = tool_verdict(tool, now_ms);

    let mut cs = ui::col();
    cs.padding = ui::pad(2, 0);
    cs.id = Some(key);
    let card = surface.create_collapsible(
        &CollapsibleProps {
            header: headline,
            summary: target.clone(),
            badge,
            badge_tone,
            collapsed: !open,
        },
        &cs,
    );

    let title = match (tool.verb.as_deref().unwrap_or_default(), target.as_deref()) {
        ("delegate", Some(t)) => format!("子任务：{t}"),
        (_, Some(t)) => t.to_string(),
        (_, None) => tool.arguments.clone().unwrap_or_default(),
    };
    if !title.is_empty() {
        card.append_child(&ui::text(surface, &title, Tone::Secondary));
    }
    if !tool.media.is_empty() {
        card.append_child(&ui::text(
            surface,
            &format!("[{} 张参考图片]", tool.media.len()),
            Tone::Secondary,
        ));
    }
    let stdout = tool.output.as_deref().unwrap_or_default().trim_end();
    let stderr = tool.stderr.as_deref().unwrap_or_default().trim_end();
    if !stdout.is_empty() {
        let tone = if tool.status == ToolStatus::Failed {
            Tone::Warning
        } else {
            Tone::Secondary
        };
        for line in preview_lines(stdout, tool.tail_preview) {
            card.append_child(&ui::text(surface, &line, tone));
        }
    }
    if !stderr.is_empty() {
        for line in preview_lines(stderr, tool.tail_preview) {
            card.append_child(&ui::text(surface, &line, Tone::Error));
        }
    }
    if tool.status == ToolStatus::Unfinished {
        card.append_child(&ui::text(surface, "未完成", Tone::Warning));
    }

    if !open && tool.status == ToolStatus::Running && (!stdout.is_empty() || !stderr.is_empty()) {
        let wrapper = surface.create_box(&ui::col());
        wrapper.append_child(&card);
        for raw in [stdout, stderr] {
            for line in tool_tail_lines(raw) {
                wrapper.append_child(&ui::text_trunc(surface, &line, Tone::Secondary));
            }
        }
        wrapper
    } else {
        card
    }
}

pub fn tool_verdict(tool: &ToolPart, now_ms: i64) -> (Option<String>, Tone) {
    let mut parts = Vec::new();
    let live_ms = if tool.status == ToolStatus::Running {
        tool.started_at
            .as_deref()
            .and_then(parse_rfc3339_ms)
            .map(|since| now_ms - since)
    } else {
        None
    };
    let settled_ms = tool.elapsed_ms.map(|m| m as i64);
    if let Some(ms) = live_ms.filter(|ms| *ms > 0).or(settled_ms) {
        parts.push(format_elapsed(ms));
    }
    let (suffix, tone) = match tool.status {
        ToolStatus::Failed => (Some("✗"), Tone::Error),
        ToolStatus::TimedOut => (Some("已超时"), Tone::Warning),
        ToolStatus::Unfinished => (Some("未完成"), Tone::Warning),
        ToolStatus::Succeeded => (Some("✓"), Tone::Success),
        ToolStatus::Running => (None, Tone::Accent),
    };
    if let Some(s) = suffix {
        parts.push(s.to_string());
    }
    if !tool.media.is_empty() {
        parts.push(format!("{} 张图片", tool.media.len()));
    }
    if parts.is_empty() {
        (None, tone)
    } else {
        (Some(parts.join(" · ")), tone)
    }
}

pub fn preview_lines(text: &str, newest: bool) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let hidden = lines.len().saturating_sub(TOOL_PREVIEW_LINES);
    let mut rows = Vec::with_capacity(TOOL_PREVIEW_LINES + 2);
    if newest && hidden > 0 {
        rows.push(format!("… +{hidden} 条更早"));
    }
    let slice = if newest {
        &lines[hidden..]
    } else {
        &lines[..lines.len().min(TOOL_PREVIEW_LINES)]
    };
    rows.extend(slice.iter().map(|l| (*l).to_string()));
    if !newest && hidden > 0 {
        rows.push(format!("… +{hidden} 条更多"));
    }
    rows
}

pub fn tool_tail_lines(text: &str) -> Vec<String> {
    let whole = text.strip_suffix('\n').unwrap_or(text);
    if whole.is_empty() {
        return Vec::new();
    }
    let mut rows: Vec<&str> = whole
        .rsplit('\n')
        .take(TOOL_TAIL_LINES)
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    rows.reverse();
    rows.into_iter().map(|r| format!("    {r}")).collect()
}

fn build_report_row(
    surface: &Surface,
    row: &PromptView,
    open_activity: &HashMap<String, bool>,
) -> Node {
    let key = format!("{}:report", row.id);
    let open = open_activity.get(&key).copied().unwrap_or(false);
    let name = row
        .sender
        .as_ref()
        .map(|s| s.label.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("子任务");
    let mut cs = ui::col();
    cs.padding = ui::pad(2, 0);
    cs.id = Some(key);
    let card = surface.create_collapsible(
        &CollapsibleProps {
            header: "新进度汇报".to_string(),
            summary: Some(name.to_string()),
            badge: None,
            badge_tone: Tone::Muted,
            collapsed: !open,
        },
        &cs,
    );
    let text = collect_content_text(row);
    if !text.trim().is_empty() {
        card.append_child(&ui::text(surface, &text, Tone::Muted));
    }
    card
}

fn build_compaction_row(surface: &Surface, row: &PromptView) -> Node {
    let mut cs = ui::col();
    cs.gap = 1;
    let root = surface.create_box(&cs);
    let mut ds = ui::col();
    ds.fg = Tone::Accent;
    root.append_child(&surface.create_divider(Some("上下文压缩开始"), false, &ds));
    let text = collect_content_text(row);
    if !text.trim().is_empty() {
        let mut ms = ui::col();
        ms.padding = ui::pad(2, 0);
        root.append_child(&surface.create_markdown(&text, false, false, &ms));
    }
    if row.status == PromptStatus::Complete {
        root.append_child(&surface.create_divider(Some("上下文压缩完成"), false, &ds));
    }
    root
}

fn build_notice_row(surface: &Surface, row: &PromptView) -> Node {
    let root = surface.create_box(&ui::col());
    for part in &row.parts {
        match part {
            ChatPart::Notice(n) => root.append_child(&build_notice_part(surface, n)),
            ChatPart::Content(c) => {
                let mut ts = ui::col();
                ts.fg = Tone::Muted;
                ts.padding = ui::pad(2, 0);
                root.append_child(&surface.create_text(
                    &format!("  · {}", c.text),
                    crate::ride::ratatui::types::TextWrap::Wrap,
                    crate::ride::ratatui::types::TextAlign::Left,
                    &ts,
                ));
            }
            _ => {}
        }
    }
    root
}

fn build_notice_part(surface: &Surface, notice: &NoticePart) -> Node {
    let (text, tone) = match notice {
        NoticePart::Interrupted => ("! 运行已中断".to_string(), Tone::Warning),
        NoticePart::Failed(err) => (format!("! 错误：{err}"), Tone::Error),
    };
    let mut s = ui::col();
    s.padding = ui::pad(2, 0);
    surface.create_rich_text(
        &[ui::span_bold(&text, tone)],
        crate::ride::ratatui::types::TextWrap::Truncate,
        crate::ride::ratatui::types::TextAlign::Left,
        &s,
    )
}

fn collect_content_text(row: &PromptView) -> String {
    row.parts
        .iter()
        .filter_map(|p| match p {
            ChatPart::Content(c) => Some(c.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn thinking_elapsed_label(t: &ThinkingPart, writing: bool, now_ms: i64) -> Option<String> {
    let started = t.started_at.as_deref().and_then(parse_rfc3339_ms)?;
    match t.ended_at.as_deref().and_then(parse_rfc3339_ms) {
        Some(ended) => (ended >= started).then(|| format_elapsed(ended - started)),
        None if writing && !t.ended => {
            let ms = now_ms - started;
            (ms > 0).then(|| format_elapsed(ms))
        }
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_verdict_and_windowed_output_hide_raw_json() {
        let many_lines: Vec<String> = (1..=24).map(|i| format!("line-{i}")).collect();
        let tool = ToolPart {
            call_id: "c1".into(),
            name: "bash".into(),
            verb: Some("运行".into()),
            summary: Some("/Users/demo/project/file.rs".into()),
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

        let (headline, target) = tool_headline_and_target(&tool);
        assert_eq!(headline, "运行");
        assert!(target.is_some());
        let (badge, tone) = tool_verdict(&tool, 0);
        assert_eq!(tone, Tone::Success);
        assert!(
            badge
                .as_deref()
                .is_some_and(|b| b.contains("8.4s · ✓ · 1 张图片")),
            "{badge:?}"
        );
        let preview = preview_lines(tool.output.as_deref().unwrap(), tool.tail_preview);
        assert_eq!(preview[0], "… +8 条更早");
        assert_eq!(preview.last().map(String::as_str), Some("line-24"));
        assert!(!preview.iter().any(|l| l.contains("\"cmd\"")));
    }

    #[test]
    fn running_tool_trails_last_three_lines_with_live_timer() {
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
        let now_ms = parse_rfc3339_ms("2026-12-09T00:00:03.500Z").unwrap();
        let (badge, tone) = tool_verdict(&tool, now_ms);
        assert_eq!(tone, Tone::Accent);
        assert!(
            badge.as_deref().is_some_and(|b| b.contains("3.5s")),
            "{badge:?}"
        );
        let tail = tool_tail_lines(tool.output.as_deref().unwrap());
        assert_eq!(tail, vec!["    l3", "    l4", "    l5"]);
    }

    #[test]
    fn short_and_same_timestamp_thinking_shows_elapsed_label() {
        let sub_second = ThinkingPart {
            text: "quick thought".into(),
            started_at: Some("2026-12-18T11:35:01.100Z".into()),
            ended_at: Some("2026-12-18T11:35:01.450Z".into()),
            ended: true,
        };
        assert_eq!(
            thinking_elapsed_label(&sub_second, false, 0),
            Some("350ms".into())
        );

        let same_tick = ThinkingPart {
            text: "instant thought".into(),
            started_at: Some("2026-12-18T11:35:01Z".into()),
            ended_at: Some("2026-12-18T11:35:01Z".into()),
            ended: true,
        };
        assert_eq!(
            thinking_elapsed_label(&same_tick, false, 0),
            Some("1ms".into())
        );

        let settled_missing_end = ThinkingPart {
            text: "cut thought".into(),
            started_at: Some("2026-12-18T11:35:01Z".into()),
            ended_at: None,
            ended: true,
        };
        assert_eq!(
            thinking_elapsed_label(&settled_missing_end, false, i64::MAX),
            None
        );
    }
}
