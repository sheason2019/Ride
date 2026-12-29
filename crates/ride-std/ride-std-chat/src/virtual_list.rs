//! Guest-side $O(\text{viewport})$ anchor-based virtualizer built over WIT
//! `overflow: hidden`, `set-scroll-offset`, and synchronous `measure`.

use std::collections::BTreeMap;

pub enum MountResult<T> {
    Mounted(T),
    /// Confirmed empty/absorbed row (real height 0, e.g. absorbed tool-result record).
    Skipped,
    /// Not yet cached; caller should fetch and re-sync.
    Missing,
}

enum RowHeight {
    Mounted(u16),
    Skipped,
    Missing,
}

pub trait VirtualDom<T> {
    fn mount_item(&mut self, idx: usize) -> MountResult<T>;
    fn measure_height(&mut self, item: &T, width: u16) -> u16;
    fn insert_before(&mut self, item: &T, next: Option<&T>);
    fn remove(&mut self, item: &T);
    fn set_scroll_y(&mut self, y: i32);
}

pub struct MountedSlot<T> {
    pub item: T,
    pub height: u16,
}

pub struct VirtualScroll<T> {
    pub total: usize,
    pub stick_to_bottom: bool,
    pub anchor_index: usize,
    pub anchor_offset: i32,
    pub overscan: usize,
    pub bottom_pad: u16,
    pub mounted: BTreeMap<usize, MountedSlot<T>>,
    pub last_vp: (u16, u16),
}

impl<T> Default for VirtualScroll<T> {
    fn default() -> Self {
        Self {
            total: 0,
            stick_to_bottom: true,
            anchor_index: 0,
            anchor_offset: 0,
            overscan: 3,
            bottom_pad: 0,
            mounted: BTreeMap::new(),
            last_vp: (0, 0),
        }
    }
}

impl<T> VirtualScroll<T> {
    pub fn reset(&mut self, total: usize, stick_to_bottom: bool, dom: &mut dyn VirtualDom<T>) {
        self.evict_all(dom);
        self.total = total;
        self.stick_to_bottom = stick_to_bottom;
        self.anchor_index = 0;
        self.anchor_offset = 0;
        if total == 0 {
            dom.set_scroll_y(0);
        }
    }

    pub fn evict_all(&mut self, dom: &mut dyn VirtualDom<T>) {
        for (_, slot) in std::mem::take(&mut self.mounted) {
            dom.remove(&slot.item);
        }
    }

    pub fn set_total(&mut self, total: usize, dom: &mut dyn VirtualDom<T>) {
        self.total = total;
        let stale: Vec<usize> = self
            .mounted
            .keys()
            .copied()
            .filter(|&k| k >= total)
            .collect();
        for idx in stale {
            if let Some(slot) = self.mounted.remove(&idx) {
                dom.remove(&slot.item);
            }
        }
        if total == 0 {
            self.anchor_index = 0;
            self.anchor_offset = 0;
            dom.set_scroll_y(0);
        } else if self.anchor_index >= total {
            self.anchor_index = total - 1;
            self.anchor_offset = 0;
        }
    }

    pub fn replace_mounted(
        &mut self,
        idx: usize,
        new_item: T,
        vp_w: u16,
        dom: &mut dyn VirtualDom<T>,
    ) {
        let h = dom.measure_height(&new_item, vp_w.max(1)).max(1);
        let next = self.mounted.range((idx + 1)..).next().map(|(_, s)| &s.item);
        dom.insert_before(&new_item, next);
        if let Some(old) = self.mounted.insert(
            idx,
            MountedSlot {
                item: new_item,
                height: h,
            },
        ) {
            dom.remove(&old.item);
        }
    }

    pub fn queue_scroll(&mut self, delta: i32) {
        if self.total == 0 {
            return;
        }
        if delta < 0 {
            self.stick_to_bottom = false;
        }
        if self.stick_to_bottom && delta >= 0 {
            return;
        }
        self.anchor_offset = self.anchor_offset.saturating_add(delta);
    }

    pub fn scroll_to_bottom(&mut self, vp_w: u16, vp_h: u16, dom: &mut dyn VirtualDom<T>) {
        self.stick_to_bottom = true;
        self.sync(vp_w, vp_h, dom);
    }

