//! Adaptive Stained Glass welcome & shortcut help card rendered via WIT `ride:ratatui@0.3.0`.

use crate::model::tildify;
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{Dimension, SurfaceTone, Tone};
use crate::ui;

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

pub fn welcome_lines(data: &HelpCard) -> [String; 4] {
    let ws_shown = if data.workspace.is_empty() {
        "未探测到工作目录".to_string()
    } else {
        tildify(&data.workspace)
    };
    [
        "* 欢迎使用 Ride！".to_string(),
        "输入 /help 查看说明，/new 开启新对话，/models 切换模型".to_string(),
        format!("目录  {ws_shown}"),
        format!("会话  {} · {}", data.agent_name, data.agent_model),
    ]
}

pub fn build(surface: &Surface, data: &HelpCard) -> Node {
    let lines = welcome_lines(data);

    let mut banner_s = ui::col();
    banner_s.bg = SurfaceTone::Header;
    banner_s.border = Some(ui::rounded_border(Tone::Accent));
    banner_s.padding = ui::pad(2, 1);
    banner_s.max_width = Some(74);
    let banner = surface.create_box(&banner_s);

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
    banner.append_child(&ui::text(surface, &lines[2], Tone::Secondary));
    banner.append_child(&ui::text(surface, &lines[3], Tone::Secondary));

    let mut root_s = ui::col();
    root_s.gap = 1;
    root_s.padding = ui::pad(2, 1);
    root_s.bg = SurfaceTone::Canvas;
    let root = surface.create_box(&root_s);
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

    #[test]
    fn help_card_includes_workspace_commands_and_shortcuts() {
        let card = HelpCard {
            workspace: "/tmp/proj".into(),
            agent_name: "默认".into(),
            agent_model: "gpt-5".into(),
            commands: vec![("/help".into(), "查看帮助".into())],
        };
        let lines = welcome_lines(&card);
        assert!(lines[0].contains("欢迎使用 Ride"));
        assert!(lines[2].contains("/tmp/proj"));
        assert!(lines[3].contains("默认 · gpt-5"));
        assert!(SHORTCUT_HINTS.iter().any(|h| h.contains("空输入按 ←")));
    }
}
