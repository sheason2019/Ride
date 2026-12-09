//! Two-row subtle status bar below the composer.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_tui_widgets::text::{CONTENT_PAD, clip_display_width, tildify};
use ride_tui_widgets::theme::WidgetTheme;
use unicode_width::UnicodeWidthStr;

use crate::model::{AgentInfo, WorkspaceMeta, translate_agent_status};

pub struct StatusBarInput<'a> {
    pub workspace: &'a WorkspaceMeta,
    pub active_agent: Option<&'a AgentInfo>,
    pub pending_model: Option<&'a str>,
    pub last_error: Option<&'a str>,
    pub busy_sub_agents: usize,
    pub following_tail: bool,
}

pub fn render(buf: &mut Buffer, area: Rect, theme: &WidgetTheme, input: &StatusBarInput<'_>) {
    if area.height == 0 || area.width < 12 {
        return;
    }
    let w = area.width as usize;
    let muted = Style::new().fg(theme.muted).bg(theme.bg);
    let err_st = Style::new().fg(theme.error).bg(theme.bg);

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

    let row1 = status_row(&path_str, &agent_label, w, muted, muted);
    buf.set_line(area.x, area.y, &row1, area.width);

    if area.height > 1 {
        let (left2, left2_st) = match input.last_error {
            Some(err) => (err, err_st),
            None => (agent_status.as_str(), muted),
        };
        let right2 = if input.busy_sub_agents > 0 {
            format!("{} 个子任务", input.busy_sub_agents)
        } else if !input.following_tail {
            "已向上滚动".to_string()
        } else {
            String::new()
        };
        let row2 = status_row(left2, &right2, w, left2_st, muted);
        buf.set_line(area.x, area.y + 1, &row2, area.width);
    }
}

pub fn fill_rect(buf: &mut Buffer, area: Rect, bg: ratatui::style::Color) {
    let blank = " ".repeat(area.width as usize);
    let st = Style::new().bg(bg);
    for dy in 0..area.height {
        buf.set_stringn(area.x, area.y + dy, &blank, area.width as usize, st);
    }
}

fn status_row(
    left: &str,
    right: &str,
    width: usize,
    left_style: Style,
    right_style: Style,
) -> Line<'static> {
    let inner = width.saturating_sub(CONTENT_PAD + 1);
    let right_w = right.width();
    let left_cut = clip_display_width(left, inner.saturating_sub(right_w + 1));
    let sep = inner.saturating_sub(left_cut.width() + right_w).max(1);
    Line::from(vec![
        Span::styled(" ".repeat(CONTENT_PAD), right_style),
        Span::styled(left_cut, left_style),
        Span::styled(" ".repeat(sep), right_style),
        Span::styled(right.to_string(), right_style),
        Span::styled(" ", right_style),
    ])
}