    pub fn sync(&mut self, vp_w: u16, vp_h: u16, dom: &mut dyn VirtualDom<T>) {
        if self.total == 0 {
            self.evict_all(dom);
            dom.set_scroll_y(0);
            return;
        }
        if vp_w == 0 || vp_h == 0 {
            return;
        }
        if self.last_vp.0 != vp_w {
            for slot in self.mounted.values_mut() {
                slot.height = dom.measure_height(&slot.item, vp_w).max(1);
            }
        }
        self.last_vp = (vp_w, vp_h);
        self.anchor_index = self.anchor_index.min(self.total - 1);

        if self.stick_to_bottom {
            self.sync_tail(vp_w, vp_h, dom);
            return;
        }

        if !self.normalize_anchor(vp_w, dom) {
            self.stick_to_bottom = true;
            self.sync_tail(vp_w, vp_h, dom);
            return;
        }

        let mut any_missing = false;
        let anchor_h = match self.ensure_mounted(self.anchor_index, vp_w, dom) {
            RowHeight::Mounted(h) => h as i32,
            RowHeight::Skipped => 0,
            RowHeight::Missing => {
                any_missing = true;
                0
            }
        };
        let mut covered = (anchor_h - self.anchor_offset).max(0) as usize;
        let mut missing_budget = (vp_h as usize).saturating_sub(covered).clamp(1, 8);
        let mut vis_end = self.anchor_index + 1;
        while vis_end < self.total && covered < vp_h as usize {
            match self.ensure_mounted(vis_end, vp_w, dom) {
                RowHeight::Mounted(h) => covered += h as usize,
                RowHeight::Skipped => {}
                RowHeight::Missing => {
                    any_missing = true;
                    missing_budget = missing_budget.saturating_sub(1);
                    if missing_budget == 0 {
                        vis_end += 1;
                        break;
                    }
                }
            }
            vis_end += 1;
        }

        let pad = (self.bottom_pad as usize).min((vp_h as usize).saturating_sub(1));
        if !any_missing && vis_end == self.total && covered + pad <= vp_h as usize {
            self.stick_to_bottom = true;
            self.sync_tail(vp_w, vp_h, dom);
            return;
        }

        let win_start = self.anchor_index.saturating_sub(self.overscan);
        let win_end = (vis_end + self.overscan).min(self.total);
        for idx in (win_start..self.anchor_index).rev() {
            self.ensure_mounted(idx, vp_w, dom);
        }
        for idx in vis_end..win_end {
            self.ensure_mounted(idx, vp_w, dom);
        }
        self.evict_outside(win_start, win_end, dom);

        let above_h: usize = (win_start..self.anchor_index)
            .filter_map(|i| self.mounted.get(&i).map(|s| s.height as usize))
            .sum();
        dom.set_scroll_y((above_h as i32 + self.anchor_offset).max(0));
    }

    fn sync_tail(&mut self, vp_w: u16, vp_h: u16, dom: &mut dyn VirtualDom<T>) {
        let mut covered = 0usize;
        let mut missing_budget = (vp_h as usize).clamp(1, 8);
        let mut vis_start = self.total;
        for idx in (0..self.total).rev() {
            match self.ensure_mounted(idx, vp_w, dom) {
                RowHeight::Mounted(h) => {
                    covered += h as usize;
                    vis_start = idx;
                    if covered >= vp_h as usize {
                        break;
                    }
                }
                RowHeight::Skipped => {
                    vis_start = idx;
                }
                RowHeight::Missing => {
                    vis_start = idx;
                    missing_budget = missing_budget.saturating_sub(1);
                    if missing_budget == 0 {
                        break;
                    }
                }
            }
        }
        let win_start = vis_start.saturating_sub(self.overscan);
        for idx in (win_start..vis_start).rev() {
            self.ensure_mounted(idx, vp_w, dom);
        }
        self.evict_outside(win_start, self.total, dom);

        let total_mounted_h: usize = (win_start..self.total)
            .filter_map(|i| self.mounted.get(&i).map(|s| s.height as usize))
            .sum();
        let pad = (self.bottom_pad as usize).min((vp_h as usize).saturating_sub(1));
        let scroll_y = if total_mounted_h > 0 {
            (total_mounted_h + pad).saturating_sub(vp_h as usize)
        } else {
            0
        };
        dom.set_scroll_y(scroll_y as i32);

        let mut acc = 0usize;
        self.anchor_index = win_start;
        self.anchor_offset = 0;
        for idx in win_start..self.total {
            let Some(slot) = self.mounted.get(&idx) else {
                continue;
            };
            let h = slot.height as usize;
            if acc + h > scroll_y {
                self.anchor_index = idx;
                self.anchor_offset = (scroll_y - acc) as i32;
                break;
            }
            acc += h;
        }
    }

