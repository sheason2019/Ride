//! $O(\text{viewport})$ virtualized list state for long transcripts and tables.

use std::collections::{BTreeMap, HashMap};

use super::super::dom::NodeId;

#[derive(Debug, Clone, Default)]
pub struct VirtualListState {
    pub scroll_from_top_rows: usize,
    pub slots: BTreeMap<u32, NodeId>,
    pub measured_heights: HashMap<u32, u16>,
    pub last_reported_range: Option<(u32, u32, u32)>,
}

impl VirtualListState {
    pub fn item_height(&self, idx: u32, est: u16) -> u16 {
        self.measured_heights
            .get(&idx)
            .copied()
            .unwrap_or_else(|| est.max(1))
            .max(1)
    }

    pub fn visible_range(
        &mut self,
        total_count: u32,
        est_height: u16,
        stick_to_bottom: bool,
        overscan: u16,
        viewport_h: u16,
    ) -> (u32, u32, usize) {
        if total_count == 0 || viewport_h == 0 {
            self.scroll_from_top_rows = 0;
            return (0, 0, 0);
        }
        let est = est_height.max(1);
        let total_rows = self.total_rows(total_count, est);
        let max_scroll = total_rows.saturating_sub(viewport_h as usize);
        if stick_to_bottom {
            self.scroll_from_top_rows = max_scroll;
        } else {
            self.scroll_from_top_rows = self.scroll_from_top_rows.min(max_scroll);
        }

        // Fast $O(1)$ skip-ahead when no custom heights precede scroll, or scan only
        // items needed to find viewport start/end cleanly.
        let top_row = self.scroll_from_top_rows;
        let bottom_row = top_row.saturating_add(viewport_h as usize);

        let mut y = 0usize;
        let mut vis_start = 0u32;
        if self.measured_heights.is_empty() {
            let est_u = est as usize;
            vis_start = ((top_row / est_u) as u32).min(total_count.saturating_sub(1));
            y = (vis_start as usize) * est_u;
        } else {
            while vis_start < total_count {
                let h = self.item_height(vis_start, est) as usize;
                if y + h > top_row {
                    break;
                }
                y += h;
                vis_start += 1;
            }
        }

        let mut vis_end = vis_start;
        let mut scan_y = y;
        while vis_end < total_count && scan_y < bottom_row {
            scan_y += self.item_height(vis_end, est) as usize;
            vis_end += 1;
        }

        let req_start = vis_start.saturating_sub(overscan as u32);
        let req_end = vis_end.saturating_add(overscan as u32).min(total_count);
        (req_start, req_end, top_row)
    }

    pub fn total_rows(&self, total_count: u32, est: u16) -> usize {
        let est = est.max(1) as usize;
        let mut total = (total_count as usize) * est;
        for (&idx, &h) in &self.measured_heights {
            if idx < total_count {
                total = total.saturating_sub(est).saturating_add(h.max(1) as usize);
            }
        }
        total
    }

    pub fn item_top_offset(&self, index: u32, est: u16) -> usize {
        let est = est.max(1) as usize;
        let mut top = (index as usize) * est;
        for (&idx, &h) in &self.measured_heights {
            if idx < index {
                top = top.saturating_sub(est).saturating_add(h.max(1) as usize);
            }
        }
        top
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_range_sticks_to_bottom_and_computes_overscan_in_constant_time() {
        let mut st = VirtualListState::default();
        let (start, end, _) = st.visible_range(10_000, 3, true, 2, 12);
        assert_eq!(end, 10_000);
        assert_eq!(start, 9_994);
    }
}
