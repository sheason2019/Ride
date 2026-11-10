use ratatui::text::Line;

use crate::component::{compaction_node, compile};

/// The summary a compaction replaced the history before it with, or is
/// replacing it with: it closes once `done`.
pub fn lines(text: &str, width: usize, done: bool) -> Vec<Line<'static>> {
    compile(&compaction_node(text, done), width).lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn the_rules_run_the_full_width() {
        let lines = lines("## Goal", 40, true);
        let text =
            |line: &Line<'_>| -> String { line.spans.iter().map(|s| s.content.as_ref()).collect() };
        let (first, last) = (text(&lines[0]), text(lines.last().unwrap()));
        assert_eq!(first.width(), 40, "{first:?}");
        assert_eq!(last.width(), 40, "{last:?}");
    }
}
