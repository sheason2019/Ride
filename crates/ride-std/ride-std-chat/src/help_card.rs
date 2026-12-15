//! Adaptive Stained Glass welcome & shortcut help card rendered inside `/chat`.

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_tui_widgets::text::{CONTENT_PAD, tildify};
use ride_tui_widgets::theme::WidgetTheme;
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpCard {
    pub workspace: String,
    pub agent_name: String,
    pub agent_model: String,
    pub commands: Vec<(String, String)>,
}

pub const SHORTCUT_HINTS: [&str; 9] = [
    "1. Enter — 发送消息；Shift+Enter / Ctrl+Enter / Ctrl+J — 换行。",
    "2. Ctrl+W — 删词；Ctrl+U — 删至行首；Ctrl+A / Ctrl+E — 行首 / 行尾。",
    "3. Alt+B / Alt+F — 按词移动；Ctrl+P / Ctrl+N — 上下移动行。",
    "4. ↑ / ↓ — 翻阅输入历史；空输入按 ↑ 撤回最新排队消息。",
    "5. Ctrl+V / Alt+V — 粘贴剪贴板图片；粘贴图片路径也可附带，空退格移除附件。",
    "6. 空输入按 ← — 切换工作区会话；Esc — 关闭菜单 / 中断回复 / 二次清空草稿。",
    "7. 空输入按 ↓（当子任务面板出现时）— 进入底部子任务树。",
    "8. F2 工作区 · F3 模型 · F4 人设 · Ctrl+K 命令面板 · Ctrl+D 守护进程页。",
    "9. 点击思考 / 工具 / 进度标题行可单独折叠或展开（或 Ctrl+T 切换最新项）。",
];

fn card_inner_width(rows: &[String], max_width: usize) -> usize {
    let cap = max_width.saturating_sub(6).max(24);
    rows.iter()
        .map(|r| UnicodeWidthStr::width(r.as_str()).max(1))
        .chain([46usize])
        .max()
        .unwrap_or(46)
        .min(cap)
        .clamp(24, 72)
}

pub fn lines(data: &HelpCard, width: usize, theme: &WidgetTheme) -> Vec<Line<'static>> {
    let width = width.max(20);
    let dim = Style::new().fg(theme.fg_secondary).bg(theme.bg);
    let muted = Style::new().fg(theme.muted).bg(theme.bg);
    let card_bg = Style::new().fg(theme.fg).bg(theme.card_header_bg);
    let card_muted = Style::new().fg(theme.muted).bg(theme.card_header_bg);
    let card_dim = Style::new().fg(theme.fg_secondary).bg(theme.card_header_bg);

    let ws_shown = if data.workspace.is_empty() {
        "未探测到工作目录".to_string()
    } else {
        tildify(&data.workspace)
    };
    let agent_line = format!("会话  {} · {}", data.agent_name, data.agent_model);
    let cwd_line = format!("目录  {ws_shown}");
    let title = "* 欢迎使用 Ride！";
    let subtitle = "输入 /help 查看说明，/new 开启新对话，/models 切换模型";
    let inner = card_inner_width(
        &[
            title.to_string(),
            subtitle.to_string(),
            cwd_line.clone(),
            agent_line.clone(),
        ],
        width,
    );

    let pad = " ".repeat(CONTENT_PAD);
    let card_row = |text: &str, style: Style| {
        let shown = ride_tui_widgets::text::clip_display_width(text, inner);
        let used = UnicodeWidthStr::width(shown.as_str());
        let right_pad = inner.saturating_sub(used);
        Line::from(vec![
            Span::styled(pad.clone(), Style::new().bg(theme.bg)),
            Span::styled("┃ ", Style::new().fg(theme.accent).bg(theme.card_header_bg)),
            Span::styled(shown, style),
            Span::styled(" ".repeat(right_pad + 1), style),
        ])
    };

    let mut out = vec![
        card_row(title, card_bg.bold()),
        card_row("", card_bg),
        card_row(subtitle, card_muted),
        card_row("", card_bg),
        card_row(&cwd_line, card_dim),
        card_row(&agent_line, card_dim),
        Line::from(Span::styled(" ".repeat(width), Style::new().bg(theme.bg))),
    ];

    let usage_w = data
        .commands
        .iter()
        .map(|(u, _)| UnicodeWidthStr::width(u.as_str()))
        .max()
        .unwrap_or(0);
    let tip = |text: &str, st: Style| {
        Line::from(vec![
            Span::styled(pad.clone(), Style::new().bg(theme.bg)),
            Span::styled(text.to_string(), st),
        ])
    };
    out.push(tip("※ 可用指令（输入 / 弹出补全）：", dim));
    for (usage, desc) in &data.commands {
        let gap = usage_w
            .saturating_sub(UnicodeWidthStr::width(usage.as_str()))
            .saturating_add(2);
        out.push(tip(&format!("{usage}{}{desc}", " ".repeat(gap)), muted));
    }
    out.push(Line::from(Span::styled(
        " ".repeat(width),
        Style::new().bg(theme.bg),
    )));
    out.push(tip("※ 常用快捷键：", dim));
    for hint in SHORTCUT_HINTS {
        out.push(tip(hint, muted));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(lines: &[Line<'_>]) -> String {
        lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn help_card_uses_theme_bg_and_mentions_left_arrow() {
        let card = HelpCard {
            workspace: "/tmp/proj".into(),
            agent_name: "默认".into(),
            agent_model: "gpt-5".into(),
            commands: vec![("/help".into(), "查看帮助".into())],
        };
        let light = WidgetTheme::LIGHT_DEFAULT;
        let out = lines(&card, 80, &light);
        let text = text_of(&out);
        assert!(text.contains("欢迎使用 Ride"), "{text}");
        assert!(text.contains("空输入按 ←"), "{text}");
        assert_eq!(out[0].spans[1].style.bg, Some(light.card_header_bg));
        assert_eq!(out.last().unwrap().spans[0].style.bg, Some(light.bg));
    }
}
