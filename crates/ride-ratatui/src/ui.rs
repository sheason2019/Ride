use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::Style,
    text::Span,
    widgets::Paragraph,
};
use unicode_width::UnicodeWidthStr;

use super::app::App;
use super::focus::AppMode;
use crate::inbox;
use crate::text::CONTENT_PAD;

use crate::editor::{EDITOR_BORDER_V, EDITOR_MAX_ROWS, EDITOR_MIN_ROWS};

const STATUS_ROWS: u16 = 2;

use crate::theme::*;

pub fn status_rows() -> u16 {
    STATUS_ROWS
}

pub fn draw(frame: &mut Frame, app: &App) {
    match super::focus::focus_of(app) {
        super::focus::Focus::Disconnected => {
            let area = frame.area();
            app.disconnected.render(frame, area);
        }
        super::focus::Focus::AgentPicker => {
            let area = frame.area();
            app.picker.render(frame, area);
        }
        super::focus::Focus::NarratorPicker => {
            app.narrator_picker.render(frame, frame.area());
        }
        super::focus::Focus::RewindPicker => {
            let area = frame.area();
            let fork = matches!(app.mode, AppMode::RewindPicker { fork: true });
            app.rewind_picker.render(frame, area, fork);
        }
        super::focus::Focus::ModelSelector
        | super::focus::Focus::Ask
        | super::focus::Focus::Editor => {
            draw_chat(frame, app);
        }
    }
}

pub fn cursor_visible(app: &App) -> bool {
    match super::focus::focus_of(app) {
        super::focus::Focus::Editor => true,
        // The panel's caret shows only while the free-text row is typed in.
        super::focus::Focus::Ask => app.ask.typing(),
        _ => false,
    }
}

fn draw_chat(frame: &mut Frame, app: &App) {
    let area = frame.area();

    frame.render_widget(Paragraph::new("").style(Style::default().bg(BG)), area);

    let queue_h = inbox::height(&app.chat.history().inbox());

    let editor_h = if app.model_selector.is_open() {
        app.model_selector.height()
    } else if app.ask.is_open() {
        let cap = area.height.saturating_sub(STATUS_ROWS + queue_h + 3).max(3);
        app.ask.height(area.width.max(1) as usize, cap)
    } else {
        app.composer_height(area.width, area.height, queue_h, std::time::Instant::now())
    };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(3),
            Constraint::Length(queue_h),
            Constraint::Length(editor_h),
            Constraint::Length(STATUS_ROWS),
        ])
        .split(area);

    draw_messages(frame, chunks[0], app);
    if queue_h > 0 {
        inbox::render(&app.chat.history().inbox(), frame, chunks[1]);
    }

    let editor_area = chunks[2];
    let status_area = chunks[3];

    crate::status_bar::render(
        frame,
        status_area,
        &app.cwd_display,
        app.git_branch.as_deref(),
        app.session.as_ref(),
        app.current_model().as_deref(),
        app.last_error.as_deref(),
        &app.resources.line(),
    );

    if app.model_selector.is_open() {
        app.model_selector.render(frame, editor_area);
    } else if app.ask.is_open() {
        app.ask.render(frame, editor_area);
        if app.ask.typing() {
            frame.set_cursor_position(app.ask.cursor_position(editor_area));
        }
    } else {
        app.composer.render(frame, editor_area, composer_meta(app));

        frame.set_cursor_position(app.composer.cursor_position(editor_area));
    }
}

fn composer_meta(app: &App) -> Vec<Span<'static>> {
    let style = Style::new().fg(COMPOSER_FG);
    let Some(label) = app.busy_label() else {
        return Vec::new();
    };
    let frame = crate::loader::frame_now();
    let text = format!("{frame} {label}");
    vec![Span::styled(text, style)]
}

pub fn editor_total_height(
    input: &str,
    term_width: u16,
    term_height: u16,
    extra_chrome: u16,
    slash_rows: u16,
) -> u16 {
    let max_total = term_height
        .saturating_sub(3 + STATUS_ROWS + extra_chrome)
        .max(EDITOR_MIN_ROWS + EDITOR_BORDER_V + slash_rows);
    let max_box = max_total
        .saturating_sub(slash_rows)
        .max(EDITOR_MIN_ROWS + EDITOR_BORDER_V);
    let max_content = EDITOR_MAX_ROWS.min(max_box.saturating_sub(EDITOR_BORDER_V));
    let text_width = (term_width as usize).saturating_sub(CONTENT_PAD).max(1);
    let content = visual_line_count(input, text_width).max(1) as u16;
    let box_h = content.clamp(EDITOR_MIN_ROWS, max_content) + EDITOR_BORDER_V;
    box_h + slash_rows
}

