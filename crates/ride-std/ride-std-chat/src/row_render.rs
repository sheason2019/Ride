//! Direct WIT `ride:ratatui@0.1.2` node builders for `PromptView` rows inside `/chat`.
//!
//! Pure slot renderer: displays badges, localized tool titles, generic output
//! sections, and folded cards without knowing about any specific extension.

use std::collections::HashMap;

use crate::config_schema::pick_i18n;
use crate::model::{
    BadgeTone, ChatPart, FoldedPart, NoticePart, PromptRole, PromptStatus, PromptView,
    ThinkingPart, ToolPart, ToolStatus, format_badges, now_utc_ms,
};
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{CollapsibleProps, Dimension, Spacing, Tone};
use crate::ui;

pub const TOOL_PREVIEW_LINES: usize = 16;
pub const TOOL_TAIL_LINES: usize = 3;

fn turn_padding() -> Spacing {
    Spacing {
        top: 1,
        right: 0,
        bottom: 0,
        left: 0,
    }
}

fn body_indent(left: u16) -> Spacing {
    Spacing {
        top: 0,
        right: 1,
        bottom: 0,
        left,
    }
}

fn tone_of(tone: BadgeTone) -> Tone {
    match tone {
        BadgeTone::Muted => Tone::Muted,
        BadgeTone::Accent => Tone::Accent,
        BadgeTone::Success => Tone::Success,
        BadgeTone::Warning => Tone::Warning,
        BadgeTone::Error => Tone::Error,
    }
}

pub fn part_key(row_id: &str, idx: usize, part: &ChatPart) -> Option<String> {
    match part {
        ChatPart::Thinking(_) => Some(format!("{row_id}:t:{idx}")),
        ChatPart::Tool(_) => Some(format!("{row_id}:tool:{idx}")),
        ChatPart::Folded(_) => Some(format!("{row_id}:fold:{idx}")),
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
        PromptRole::User => (build_user_row(surface, row, now_ms), HashMap::new()),
        PromptRole::Assistant => build_assistant_row(surface, row, open_activity, now_ms),
        PromptRole::Compaction => (build_compaction_row(surface, row), HashMap::new()),
        PromptRole::Notice | PromptRole::Other => (build_notice_row(surface, row), HashMap::new()),
    }
}

