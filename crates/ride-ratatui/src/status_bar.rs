use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::session::SessionInfo;
use crate::text::CONTENT_PAD;
use crate::theme::{BG, ERROR_FG, MUTED_FG};

/// What the two rows below the composer say: where this client stands, which
/// conversation it has open, and how much of its work is running elsewhere.
pub struct Bar<'a> {
    pub cwd: &'a str,
    pub git_branch: Option<&'a str>,
    pub session: Option<&'a SessionInfo>,
    pub pending_model: Option<&'a str>,
    pub error: Option<&'a str>,
    pub busy_agents: usize,
}

pub fn render(frame: &mut Frame, area: Rect, bar: Bar<'_>) {
    let Bar {
        cwd,
        git_branch,
        session,
        pending_model,
        error,
        busy_agents,
    } = bar;
    let width = area.width.max(1) as usize;
    let muted = Style::new().fg(MUTED_FG).bg(BG);
    let path = match git_branch {
        Some(branch) => format!("{cwd} ({branch})"),
        None => cwd.to_string(),
    };
    let (agent_label, status_label) = match session {
        Some(session) => (
            format!(
                "({}) {}",
                session.name(),
                session.model().unwrap_or("(not set)"),
            ),
            session.status_label(),
        ),
        None => (
            format!("(new) {}", pending_model.unwrap_or("(not set)")),
            String::new(),
        ),
    };
    let (left, left_style) = match error {
        Some(error) => (error.to_string(), Style::new().fg(ERROR_FG).bg(BG)),
        None => (status_label, muted),
    };
    let lines = vec![
        row(&path, &agent_label, width, muted),
        row_styles(&left, &agent_count(busy_agents), width, left_style, muted),
    ];
    frame.render_widget(Paragraph::new(lines), area);
}

/// How many sub-agents are running, beside the status the second row carries.
fn agent_count(busy: usize) -> String {
    match busy {
        0 => String::new(),
        1 => "1 agent".to_string(),
        n => format!("{n} agents"),
    }
}

/// One row `width` wide: `left` after the pad, `right` against the right
/// edge with a space after it. A row too narrow for both cuts `left`.
fn row(left: &str, right: &str, width: usize, style: Style) -> Line<'static> {
    row_styles(left, right, width, style, style)
}

fn row_styles(
    left: &str,
    right: &str,
    width: usize,
    left_style: Style,
    right_style: Style,
) -> Line<'static> {
    let inner = width.saturating_sub(CONTENT_PAD + 1);
    let right_w = right.width();
    let left = cut(left, inner.saturating_sub(right_w + 1));
    let sep = inner.saturating_sub(left.width() + right_w).max(1);
    Line::from(vec![
        Span::styled(" ".repeat(CONTENT_PAD), right_style),
        Span::styled(left, left_style),
        Span::styled(" ".repeat(sep), right_style),
        Span::styled(right.to_string(), right_style),
        Span::styled(" ", right_style),
    ])
}

/// The start of `text` that fits in `max` columns.
fn cut(text: &str, max: usize) -> String {
    let mut used = 0;
    text.chars()
        .take_while(|c| {
            used += unicode_width::UnicodeWidthChar::width(*c).unwrap_or(0);
            used <= max
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn a_row_puts_its_right_part_against_the_edge_and_cuts_its_left_first() {
        let style = Style::new();
        let fits = text(&row("ctx 3k", "CPU 0%", 20, style));
        assert_eq!(fits.width(), 20);
        assert!(fits.ends_with("CPU 0% "), "{fits:?}");
        assert!(fits.trim_start().starts_with("ctx 3k"), "{fits:?}");

        let narrow = text(&row("a long left part", "CPU 0%", 16, style));
        assert!(narrow.ends_with("CPU 0% "), "{narrow:?}");
        assert!(narrow.width() <= 16, "{narrow:?}");
    }
}
