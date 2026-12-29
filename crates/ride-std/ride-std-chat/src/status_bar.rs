//! Two-row subtle status bar below the composer via WIT `ride:ratatui@0.1.2`.

use crate::model::AgentView;
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{Dimension, Justify, SurfaceTone, TextAlign, TextWrap, Tone};
use crate::state::ModelStatus;
use crate::ui;

pub struct StatusBarInput<'a> {
    pub primary_meta: Option<&'a str>,
    pub secondary_meta: Option<&'a str>,
    pub active_agent: Option<&'a AgentView>,
    pub pending_model: Option<&'a str>,
    pub model_status: ModelStatus,
    pub last_error: Option<&'a str>,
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
        root_s.padding = ui::pad(1, 0);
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
        let (path_str, agent_label, right1_tone, l2_txt, l2_tone, r2_txt) =
            resolve_status_lines(input);

        self.left1
            .set_text(path_str, TextWrap::Truncate, TextAlign::Left);
        let mut r1_s = ui::col();
        r1_s.fg = right1_tone;
        self.right1.set_style(&r1_s);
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

fn resolve_status_lines<'a>(
    input: &'a StatusBarInput<'_>,
) -> (&'a str, String, Tone, String, Tone, String) {
    let path_str = input.primary_meta.unwrap_or_default();

    let (scope_name, model_name) = match input.active_agent {
        Some(a) => (a.name.as_str(), a.model.as_deref()),
        None => ("新会话", input.pending_model),
    };
    let (agent_label, right1_tone) = match input.model_status {
        ModelStatus::Invalid => (
            format!("({scope_name}) {} [模型不可用]", model_name.unwrap_or("")),
            Tone::Error,
        ),
        ModelStatus::NoModels => (format!("({scope_name}) 无可用模型"), Tone::Warning),
        ModelStatus::Missing => (format!("({scope_name}) 未选择模型"), Tone::Warning),
        ModelStatus::Valid | ModelStatus::Loading => (
            format!("({scope_name}) {}", model_name.unwrap_or("未选择模型")),
            Tone::Muted,
        ),
    };

    let (l2_txt, l2_tone) = if let Some(err) = input.last_error {
        (err.to_string(), Tone::Error)
    } else if let Some(err) = input.active_agent.and_then(|a| a.failed.as_deref()) {
        (format!("失败：{err}"), Tone::Error)
    } else if let Some(status) = input
        .active_agent
        .map(|a| a.status_label.as_str())
        .filter(|s| !s.is_empty())
    {
        (status.to_string(), Tone::Muted)
    } else {
        (String::new(), Tone::Muted)
    };
    let r2_txt = input.secondary_meta.unwrap_or_default().to_string();

    (path_str, agent_label, right1_tone, l2_txt, l2_tone, r2_txt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::sample_agent;

    #[test]
    fn row2_shows_usage_or_error_without_duplicating_answering_status() {
        let mut answering = sample_agent("a1", "demo", "answering");
        answering.model = Some("glm-5.4".into());
        answering.status_label.clear();
        let (_, _, _, l2, tone, r2) = resolve_status_lines(&StatusBarInput {
            primary_meta: Some("/repo (main)"),
            secondary_meta: None,
            active_agent: Some(&answering),
            pending_model: None,
            model_status: ModelStatus::Valid,
            last_error: None,
        });
        assert_eq!(l2, "");
        assert_eq!(tone, Tone::Muted);
        assert_eq!(r2, "");

        answering.status_label = "↑1.2k ↓340 · 4.5k/128k".into();
        let (_, _, _, l2, tone, r2) = resolve_status_lines(&StatusBarInput {
            primary_meta: Some("/repo (main)"),
            secondary_meta: Some("2 agents"),
            active_agent: Some(&answering),
            pending_model: None,
            model_status: ModelStatus::Valid,
            last_error: None,
        });
        assert_eq!(l2, "↑1.2k ↓340 · 4.5k/128k");
        assert_eq!(tone, Tone::Muted);
        assert_eq!(r2, "2 agents");

        answering.failed = Some("boom".into());
        let (_, _, _, l2, tone, _) = resolve_status_lines(&StatusBarInput {
            primary_meta: Some("/repo (main)"),
            secondary_meta: None,
            active_agent: Some(&answering),
            pending_model: None,
            model_status: ModelStatus::Valid,
            last_error: None,
        });
        assert_eq!(l2, "失败：boom");
        assert_eq!(tone, Tone::Error);
    }
}
