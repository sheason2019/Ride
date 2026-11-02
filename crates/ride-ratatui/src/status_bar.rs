use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::session::{SessionInfo, SessionKind};
use crate::text::CONTENT_PAD;
use crate::theme::{BG, ERROR_FG, MUTED_FG};

pub fn render(
    frame: &mut Frame,
    area: Rect,
    cwd: &str,
    git_branch: Option<&str>,
    session: Option<&SessionInfo>,
    pending_model: Option<&str>,
    error: Option<&str>,
    resources: &str,
) {
    let width = area.width.max(1) as usize;
    let muted = Style::new().fg(MUTED_FG).bg(BG);
    let path = match git_branch {
        Some(branch) => format!("{cwd} ({branch})"),
        None => cwd.to_string(),
    };
    let (agent_label, status_label) = match session {
        Some(session) => (
            format!(
                "({}{}) {}",
                match session.kind() {
                    SessionKind::Narrator => "narrator: ",
                    SessionKind::Agent => "",
                },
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
        row_styles(&left, resources, width, left_style, muted),
    ];
    frame.render_widget(Paragraph::new(lines), area);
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