fn build_user_row(surface: &Surface, row: &PromptView, now_ms: i64) -> Node {
    let mut root_s = ui::col();
    root_s.width = Dimension::Percent(100.0);
    root_s.padding = turn_padding();
    let root = surface.create_box(&root_s);
    if let Some(badge_line) = format_badges(&row.badges, now_ms) {
        let mut bs = ui::col();
        bs.fg = Tone::User;
        bs.padding = body_indent(3);
        root.append_child(&surface.create_text(
            &badge_line,
            crate::ride::ratatui::types::TextWrap::Wrap,
            crate::ride::ratatui::types::TextAlign::Left,
            &bs,
        ));
    }
    let text = collect_content_text(row);
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        let mut rs = ui::row();
        rs.gap = 1;
        rs.padding = ui::pad(1, 0);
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
        let label = if trimmed.is_empty() && idx == 0 {
            "◆ [图片]"
        } else {
            "  [图片]"
        };
        let mut is = ui::col();
        is.fg = Tone::Muted;
        is.padding = ui::pad(1, 0);
        root.append_child(&surface.create_text(
            label,
            crate::ride::ratatui::types::TextWrap::Wrap,
            crate::ride::ratatui::types::TextAlign::Left,
            &is,
        ));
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
    root_s.width = Dimension::Percent(100.0);
    root_s.padding = turn_padding();
    root_s.gap = 1;
    let root = surface.create_box(&root_s);
    let mut md_nodes = HashMap::new();

    if let Some(badge_line) = format_badges(&row.badges, now_ms) {
        let mut bs = ui::col();
        bs.fg = Tone::Muted;
        bs.padding = body_indent(3);
        root.append_child(&surface.create_text(
            &badge_line,
            crate::ride::ratatui::types::TextWrap::Wrap,
            crate::ride::ratatui::types::TextAlign::Left,
            &bs,
        ));
    }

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
                    rs.padding = ui::pad(1, 0);
                    let wrapper = surface.create_box(&rs);
                    wrapper.append_child(&ui::text(surface, "●", Tone::Default));
                    wrapper.append_child(md_ref);
                    wrapper
                } else {
                    let mut cs = ui::col();
                    cs.padding = body_indent(3);
                    let wrapper = surface.create_box(&cs);
                    wrapper.append_child(md_ref);
                    wrapper
                }
            }
            ChatPart::Thinking(t) => {
                build_thinking_node(surface, t, key.unwrap(), opened, streaming, now_ms)
            }
            ChatPart::Tool(tool) => build_tool_node(surface, tool, key.unwrap(), opened, now_ms),
            ChatPart::Folded(fold) => {
                build_folded_node(surface, fold, key.unwrap(), opened, now_ms)
            }
            ChatPart::Video(v) => {
                let mut ts = ui::col();
                ts.fg = Tone::Accent;
                ts.padding = body_indent(3);
                surface.create_text(
                    &format!("[视频] {} ({})", v.alt, v.url),
                    crate::ride::ratatui::types::TextWrap::Wrap,
                    crate::ride::ratatui::types::TextAlign::Left,
                    &ts,
                )
            }
            ChatPart::File(f) => {
                let mut ts = ui::col();
                ts.fg = Tone::Accent;
                ts.padding = body_indent(3);
                surface.create_text(
                    &format!("[文件] {} ({})", f.name, f.url),
                    crate::ride::ratatui::types::TextWrap::Wrap,
                    crate::ride::ratatui::types::TextAlign::Left,
                    &ts,
                )
            }
            ChatPart::Notice(n) => build_notice_part(surface, n),
        };
        root.append_child(&node);
    }

    if row.status == PromptStatus::Interrupted {
        let mut ts = ui::col();
        ts.fg = Tone::Warning;
        ts.padding = body_indent(3);
        root.append_child(&surface.create_text(
            "[已中断]",
            crate::ride::ratatui::types::TextWrap::Wrap,
            crate::ride::ratatui::types::TextAlign::Left,
            &ts,
        ));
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
    let badge = format_badges(&t.badges, now_ms);
    let badge_tone = if streaming && !t.ended {
        Tone::Accent
    } else {
        Tone::Muted
    };
    let mut cs = ui::col();
    cs.padding = ui::pad(1, 0);
    cs.id = Some(key);
    let card = surface.create_collapsible(
        &CollapsibleProps {
            header: "思考".to_string(),
            summary: None,
            badge,
            badge_tone,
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
    let running = tool.status == ToolStatus::Running;
    let headline = if running {
        tool.running_label
            .as_deref()
            .map(|d| pick_i18n(d, &tool.running_label_i18n, "zh"))
            .or_else(|| {
                tool.label
                    .as_deref()
                    .map(|d| pick_i18n(d, &tool.label_i18n, "zh"))
            })
    } else {
        tool.label
            .as_deref()
            .map(|d| pick_i18n(d, &tool.label_i18n, "zh"))
    }
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| {
        if tool.name.is_empty() {
            "工具".to_string()
        } else {
            tool.name.clone()
        }
    });
    let target = tool
        .summary
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| tool.location.as_deref().filter(|s| !s.is_empty()))
        .map(str::to_string);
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
    cs.padding = ui::pad(1, 0);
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

    let title = target
        .or_else(|| tool.arguments.clone())
        .unwrap_or_default();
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
    for sec in &tool.sections {
        let trimmed = sec.text.trim_end();
        if trimmed.is_empty() {
            continue;
        }
        let tone = if sec.tone == BadgeTone::Muted && tool.status == ToolStatus::Failed {
            Tone::Warning
        } else if sec.tone == BadgeTone::Muted {
            Tone::Secondary
        } else {
            tone_of(sec.tone)
        };
        for line in preview_lines(trimmed, tool.tail_preview) {
            card.append_child(&ui::text(surface, &line, tone));
        }
    }
    if tool.status == ToolStatus::Unfinished {
        card.append_child(&ui::text(surface, "未完成", Tone::Warning));
    }

    let preview = tool.preview.as_deref().unwrap_or_default().trim_end();
    if !open && tool.status == ToolStatus::Running && !preview.is_empty() {
        let wrapper = surface.create_box(&ui::col());
        wrapper.append_child(&card);
        for line in tool_tail_lines(preview) {
            wrapper.append_child(&ui::text_trunc(surface, &line, Tone::Secondary));
        }
        wrapper
    } else {
        card
    }
}

