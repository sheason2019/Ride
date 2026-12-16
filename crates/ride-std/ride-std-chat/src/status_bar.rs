//! Two-row subtle status bar below the composer via WIT `ride:ratatui@0.3.0`.

use crate::model::{AgentInfo, WorkspaceMeta, tildify, translate_agent_status};
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{Dimension, Justify, SurfaceTone, TextAlign, TextWrap, Tone};
use crate::ui;

pub struct StatusBarInput<'a> {
    pub workspace: &'a WorkspaceMeta,
    pub active_agent: Option<&'a AgentInfo>,
    pub pending_model: Option<&'a str>,
    pub last_error: Option<&'a str>,
    pub busy_sub_agents: usize,
    pub following_tail: bool,
}

pub struct StatusBarNodes {
    pub root: Node,
    left1: Node,
    right1: Node,
    left2: Node,
    right2: Node,
}

impl StatusBarNodes {
    pub fn mount(surface: &Surface) -> Self {
        let mut root_s = ui::col();
        root_s.height = Dimension::Cells(2);
        root_s.padding = ui::pad(2, 0);
        root_s.bg = SurfaceTone::Canvas;
        let root = surface.create_box(&root_s);

        let mut r_s = ui::row();
        r_s.justify_content = Justify::SpaceBetween;
        r_s.height = Dimension::Cells(1);

        let row1 = surface.create_box(&r_s);
        let left1 = ui::text_trunc(surface, "", Tone::Muted);
        let right1 = ui::text(surface, "", Tone::Muted);
        row1.append_child(&left1);
        row1.append_child(&right1);

        let row2 = surface.create_box(&r_s);
        let left2 = ui::text_trunc(surface, "", Tone::Muted);
        let right2 = ui::text(surface, "", Tone::Muted);
        row2.append_child(&left2);
        row2.append_child(&right2);

        root.append_child(&row1);
        root.append_child(&row2);

        Self {
            root,
            left1,
            right1,
            left2,
            right2,
        }
    }

    pub fn update(&self, input: &StatusBarInput<'_>) {
        let cwd = input
            .workspace
            .workspace_dir
            .as_deref()
            .map(tildify)
            .unwrap_or_default();
        let path_str = match (cwd.is_empty(), &input.workspace.git_branch) {
            (false, Some(branch)) => format!("{cwd} ({branch})"),
            (false, None) => cwd,
            (true, Some(branch)) => format!("({branch})"),
            (true, None) => String::new(),
        };

        let (agent_label, agent_status) = match input.active_agent {
            Some(a) => {
                let model = a.model.as_deref().unwrap_or("未设置");
                let status = a
                    .status_label
                    .as_deref()
                    .unwrap_or_else(|| translate_agent_status(&a.state_label));
                (format!("({}) {model}", a.name), status.to_string())
            }
            None => (
                format!("(新会话) {}", input.pending_model.unwrap_or("未设置")),
                String::new(),
            ),
        };

        let (l2_txt, l2_tone) = match input.last_error {
            Some(err) => (err.to_string(), Tone::Error),
            None => (agent_status, Tone::Muted),
        };
        let r2_txt = if input.busy_sub_agents > 0 {
            format!("{} 个子任务", input.busy_sub_agents)
        } else if !input.following_tail {
            "已向上滚动".to_string()
        } else {
            String::new()
        };

        self.left1
            .set_text(&path_str, TextWrap::Truncate, TextAlign::Left);
        self.right1
            .set_text(&agent_label, TextWrap::Wrap, TextAlign::Left);
        let mut l2_s = ui::col();
        l2_s.fg = l2_tone;
        self.left2.set_style(&l2_s);
        self.left2
            .set_text(&l2_txt, TextWrap::Truncate, TextAlign::Left);
        self.right2
            .set_text(&r2_txt, TextWrap::Wrap, TextAlign::Left);
    }
}