fn visual_line_count(input: &str, width: usize) -> usize {
    crate::text::visual_row_count(input, width)
}

pub(crate) fn cursor_offset(
    input: &str,
    cursor: usize,
    width: usize,
    view_rows: usize,
    scroll_y: u16,
) -> (u16, u16) {
    if width == 0 || view_rows == 0 {
        return (0, 0);
    }
    let (row, col) = cursor_visual_pos(input, cursor, width);
    let screen_row = row
        .saturating_sub(scroll_y as usize)
        .min(view_rows.saturating_sub(1));
    (
        (col as u16).min(width.saturating_sub(1) as u16),
        screen_row as u16,
    )
}

pub fn editor_text_width(term_width: u16) -> usize {
    (term_width as usize).saturating_sub(CONTENT_PAD).max(1)
}

fn cursor_visual_pos(input: &str, cursor: usize, width: usize) -> (usize, usize) {
    let rows = visual_rows(input, width);
    if rows.is_empty() {
        return (0, 0);
    }
    let chars: Vec<char> = input.chars().collect();
    let cursor = cursor.min(chars.len());
    find_visual_row(&rows, cursor, &chars)
}

pub(crate) fn visual_rows(input: &str, width: usize) -> Vec<(usize, usize)> {
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut rows = Vec::new();
    let mut i = 0usize;
    if n == 0 {
        return vec![(0, 0)];
    }
    while i < n {
        let hard_end = chars[i..]
            .iter()
            .position(|&c| c == '\n')
            .map(|p| i + p)
            .unwrap_or(n);
        let hard: String = chars[i..hard_end].iter().collect();
        if hard.is_empty() {
            rows.push((i, i));
        } else {
            let chunks = crate::text::wrap_chunks(&hard, width);
            let mut at = i;
            for chunk in &chunks {
                let clen = chunk.chars().count();
                rows.push((at, at + clen));
                at += clen;
            }
        }
        if hard_end < n {
            i = hard_end + 1;
            if i == n {
                rows.push((n, n));
            }
        } else {
            break;
        }
    }
    if rows.is_empty() {
        rows.push((0, 0));
    }
    rows
}

fn find_visual_row(rows: &[(usize, usize)], cursor: usize, chars: &[char]) -> (usize, usize) {
    let mut row_idx = 0usize;
    for (ri, &(start, end)) in rows.iter().enumerate() {
        if cursor < start {
            break;
        }
        if cursor <= end {
            row_idx = ri;
            if cursor < end || ri + 1 >= rows.len() || rows[ri + 1].0 != end {
                break;
            }

            if cursor == end && rows[ri + 1].0 == end {
                row_idx = ri + 1;
            }
        }
    }
    let (start, _) = rows[row_idx];
    let prefix: String = chars[start..cursor].iter().collect();
    (row_idx, prefix.width())
}