    fn normalize_anchor(&mut self, vp_w: u16, dom: &mut dyn VirtualDom<T>) -> bool {
        while self.anchor_offset < 0 {
            if self.anchor_index == 0 {
                self.anchor_offset = 0;
                return true;
            }
            let prev = self.anchor_index - 1;
            match self.ensure_mounted(prev, vp_w, dom) {
                RowHeight::Mounted(h) => {
                    self.anchor_index = prev;
                    self.anchor_offset += h as i32;
                }
                RowHeight::Skipped => {
                    self.anchor_index = prev;
                }
                RowHeight::Missing => {
                    return true;
                }
            }
        }
        loop {
            match self.ensure_mounted(self.anchor_index, vp_w, dom) {
                RowHeight::Mounted(h) => {
                    let h = h as i32;
                    if self.anchor_offset < h {
                        return true;
                    }
                    if self.anchor_index + 1 >= self.total {
                        return false;
                    }
                    self.anchor_offset -= h;
                    self.anchor_index += 1;
                }
                RowHeight::Skipped => {
                    if self.anchor_index + 1 >= self.total {
                        return false;
                    }
                    self.anchor_index += 1;
                }
                RowHeight::Missing => {
                    return true;
                }
            }
        }
    }

    fn ensure_mounted(&mut self, idx: usize, vp_w: u16, dom: &mut dyn VirtualDom<T>) -> RowHeight {
        if let Some(slot) = self.mounted.get(&idx) {
            return RowHeight::Mounted(slot.height);
        }
        let item = match dom.mount_item(idx) {
            MountResult::Mounted(item) => item,
            MountResult::Skipped => return RowHeight::Skipped,
            MountResult::Missing => return RowHeight::Missing,
        };
        let height = dom.measure_height(&item, vp_w).max(1);
        let next = self.mounted.range((idx + 1)..).next().map(|(_, s)| &s.item);
        dom.insert_before(&item, next);
        self.mounted.insert(idx, MountedSlot { item, height });
        RowHeight::Mounted(height)
    }

