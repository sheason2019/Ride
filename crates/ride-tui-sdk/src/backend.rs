//! Virtual `ratatui::backend::Backend` that collects incremental cell diffs
//! into [`FramePatch`] updates and guards CJK double-width right boundaries.

use core::fmt;
use std::convert::Infallible;

use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::{Position, Rect, Size};
use unicode_width::UnicodeWidthStr;

use crate::types::{CellUpdate, FramePatch, encode_color};

/// Error type for [`VirtualBackend`] (infallible in-memory rendering).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualBackendError;

impl fmt::Display for VirtualBackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("virtual backend error")
    }
}

impl core::error::Error for VirtualBackendError {}

impl From<Infallible> for VirtualBackendError {
    fn from(value: Infallible) -> Self {
        match value {}
    }
}

/// Offscreen cell-buffer backend for `ratatui::Terminal` inside a WASM guest.
#[derive(Debug, Clone)]
pub struct VirtualBackend {
    width: u16,
    height: u16,
    buffer: Buffer,
    dirty_cells: Vec<CellUpdate>,
    force_full: bool,
    cursor: (u16, u16),
    cursor_visible: bool,
}

impl VirtualBackend {
    pub fn new(width: u16, height: u16) -> Self {
        let buffer = Buffer::empty(Rect::new(0, 0, width, height));
        Self {
            width,
            height,
            buffer,
            dirty_cells: Vec::new(),
            force_full: true,
            cursor: (0, 0),
            cursor_visible: false,
        }
    }

