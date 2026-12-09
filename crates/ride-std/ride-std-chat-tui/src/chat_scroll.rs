//! Row-anchored viewport scrolling (`(top_row, lines_from_top)`).

use std::ops::Range;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChatScroll {
    top_row: Option<usize>,
    lines_from_top: usize,
    cached_top_line: usize,
}

impl ChatScroll {
    pub fn scroll(
        &mut self,
        delta: i32,
        total_lines: usize,
        height: usize,
        ordered: &[(usize, Range<usize>)],
        at_newest: bool,
    ) {
        if total_lines == 0 || height == 0 {
            self.cached_top_line = 0;
            return;
        }
        let max_top = total_lines.saturating_sub(height);
        let top_line = self.resolve_top(total_lines, height, ordered);
        let new_top = if delta > 0 {
            top_line.saturating_sub(delta as usize)
        } else {
            (top_line + (-delta) as usize).min(max_top)
        };

        if at_newest && new_top >= max_top {
            self.top_row = None;
            self.lines_from_top = 0;
            self.cached_top_line = max_top;
            return;
        }
        self.anchor_line(new_top.min(max_top), ordered);
    }

    pub fn anchor_line(&mut self, line: usize, ordered: &[(usize, Range<usize>)]) {
        let idx = ordered.partition_point(|(_, range)| range.end <= line);
        if let Some((row, range)) = ordered.get(idx) {
            self.top_row = Some(*row);
            self.lines_from_top = line.saturating_sub(range.start);
        } else {
            self.top_row = None;
            self.lines_from_top = 0;
        }
        self.cached_top_line = line;
    }

    pub fn recompute_top_line(
        &mut self,
        total_lines: usize,
        height: usize,
        ordered: &[(usize, Range<usize>)],
    ) {
        self.cached_top_line = self.resolve_top(total_lines, height, ordered);
    }

    pub fn resolve_top(
        &self,
        total_lines: usize,
        height: usize,
        ordered: &[(usize, Range<usize>)],
    ) -> usize {
        if total_lines == 0 || height == 0 {
            return 0;
        }
        let max_top = total_lines.saturating_sub(height);
        match self.top_row {
            Some(row) => resolve_row_line(ordered, row, self.lines_from_top)
                .map(|top| top.min(max_top))
                .unwrap_or(max_top),
            None => max_top,
        }
    }

    pub fn top_line(&self) -> usize {
        self.cached_top_line
    }

    pub fn top_row_id(&self) -> Option<usize> {
        self.top_row
    }

    pub fn is_following(&self) -> bool {
        self.top_row.is_none()
    }

    pub fn stick_to_bottom(&mut self) {
        self.top_row = None;
        self.lines_from_top = 0;
    }
}

fn resolve_row_line(
    ordered: &[(usize, Range<usize>)],
    top_row: usize,
    lines_from_top: usize,
) -> Option<usize> {
    let at = ordered.partition_point(|(key, _)| *key < top_row);
    let (_, range) = ordered.get(at).filter(|(key, _)| *key == top_row)?;
    Some(range.start + lines_from_top.min(range.len().saturating_sub(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_anchors_and_survives_streaming_growth_below() {
        let mut ordered = vec![(0, 0..5), (1, 5..12), (2, 12..18)];
        let mut s = ChatScroll::default();
        s.recompute_top_line(18, 6, &ordered);
        assert!(s.is_following());
        assert_eq!(s.top_line(), 12);

        // Scroll up 4 lines: anchors inside row 1 (line 8 -> row 1, offset 3).
        s.scroll(4, 18, 6, &ordered, true);
        assert!(!s.is_following());
        assert_eq!(s.top_row_id(), Some(1));
        assert_eq!(s.top_line(), 8);

        // Row 2 grows by 10 streaming lines (total 18 -> 28). Anchor on row 1 holds steady at line 8!
        ordered[2].1 = 12..28;
        s.recompute_top_line(28, 6, &ordered);
        assert_eq!(s.top_line(), 8);

        // Scroll down past bottom re-follows when at_newest=true.
        s.scroll(-100, 28, 6, &ordered, true);
        assert!(s.is_following());
        assert_eq!(s.top_line(), 22);
    }

    #[test]
    fn anchor_adjusts_when_row_above_expands() {
        let mut ordered = vec![(0, 0..3), (1, 3..10), (2, 10..20)];
        let mut s = ChatScroll::default();
        s.scroll(5, 20, 6, &ordered, true);
        assert_eq!(s.top_row_id(), Some(1));
        assert_eq!(s.top_line(), 9);

        // Row 0 expands by 4 lines; row 1 shifts from 3..10 to 7..14.
        // Anchored line stays at row 1's relative offset (6 -> line 13) so visible content doesn't jump!
        ordered = vec![(0, 0..7), (1, 7..14), (2, 14..24)];
        s.recompute_top_line(24, 6, &ordered);
        assert_eq!(s.top_line(), 13);
    }
}