pub fn tool_verdict(tool: &ToolPart, now_ms: i64) -> (Option<String>, Tone) {
    let mut parts = Vec::new();
    if let Some(badge_text) = format_badges(&tool.badges, now_ms) {
        parts.push(badge_text);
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
    rows.into_iter().map(|r| format!("   {r}")).collect()
}

fn build_folded_node(
    surface: &Surface,
    fold: &FoldedPart,
    key: String,
    open: bool,
    now_ms: i64,
) -> Node {
    let header = pick_i18n(&fold.header, &fold.header_i18n, "zh");
    let badge = format_badges(&fold.badges, now_ms);
    let mut cs = ui::col();
    cs.padding = ui::pad(1, 0);
    cs.id = Some(key);
    let card = surface.create_collapsible(
        &CollapsibleProps {
            header,
            summary: fold.summary.clone(),
            badge,
            badge_tone: Tone::Muted,
            collapsed: !open,
        },
        &cs,
    );
    if !fold.text.trim().is_empty() {
        card.append_child(&ui::text(surface, &fold.text, Tone::Muted));
    }
    card
}

fn build_compaction_row(surface: &Surface, row: &PromptView) -> Node {
    let mut cs = ui::col();
    cs.width = Dimension::Percent(100.0);
    cs.padding = turn_padding();
    cs.gap = 1;
    let root = surface.create_box(&cs);
    let mut ds = ui::col();
    ds.fg = Tone::Secondary;
    root.append_child(&surface.create_divider(Some("上下文压缩开始"), false, &ds));
    let text = collect_content_text(row);
    if !text.trim().is_empty() {
        let mut ms = ui::col();
        ms.padding = body_indent(3);
        root.append_child(&surface.create_markdown(&text, false, false, &ms));
    }
    if row.status == PromptStatus::Complete {
        root.append_child(&surface.create_divider(Some("上下文压缩完成"), false, &ds));
    }
    root
}

fn build_notice_row(surface: &Surface, row: &PromptView) -> Node {
    let mut root_s = ui::col();
    root_s.width = Dimension::Percent(100.0);
    root_s.padding = turn_padding();
    let root = surface.create_box(&root_s);
    for part in &row.parts {
        match part {
            ChatPart::Notice(n) => root.append_child(&build_notice_part(surface, n)),
            ChatPart::Content(c) => {
                let mut ts = ui::col();
                ts.fg = Tone::Muted;
                ts.padding = body_indent(3);
                root.append_child(&surface.create_text(
                    &format!("· {}", c.text),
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
    s.padding = body_indent(3);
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::model::{SlotBadge, ToolDisplayStyle, ToolSection};

    #[test]
    fn tool_headline_and_verdict_use_self_describing_meta_and_badges() {
        let tool = ToolPart {
            call_id: "c1".into(),
            name: "runner".into(),
            icon: Some("terminal".into()),
            label: Some("Command".into()),
            label_i18n: BTreeMap::from([("zh".into(), "运行".into())]),
            running_label: Some("Running".into()),
            running_label_i18n: BTreeMap::from([("zh".into(), "运行中".into())]),
            summary: Some("/tmp/file.rs".into()),
            location: None,
            display_style: ToolDisplayStyle::Path,
            tail_preview: true,
            arguments: None,
            media: vec!["asset:a.png".into()],
            preview: Some("line-1\nline-2\nline-3\nline-4".into()),
            sections: vec![ToolSection {
                label: "stdout".into(),
                text: "ok".into(),
                tone: BadgeTone::Muted,
            }],
            badges: vec![SlotBadge {
                text: Some("8.4s".into()),
                live_since_ms: None,
                tone: BadgeTone::Muted,
            }],
            status: ToolStatus::Succeeded,
        };
        let (headline, target) = tool_headline_and_target(&tool);
        assert_eq!(headline, "运行");
        assert!(target.is_some());
        let (badge, tone) = tool_verdict(&tool, 0);
        assert_eq!(tone, Tone::Success);
        assert_eq!(badge.as_deref(), Some("8.4s · ✓ · 1 张图片"));
        assert_eq!(
            tool_tail_lines(tool.preview.as_deref().unwrap()),
            vec!["   line-2", "   line-3", "   line-4"]
        );
    }

    fn empty_tool_part(call_id: &str, name: &str, status: ToolStatus) -> ToolPart {
        ToolPart {
            call_id: call_id.into(),
            name: name.into(),
            icon: None,
            label: None,
            label_i18n: BTreeMap::new(),
            running_label: None,
            running_label_i18n: BTreeMap::new(),
            summary: None,
            location: None,
            display_style: ToolDisplayStyle::Code,
            tail_preview: false,
            arguments: None,
            media: Vec::new(),
            preview: None,
            sections: Vec::new(),
            badges: Vec::new(),
            status,
        }
    }

    #[test]
    fn empty_badges_render_no_time_text() {
        let tool = empty_tool_part("c2", "custom", ToolStatus::Running);
        assert_eq!(tool_verdict(&tool, 9_999_999), (None, Tone::Accent));
    }
}