    pub fn size_tuple(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    pub fn buffer(&self) -> &Buffer {
        &self.buffer
    }

    /// Resizes the virtual viewport and marks the next frame for a full redraw.
    pub fn resize(&mut self, width: u16, height: u16) {
        if self.width == width && self.height == height {
            return;
        }
        self.width = width;
        self.height = height;
        self.buffer = Buffer::empty(Rect::new(0, 0, width, height));
        self.dirty_cells.clear();
        self.force_full = true;
        if self.cursor.0 >= width || self.cursor.1 >= height {
            self.cursor_visible = false;
        }
    }

    /// Consumes the pending cell updates (or full buffer if `force_full` or resized/cleared)
    /// into a [`FramePatch`].
    pub fn take_patch(&mut self, force_full: bool, capturing_text_input: bool) -> FramePatch {
        let full_redraw = self.force_full || force_full;
        self.force_full = false;

        let cells = if full_redraw {
            self.dirty_cells.clear();
            let mut full = Vec::with_capacity((self.width as usize) * (self.height as usize));
            for y in 0..self.height {
                let mut x = 0u16;
                while x < self.width {
                    let cell = &self.buffer[(x, y)];
                    let (update, advance) = cell_update_with_advance(x, y, cell, self.width);
                    full.push(update);
                    x = x.saturating_add(advance);
                }
            }
            full
        } else {
            std::mem::take(&mut self.dirty_cells)
        };

        let cursor = self
            .cursor_visible
            .then_some(self.cursor)
            .filter(|&(cx, cy)| cx < self.width && cy < self.height);

        FramePatch {
            width: self.width,
            height: self.height,
            full_redraw,
            cursor,
            capturing_text_input,
            cells,
        }
    }

    fn reset_cell_at(&mut self, x: u16, y: u16) {
        if x >= self.width || y >= self.height {
            return;
        }
        self.buffer[(x, y)].reset();
        if !self.force_full {
            self.dirty_cells
                .push(cell_update_from_cell(x, y, &self.buffer[(x, y)], " "));
        }
    }
}

fn cell_update_from_cell(x: u16, y: u16, cell: &Cell, symbol: &str) -> CellUpdate {
    CellUpdate {
        x,
        y,
        symbol: symbol.to_string(),
        fg: encode_color(cell.fg),
        bg: encode_color(cell.bg),
        modifiers: cell.modifier.bits(),
    }
}

fn cell_update_with_advance(x: u16, y: u16, cell: &Cell, width: u16) -> (CellUpdate, u16) {
    let raw_sym = cell.symbol();
    let display_w = UnicodeWidthStr::width(raw_sym).max(1) as u16;
    if display_w >= 2 && x.saturating_add(1) >= width {
        (cell_update_from_cell(x, y, cell, " "), 1)
    } else {
        (cell_update_from_cell(x, y, cell, raw_sym), display_w)
    }
}

impl Backend for VirtualBackend {
    type Error = VirtualBackendError;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        for (x, y, cell) in content {
            if x >= self.width || y >= self.height {
                continue;
            }
            let display_w = UnicodeWidthStr::width(cell.symbol()).max(1) as u16;
            if display_w >= 2 && x.saturating_add(1) >= self.width {
                let mut clipped = cell.clone();
                clipped.set_symbol(" ");
                self.buffer[(x, y)] = clipped;
                if !self.force_full {
                    self.dirty_cells
                        .push(cell_update_from_cell(x, y, &self.buffer[(x, y)], " "));
                }
                continue;
            }

            self.buffer[(x, y)] = cell.clone();
            if display_w >= 2 {
                let end = x.saturating_add(display_w).min(self.width);
                for trail_x in (x + 1)..end {
                    self.buffer[(trail_x, y)].reset();
                }
            }
            if !self.force_full {
                self.dirty_cells.push(cell_update_from_cell(
                    x,
                    y,
                    cell,
                    self.buffer[(x, y)].symbol(),
                ));
            }
        }
        Ok(())
    }

    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.cursor_visible = false;
        Ok(())
    }

    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.cursor_visible = true;
        Ok(())
    }

    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        Ok(Position::new(self.cursor.0, self.cursor.1))
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        let pos = position.into();
        self.cursor = (pos.x, pos.y);
        Ok(())
    }

    fn clear(&mut self) -> Result<(), Self::Error> {
        self.buffer.reset();
        self.dirty_cells.clear();
        self.force_full = true;
        Ok(())
    }

    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        match clear_type {
            ClearType::All => return self.clear(),
            ClearType::AfterCursor => {
                let (cx, cy) = self.cursor;
                for y in cy..self.height {
                    let start_x = if y == cy { cx } else { 0 };
                    for x in start_x..self.width {
                        self.reset_cell_at(x, y);
                    }
                }
            }
            ClearType::BeforeCursor => {
                let (cx, cy) = self.cursor;
                for y in 0..=cy.min(self.height.saturating_sub(1)) {
                    let end_x = if y == cy {
                        cx.saturating_add(1).min(self.width)
                    } else {
                        self.width
                    };
                    for x in 0..end_x {
                        self.reset_cell_at(x, y);
                    }
                }
            }
            ClearType::CurrentLine => {
                let cy = self.cursor.1;
                if cy < self.height {
                    for x in 0..self.width {
                        self.reset_cell_at(x, cy);
                    }
                }
            }
            ClearType::UntilNewLine => {
                let (cx, cy) = self.cursor;
                if cy < self.height {
                    for x in cx..self.width {
                        self.reset_cell_at(x, cy);
                    }
                }
            }
        }
        Ok(())
    }

    fn size(&self) -> Result<Size, Self::Error> {
        Ok(Size::new(self.width, self.height))
    }

    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        Ok(WindowSize {
            columns_rows: Size::new(self.width, self.height),
            pixels: Size::ZERO,
        })
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::{Line, Span};
    use ratatui::widgets::Paragraph;

    use crate::types::decode_color;

    #[test]
    fn incremental_dirty_diff_emits_only_changed_cells() {
        let mut terminal = Terminal::new(VirtualBackend::new(20, 4)).unwrap();

        terminal
            .draw(|frame| {
                frame.render_widget(Paragraph::new("hello world"), frame.area());
            })
            .unwrap();
        let first = terminal.backend_mut().take_patch(false, false);
        assert!(first.full_redraw);
        assert_eq!(first.cells.len(), 20 * 4);

        // Unchanged second frame produces zero dirty cells.
        terminal
            .draw(|frame| {
                frame.render_widget(Paragraph::new("hello world"), frame.area());
            })
            .unwrap();
        let second = terminal.backend_mut().take_patch(false, false);
        assert!(!second.full_redraw);
        assert!(second.cells.is_empty());

        // Changing a single character emits only that cell.
        terminal
            .draw(|frame| {
                frame.render_widget(Paragraph::new("hello WorlD"), frame.area());
            })
            .unwrap();
        let third = terminal.backend_mut().take_patch(false, true);
        assert!(!third.full_redraw);
        assert!(third.capturing_text_input);
        assert_eq!(third.cells.len(), 2);
        assert_eq!((third.cells[0].x, third.cells[0].y), (6, 0));
        assert_eq!(third.cells[0].symbol, "W");
        assert_eq!((third.cells[1].x, third.cells[1].y), (10, 0));
        assert_eq!(third.cells[1].symbol, "D");
    }

    #[test]
    fn cjk_wide_glyphs_skip_continuation_cells_and_clip_right_edge() {
        let mut terminal = Terminal::new(VirtualBackend::new(5, 2)).unwrap();

        terminal
            .draw(|frame| {
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        "中A文",
                        Style::new()
                            .fg(Color::Rgb(10, 20, 30))
                            .bg(Color::Blue)
                            .add_modifier(Modifier::BOLD),
                    ))),
                    frame.area(),
                );
            })
            .unwrap();
        let patch = terminal.backend_mut().take_patch(false, false);
        assert!(patch.full_redraw);
        let row0: Vec<&CellUpdate> = patch.cells.iter().filter(|c| c.y == 0).collect();
        // "中" (x=0, width 2 -> skips x=1), "A" (x=2), "文" (x=3, width 2 -> skips x=4)
        assert_eq!(row0.len(), 3);
        assert_eq!((row0[0].x, row0[0].symbol.as_str()), (0, "中"));
        assert_eq!((row0[1].x, row0[1].symbol.as_str()), (2, "A"));
        assert_eq!((row0[2].x, row0[2].symbol.as_str()), (3, "文"));
        assert_eq!(decode_color(row0[0].fg), Color::Rgb(10, 20, 30));
        assert_eq!(decode_color(row0[0].bg), Color::Blue);
        assert_eq!(
            Modifier::from_bits_truncate(row0[0].modifiers),
            Modifier::BOLD
        );

        // Overwriting wide glyph with a single narrow char emits cleared trailing cell too.
        terminal
            .draw(|frame| {
                frame.render_widget(Paragraph::new("a"), frame.area());
            })
            .unwrap();
        let update = terminal.backend_mut().take_patch(false, false);
        assert!(!update.full_redraw);
        assert!(
            update
                .cells
                .iter()
                .any(|c| c.y == 0 && c.x == 1 && c.symbol == " "),
            "trailing cell of cleared wide glyph must be emitted: {:?}",
            update.cells
        );

        // Direct wide cell at last column (x = width - 1) is clipped to space.
        let mut raw_backend = VirtualBackend::new(4, 1);
        let mut cell = Cell::default();
        cell.set_symbol("汉");
        raw_backend.draw([(3, 0, &cell)].into_iter()).unwrap();
        let clipped = raw_backend.take_patch(true, false);
        let last = clipped.cells.iter().find(|c| c.x == 3).unwrap();
        assert_eq!(last.symbol, " ");
    }

    #[test]
    fn cursor_tracking_and_resize_force_full_redraw() {
        let mut terminal = Terminal::new(VirtualBackend::new(10, 3)).unwrap();
        terminal
            .draw(|frame| {
                frame.render_widget(Paragraph::new("hi"), frame.area());
                frame.set_cursor_position(Position::new(2, 0));
            })
            .unwrap();
        let p1 = terminal.backend_mut().take_patch(false, true);
        assert_eq!(p1.cursor, Some((2, 0)));

        terminal
            .draw(|frame| {
                frame.render_widget(Paragraph::new("hi"), frame.area());
            })
            .unwrap();
        let p2 = terminal.backend_mut().take_patch(false, false);
        assert_eq!(p2.cursor, None);

        terminal.backend_mut().resize(12, 4);
        terminal
            .draw(|frame| {
                frame.render_widget(Paragraph::new("resized"), frame.area());
            })
            .unwrap();
        let p3 = terminal.backend_mut().take_patch(false, false);
        assert!(p3.full_redraw);
        assert_eq!((p3.width, p3.height), (12, 4));
    }
}