fn draw_messages(frame: &mut Frame, area: Rect, app: &App) {
    let width = area.width.max(1) as usize;
    let height = area.height.max(1) as usize;
    let top_line = app.chat.chat_scroll().top_line();

    let fill = crate::text::blank_line(width);
    for row in 0..height {
        frame
            .buffer_mut()
            .set_line(area.left(), area.top() + row as u16, &fill, area.width);
    }

    let visible = app
        .chat
        .history_list()
        .render_lines(top_line, top_line + height);
    for (i, line) in visible.iter().enumerate() {
        frame
            .buffer_mut()
            .set_line(area.left(), area.top() + i as u16, line, area.width);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_line_count_honors_newlines() {
        assert_eq!(visual_line_count("a\nb", 80), 2);
        assert_eq!(visual_line_count("a\nb\nc", 80), 3);
    }

    #[test]
    fn visual_line_count_wraps_long_lines() {
        let s = "x".repeat(20);
        assert_eq!(visual_line_count(&s, 10), 2);
    }

    #[test]
    fn visual_line_count_wraps_cjk_by_display_width() {
        let s = "中".repeat(10);
        assert_eq!(visual_line_count(&s, 10), 2);
    }

    #[test]
    fn editor_height_rows_match_render_rows_mixed_width() {
        for width in [2usize, 3, 5, 8] {
            for input in ["a你b", "你a你", "ab你cd", "a\nb", "a\tb"] {
                assert_eq!(
                    visual_line_count(input, width),
                    visual_rows(input, width).len(),
                    "mismatch for {input:?} @ width {width}"
                );
            }
        }
    }

    #[test]
    fn editor_grows_with_multiline_input() {
        let h1 = editor_total_height("hi", 80, 40, 0, 0);
        let h2 = editor_total_height("a\nb\nc\nd", 80, 40, 0, 0);
        assert_eq!(h1, EDITOR_MIN_ROWS + EDITOR_BORDER_V);
        assert!(h2 > h1);
        assert!(h2 <= EDITOR_MAX_ROWS + EDITOR_BORDER_V);
    }

    #[test]
    fn editor_height_clamped_by_terminal() {
        let h = editor_total_height("a\nb\nc\nd\ne\nf\ng\nh\ni\nj", 80, 10, 0, 0);

        assert!(h <= 10 - STATUS_ROWS);
        assert!(h >= EDITOR_MIN_ROWS + EDITOR_BORDER_V);
    }

    #[test]
    fn editor_height_includes_border() {
        let h = editor_total_height("", 80, 40, 0, 0);
        assert_eq!(h, EDITOR_MIN_ROWS + EDITOR_BORDER_V);
    }

    #[test]
    fn editor_height_accounts_for_loading_chrome() {
        let idle = editor_total_height("a\nb\nc\nd\ne\nf", 80, 20, 0, 0);
        let busy = editor_total_height("a\nb\nc\nd\ne\nf", 80, 20, 1, 0);
        assert!(busy <= idle);
    }

    #[test]
    fn editor_height_includes_slash_menu() {
        let base = editor_total_height("/", 80, 40, 0, 0);
        let with_slash = editor_total_height("/", 80, 40, 0, 4);
        assert_eq!(with_slash, base + 4);
    }

    #[test]
    fn editor_scroll_follows_cursor_up_from_bottom() {
        let input = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj";
        assert_eq!(crate::editor::scroll_for_cursor(input, 0, 80, 5, 5), 0);
        let end = input.chars().count();
        assert_eq!(crate::editor::scroll_for_cursor(input, end, 80, 5, 5), 5);

        assert_eq!(crate::editor::scroll_for_cursor(input, 12, 80, 5, 5), 5);
    }

    #[test]
    fn editor_scroll_pulls_down_when_cursor_below_view() {
        let input = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj";
        let end = input.chars().count();
        assert_eq!(crate::editor::scroll_for_cursor(input, end, 80, 5, 0), 5);
    }

    #[test]
    fn editor_scroll_margin_up_from_second_row() {
        let input = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj";
        assert_eq!(crate::editor::scroll_for_cursor(input, 6, 80, 5, 3), 2);

        assert_eq!(crate::editor::scroll_for_cursor(input, 6, 80, 5, 2), 2);
    }

    #[test]
    fn editor_scroll_margin_down_from_second_last_row() {
        let input = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj";
        assert_eq!(crate::editor::scroll_for_cursor(input, 12, 80, 5, 2), 3);
        assert_eq!(crate::editor::scroll_for_cursor(input, 12, 80, 5, 3), 3);
    }

    #[test]
    fn editor_scroll_middle_band_is_sticky() {
        let input = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj";
        assert_eq!(crate::editor::scroll_for_cursor(input, 8, 80, 5, 2), 2);
    }

    #[test]
    fn cursor_offset_empty_is_at_origin() {
        assert_eq!(cursor_offset("", 0, 80, 1, 0), (0, 0));
    }

    #[test]
    fn cursor_offset_follows_newline() {
        assert_eq!(cursor_offset("hi\n", 3, 80, 5, 0), (0, 1));
        assert_eq!(cursor_offset("hi\n", 2, 80, 5, 0), (2, 0));
    }

    #[test]
    fn cursor_offset_mid_string() {
        assert_eq!(cursor_offset("hello", 2, 80, 1, 0), (2, 0));
    }

    #[test]
    fn vertical_cursor_moves_across_hard_lines() {
        let input = "hello\nworld";

        assert_eq!(crate::editor::move_cursor_vertically(input, 4, 80, 1), 10);
        assert_eq!(crate::editor::move_cursor_vertically(input, 10, 80, -1), 4);
        assert_eq!(crate::editor::move_cursor_vertically(input, 6, 80, -1), 0);
    }

    #[test]
    fn vertical_cursor_moves_across_wrapped_rows() {
        let input = "abcdefghij";

        assert_eq!(crate::editor::move_cursor_vertically(input, 2, 4, 1), 6);
        assert_eq!(crate::editor::move_cursor_vertically(input, 6, 4, -1), 2);
    }
}
