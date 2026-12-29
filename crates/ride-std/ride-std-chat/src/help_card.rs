//! Adaptive Stained Glass welcome & shortcut help card rendered via WIT `ride:ratatui@0.1.2`.

use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{Dimension, Style, Tone};
use crate::ui;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpCard {
    pub welcome_meta: Option<String>,
    pub agent_name: String,
    pub agent_model: String,
    pub commands: Vec<(String, String)>,
}

pub const SHORTCUT_HINTS: [&str; 9] = [
    "1. Enter — 发送消息；Shift+Enter / Ctrl+Enter / Ctrl+J — 换行。",
    "2. Ctrl+W — 删词；Ctrl+U — 删至行首；Ctrl+A / Ctrl+E — 行首 / 行尾。",
    "3. Alt+B / Alt+F — 按词移动；Ctrl+P / Ctrl+N — 上下移动行。",
    "4. ↑ / ↓ — 翻阅输入历史；空输入按 ↑ 撤回最新排队消息。",
    "5. Ctrl+V / Alt+V — 粘贴剪贴板图片；空退格移除附件。",
    "6. 空输入按 ← — 切换工作区会话；Esc — 关闭菜单 / 中断回复 / 二次清空草稿。",
    "7. 空输入按 ↓（当底部面板出现时）— 切换焦点到底部扩展面板。",
    "8. F2 会话列表 · F3 模型 · Ctrl+D / Alt+0 控制台 · Alt+W 关闭标签页。",
    "9. 点击折叠卡片标题行可单独展开或收起（或 Ctrl+T 切换最新项）。",
];

pub fn welcome_lines(data: &HelpCard) -> Vec<String> {
    let mut lines = vec![
        "* 欢迎使用 Ride！".to_string(),
        "输入 /help 查看说明，/new 开启新对话，/models 切换模型，/config 模块配置".to_string(),
    ];
    if let Some(meta) = data
        .welcome_meta
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(meta.to_string());
    }
    lines.push(format!("会话  {} · {}", data.agent_name, data.agent_model));
    lines
}

fn banner_style() -> Style {
    let mut s = ui::col();
    s.border = Some(ui::rounded_border(Tone::Accent));
    s.padding = ui::pad(2, 1);
    s.max_width = Some(74);
    s
}

fn root_style() -> Style {
    let mut s = ui::col();
    s.gap = 1;
    s.padding = ui::pad(1, 1);
    s
}

pub fn build(surface: &Surface, data: &HelpCard) -> Node {
    let lines = welcome_lines(data);
    let banner = surface.create_box(&banner_style());

    let mut hdr_s = ui::col();
    hdr_s.fg = Tone::Default;
    hdr_s.bold = true;
    banner.append_child(&surface.create_text(
        &lines[0],
        crate::ride::ratatui::types::TextWrap::Wrap,
        crate::ride::ratatui::types::TextAlign::Left,
        &hdr_s,
    ));
    banner.append_child(&ui::text(surface, &lines[1], Tone::Muted));
    for line in &lines[2..] {
        banner.append_child(&ui::text(surface, line, Tone::Secondary));
    }

    let root = surface.create_box(&root_style());
    root.append_child(&banner);

    if !data.commands.is_empty() {
        let cmds_box = surface.create_box(&ui::col());
        cmds_box.append_child(&ui::text(
            surface,
            "※ 可用指令（输入 / 弹出补全）：",
            Tone::Secondary,
        ));
        for (usage, desc) in &data.commands {
            let mut rs = ui::row();
            rs.gap = 2;
            let row = surface.create_box(&rs);
            let mut us = ui::col();
            us.fg = Tone::Accent;
            us.width = Dimension::Cells(20);
            row.append_child(&surface.create_text(
                usage,
                crate::ride::ratatui::types::TextWrap::Wrap,
                crate::ride::ratatui::types::TextAlign::Left,
                &us,
            ));
            row.append_child(&ui::text(surface, desc, Tone::Muted));
            cmds_box.append_child(&row);
        }
        root.append_child(&cmds_box);
    }

    let hints_box = surface.create_box(&ui::col());
    hints_box.append_child(&ui::text(surface, "※ 常用快捷键：", Tone::Secondary));
    for hint in SHORTCUT_HINTS {
        hints_box.append_child(&ui::text(surface, hint, Tone::Muted));
    }
    root.append_child(&hints_box);
    root
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::ratatui::types::SurfaceTone;

    #[test]
    fn welcome_card_styles_inherit_parent_background() {
        assert_eq!(banner_style().bg, SurfaceTone::Transparent);
        assert_eq!(root_style().bg, SurfaceTone::Transparent);
    }

    #[test]
    fn help_card_omits_meta_line_when_no_extension_contributes_one() {
        let empty = HelpCard {
            welcome_meta: None,
            agent_name: "默认".into(),
            agent_model: "gpt-5".into(),
            commands: vec![("/help".into(), "查看帮助".into())],
        };
        let lines = welcome_lines(&empty);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("欢迎使用 Ride"));
        assert!(lines[2].contains("默认 · gpt-5"));

        let with_meta = HelpCard {
            welcome_meta: Some("目录  ~/proj".into()),
            ..empty
        };
        let meta_lines = welcome_lines(&with_meta);
        assert_eq!(meta_lines.len(), 4);
        assert_eq!(meta_lines[2], "目录  ~/proj");
    }
}