    fn evict_outside(&mut self, start: usize, end: usize, dom: &mut dyn VirtualDom<T>) {
        let stale: Vec<usize> = self
            .mounted
            .keys()
            .copied()
            .filter(|&k| k < start || k >= end)
            .collect();
        for idx in stale {
            if let Some(slot) = self.mounted.remove(&idx) {
                dom.remove(&slot.item);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeDom {
        heights: Vec<u16>,
        cached: Option<Vec<bool>>,
        missing: Vec<usize>,
        children: Vec<(usize, u64)>,
        next_gen: u64,
        scroll_y: i32,
        mount_calls: usize,
    }

    impl FakeDom {
        fn new(heights: Vec<u16>) -> Self {
            Self {
                heights,
                cached: None,
                missing: Vec::new(),
                children: Vec::new(),
                next_gen: 1,
                scroll_y: 0,
                mount_calls: 0,
            }
        }

        fn with_cache(heights: Vec<u16>, cached: Vec<bool>) -> Self {
            Self {
                cached: Some(cached),
                ..Self::new(heights)
            }
        }

        fn visible_rows(&self, vp_h: u16) -> Vec<(usize, u16)> {
            let mut rows = Vec::new();
            for &(idx, _) in &self.children {
                for r in 0..self.heights[idx] {
                    rows.push((idx, r));
                }
            }
            let start = self.scroll_y.max(0) as usize;
            let end = (start + vp_h as usize).min(rows.len());
            rows[start.min(end)..end].to_vec()
        }
    }

    impl VirtualDom<(usize, u64)> for FakeDom {
        fn mount_item(&mut self, idx: usize) -> MountResult<(usize, u64)> {
            self.mount_calls += 1;
            if self
                .cached
                .as_ref()
                .is_some_and(|c| !c.get(idx).copied().unwrap_or(false))
            {
                self.missing.push(idx);
                return MountResult::Missing;
            }
            if idx >= self.heights.len() || self.heights[idx] == 0 {
                return MountResult::Skipped;
            }
            let id = (idx, self.next_gen);
            self.next_gen += 1;
            MountResult::Mounted(id)
        }

        fn measure_height(&mut self, item: &(usize, u64), width: u16) -> u16 {
            let base = self.heights[item.0];
            if width < 40 {
                base.saturating_mul(2)
            } else {
                base
            }
        }

        fn insert_before(&mut self, item: &(usize, u64), next: Option<&(usize, u64)>) {
            match next.and_then(|n| self.children.iter().position(|x| x == n)) {
                Some(pos) => self.children.insert(pos, *item),
                None => self.children.push(*item),
            }
        }

        fn remove(&mut self, item: &(usize, u64)) {
            self.children.retain(|x| x != item);
        }

        fn set_scroll_y(&mut self, y: i32) {
            self.scroll_y = y;
        }
    }

    #[test]
    fn tail_pinning_mounts_only_viewport_plus_overscan_for_large_list() {
        let mut dom = FakeDom::new(vec![3; 10_000]);
        let mut vs = VirtualScroll::default();
        vs.reset(10_000, true, &mut dom);
        vs.sync(80, 10, &mut dom);
        // 10 rows / 3 per item = 4 visible items (9996..10000) + 3 overscan = 7 items.
        assert_eq!(dom.mount_calls, 7);
        assert_eq!(
            dom.children.iter().map(|c| c.0).collect::<Vec<_>>(),
            (9993..10_000).collect::<Vec<_>>()
        );
        assert_eq!(vs.anchor_index, 9996);
        assert_eq!(vs.anchor_offset, 2);
        assert_eq!(dom.visible_rows(10).len(), 10);
        assert_eq!(dom.visible_rows(10)[0], (9996, 2));
        assert_eq!(dom.visible_rows(10)[9], (9999, 2));
    }

    #[test]
    fn variable_height_row_scroll_clamps_top_and_resticks_bottom() {
        let mut dom = FakeDom::new(vec![4, 2, 5, 3, 6]);
        let mut vs = VirtualScroll {
            overscan: 1,
            ..Default::default()
        };
        vs.reset(5, true, &mut dom);
        vs.sync(80, 7, &mut dom);
        // Tail 7 rows: item 4 (6 rows) + last row of item 3 (row 2).
        assert_eq!(
            dom.visible_rows(7),
            vec![(3, 2), (4, 0), (4, 1), (4, 2), (4, 3), (4, 4), (4, 5)]
        );

        // Scroll up 5 rows across item boundary (3->2->1): top should be (2, 2).
        vs.queue_scroll(-5);
        vs.sync(80, 7, &mut dom);
        assert!(!vs.stick_to_bottom);
        assert_eq!(vs.anchor_index, 2);
        assert_eq!(vs.anchor_offset, 2);
        assert_eq!(dom.visible_rows(7)[0], (2, 2));

        // Scroll way past top: clamps cleanly at (0, 0).
        vs.queue_scroll(-100);
        vs.sync(80, 7, &mut dom);
        assert_eq!((vs.anchor_index, vs.anchor_offset), (0, 0));
        assert_eq!(dom.visible_rows(7)[0], (0, 0));

        // Scroll down past bottom: auto re-sticks to bottom with zero empty gap.
        vs.queue_scroll(100);
        vs.sync(80, 7, &mut dom);
        assert!(vs.stick_to_bottom);
        assert_eq!(dom.visible_rows(7).last().copied(), Some((4, 5)));
    }

    #[test]
    fn unpinned_viewport_preserves_anchor_when_item_above_grows_and_remeasures_on_resize() {
        let mut dom = FakeDom::new(vec![3, 3, 3, 3, 3, 3]);
        let mut vs = VirtualScroll {
            overscan: 1,
            ..Default::default()
        };
        vs.reset(6, false, &mut dom);
        vs.anchor_index = 2;
        vs.anchor_offset = 1;
        vs.sync(80, 5, &mut dom);
        assert_eq!(dom.visible_rows(5)[0], (2, 1));

        // Item 1 (above anchor 2) expands from 3 to 5 rows; anchor stays at (2, 1).
        dom.heights[1] = 5;
        let MountResult::Mounted(fresh_node) = dom.mount_item(1) else {
            panic!("expected mounted");
        };
        vs.replace_mounted(1, fresh_node, 80, &mut dom);
        vs.sync(80, 5, &mut dom);
        assert_eq!((vs.anchor_index, vs.anchor_offset), (2, 1));
        assert_eq!(dom.visible_rows(5)[0], (2, 1));

        // Narrowing viewport (< 40) doubles measured heights and re-syncs cleanly.
        vs.sync(30, 5, &mut dom);
        assert_eq!(vs.mounted[&2].height, 6);
    }

    #[test]
    fn lazy_unfetched_rows_preserve_exact_scroll_offset_without_top_jitter() {
        let mut dom =
            FakeDom::with_cache(vec![6, 5, 4, 4, 4], vec![false, false, true, true, true]);
        let mut vs = VirtualScroll {
            overscan: 1,
            ..Default::default()
        };
        vs.reset(5, false, &mut dom);
        vs.anchor_index = 2;
        vs.anchor_offset = 1;
        vs.sync(80, 6, &mut dom);

        // Scroll up 3 rows past row 2 into unfetched row 1 (real height 5):
        // must not decrement anchor_index or consume offset using fake height 1.
        dom.missing.clear();
        vs.queue_scroll(-3);
        vs.sync(80, 6, &mut dom);
        assert_eq!((vs.anchor_index, vs.anchor_offset), (2, -2));
        assert!(dom.missing.contains(&1), "{:?}", dom.missing);
        assert!(dom.scroll_y >= 0);

        // Once row 1 arrives in cache, anchor resolves cleanly to (1, 3).
        dom.cached.as_mut().unwrap()[1] = true;
        dom.missing.clear();
        vs.sync(80, 6, &mut dom);
        assert_eq!((vs.anchor_index, vs.anchor_offset), (1, 3));
        assert_eq!(dom.scroll_y, 3);

        // Cold sync_tail on 1,000 unfetched rows stays bounded instead of fetching all 1,000.
        let mut cold = FakeDom::with_cache(vec![3; 1_000], vec![false; 1_000]);
        let mut cold_vs = VirtualScroll::default();
        cold_vs.reset(1_000, true, &mut cold);
        cold_vs.sync(80, 20, &mut cold);
        assert!(
            cold.missing.len() <= 12,
            "got {} missing",
            cold.missing.len()
        );
    }

    #[test]
    fn skipped_absorbed_rows_have_zero_height_and_never_block_scroll() {
        // Rows 1 and 2 are absorbed tool-result rows (height 0).
        let mut dom = FakeDom::new(vec![4, 0, 0, 6]);
        let mut vs = VirtualScroll {
            overscan: 1,
            ..Default::default()
        };
        vs.reset(4, true, &mut dom);
        vs.sync(80, 5, &mut dom);
        assert_eq!((vs.anchor_index, vs.anchor_offset), (3, 1));

        // Scrolling up 3 rows crosses absorbed rows 2 & 1 into row 0 at offset 2.
        vs.queue_scroll(-3);
        vs.sync(80, 5, &mut dom);
        assert_eq!((vs.anchor_index, vs.anchor_offset), (0, 2));
        assert_eq!(dom.scroll_y, 2);

        // Scrolling far past top clamps at (0, 0), and scrolling back down responds immediately.
        vs.queue_scroll(-50);
        vs.sync(80, 5, &mut dom);
        assert_eq!((vs.anchor_index, vs.anchor_offset), (0, 0));
        assert_eq!(dom.scroll_y, 0);

        vs.queue_scroll(3);
        vs.sync(80, 5, &mut dom);
        assert_eq!((vs.anchor_index, vs.anchor_offset), (0, 3));
        assert_eq!(dom.scroll_y, 3);
    }

    #[test]
    fn bottom_pad_leaves_breathing_row_at_tail_and_resticks_smoothly() {
        let mut dom = FakeDom::new(vec![4, 6]);
        let mut vs = VirtualScroll {
            overscan: 1,
            bottom_pad: 1,
            ..Default::default()
        };
        vs.reset(2, true, &mut dom);
        vs.sync(80, 7, &mut dom);
        // 10 total content rows + 1 bottom pad in 7-row viewport => scroll_y = 4:
        // shows 6 content rows + 1 blank bottom breathing row.
        assert!(vs.stick_to_bottom);
        assert_eq!(dom.scroll_y, 4);
        assert_eq!(dom.visible_rows(7).len(), 6);
        assert_eq!(dom.visible_rows(7)[0], (1, 0));
        assert_eq!(dom.visible_rows(7)[5], (1, 5));

        // Scrolling up 1 row uses the full 7-row viewport without prematurely resticking.
        vs.queue_scroll(-1);
        vs.sync(80, 7, &mut dom);
        assert!(!vs.stick_to_bottom);
        assert_eq!(dom.scroll_y, 3);
        assert_eq!(dom.visible_rows(7).len(), 7);
        assert_eq!(dom.visible_rows(7)[0], (0, 3));

        // Scrolling back down 1 row resticks smoothly with the 1-row breathing gap.
        vs.queue_scroll(1);
        vs.sync(80, 7, &mut dom);
        assert!(vs.stick_to_bottom);
        assert_eq!(dom.scroll_y, 4);
        assert_eq!(dom.visible_rows(7).len(), 6);
    }
}
