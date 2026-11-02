use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_runtime::ControlAction;

use crate::text::{CONTENT_PAD, wrapped};
use crate::theme::{BG, MUTED_FG};

/// What a control is called in the history and the inbox.
pub fn label(action: ControlAction) -> &'static str {
    match action {
        ControlAction::StoryStart => "story started",
        ControlAction::StoryContinue => "story continued",
        // A client names the move; the record only ever holds the stage it
        // settled into, so this is the label a stray advance would read as.
        ControlAction::StoryAdvance => "story advanced",
        ControlAction::ScriptUpdated => "script updated",
    }
}

/// The action a view names, when this build knows it.
pub fn from_name(action: &str) -> Option<ControlAction> {
    serde_json::from_value(serde_json::Value::String(action.to_string())).ok()
}

/// A control as the view model names it; one this build does not know keeps
/// its wire name rather than reading as something else.
pub fn lines_of(action: &str, width: usize) -> Vec<Line<'static>> {
    match from_name(action) {
        Some(action) => lines(action, width),
        None => say(action, width),
    }
}

/// A control the host sent: the row only says the story moved.
pub fn lines(action: ControlAction, width: usize) -> Vec<Line<'static>> {
    say(label(action), width)
}

fn say(text: &str, width: usize) -> Vec<Line<'static>> {
    let style = Style::new().fg(MUTED_FG).bg(BG);
    wrapped(text, width.saturating_sub(CONTENT_PAD).max(1), style, 0)
        .into_iter()
        .map(|l| {
            let mut spans = vec![Span::styled(" ".repeat(CONTENT_PAD), style)];
            spans.extend(l.spans);
            Line::from(spans)
        })
        .collect()
}
