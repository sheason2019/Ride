use ratatui::style::Style;
use ratatui::text::Line;

use crate::text::{CONTENT_PAD, with_edge, wrapped};
use crate::theme::{BG, MUTED_FG};

/// A control as the view model names it; one this build does not know keeps
/// its wire name rather than reading as something else.
pub fn lines_of(action: &str, width: usize) -> Vec<Line<'static>> {
    let text = match action {
        "story_start" => "story started",
        "story_continue" => "story continued",
        "story_advance" => "story advanced",
        "script_updated" => "script updated",
        other => other,
    };
    let style = Style::new().fg(MUTED_FG).bg(BG);
    with_edge(
        wrapped(text, width.saturating_sub(CONTENT_PAD).max(1), style, 0),
        style,
    )
}
