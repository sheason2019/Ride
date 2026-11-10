use ratatui::text::Line;

use crate::component::{compile, control_node};

/// A control as the view model names it; one this build does not know keeps
/// its wire name rather than reading as something else.
pub fn lines_of(action: &str, width: usize) -> Vec<Line<'static>> {
    compile(&control_node(action), width).lines
}
