use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::Style,
    text::Span,
    widgets::Paragraph,
};
use unicode_width::UnicodeWidthStr;

use super::app::App;
use crate::inbox;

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
        super::focus::Focus::ModelSelector
        | super::focus::Focus::SubAgents
        | super::focus::Focus::Editor => {
            draw_chat(frame, app);
        }
    }
}

pub fn cursor_visible(app: &App) -> bool {
    matches!(super::focus::focus_of(app), super::focus::Focus::Editor)
}

fn draw_chat(frame: &mut Frame, app: &App) {
    let area = frame.area();

    frame.render_widget(Paragraph::new("").style(Style::default().bg(BG)), area);

    let queue_h = inbox::height(&app.chat.inbox(), area.width as usize);
    let panel_h = app.panel.height();

    let editor_h = if app.model_selector.is_open() {
        app.model_selector.height()
    } else {
        app.composer_height(
            area.width,
            area.height,
            queue_h + panel_h,
            std::time::Instant::now(),
        )
    };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(3),
            Constraint::Length(queue_h),
            Constraint::Length(editor_h),
            Constraint::Length(STATUS_ROWS),
            Constraint::Length(panel_h),
        ])
        .split(area);

    draw_messages(frame, chunks[0], app);
    if queue_h > 0 {
        inbox::render(&app.chat.inbox(), frame, chunks[1]);
    }

    let editor_area = chunks[2];
    let status_area = chunks[3];

    // The panel is the last band of the screen, under the status bar: a sub-
    // agent at work is something the conversation below says, not a bar of its
    // own over the composer.
    if panel_h > 0 {
        app.panel.render(frame, chunks[4]);
    }

    crate::status_bar::render(
        frame,
        status_area,
        crate::status_bar::Bar {
            cwd: &app.cwd_display,
            git_branch: app.git_branch.as_deref(),
            session: app.session.as_ref(),
            pending_model: app.current_model().as_deref(),
            error: app.last_error.as_deref(),
            busy_agents: app.panel.busy_count(),
        },
    );

    if app.model_selector.is_open() {
        app.model_selector.render(frame, editor_area);
    } else {
        let focused = matches!(super::focus::focus_of(app), super::focus::Focus::Editor);
        app.composer
            .render(frame, editor_area, composer_meta(app), focused);

        // Only while the composer holds the arrows. Ratatui shows the caret
        // whenever a frame names a position — `apply_buffer_with_cursor` calls
        // `show_cursor` for `Some` — so naming one with the arrows elsewhere
        // would put the caret back on every frame, undoing the hide. Leaving it
        // unnamed is what keeps it hidden; the frame then hides it itself.
        if focused {
            frame.set_cursor_position(app.composer.cursor_position(editor_area));
        }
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
    let text_width = crate::text::body_width(term_width as usize);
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
    crate::text::body_width(term_width as usize)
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

    app.chat
        .history_list()
        .for_each_visible_line(top_line, top_line + height, |i, line| {
            frame
                .buffer_mut()
                .set_line(area.left(), area.top() + i as u16, line, area.width);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A conversation with `n` sub-agents of its own, as the listing has them:
    /// the conversation's own agent first, then what it spawned.
    fn app_with_sub_agents(n: usize) -> App {
        let mut app = crate::app::test_app();
        let mut listing = vec![crate::agent_picker::agent_row::fixtures::agent(
            "a1", "idle",
        )];
        listing.extend((0..n).map(|i| {
            let mut row =
                crate::agent_picker::agent_row::fixtures::agent(&format!("s{i}"), "answering");
            row.parent_id = Some("a1".into());
            row
        }));
        app.sync_sub_agents(&listing);
        app
    }

    /// A backend that draws nothing and remembers what the terminal did with
    /// the caret, plus whether a frame named a position.
    ///
    /// `TestBackend` keeps its own cursor flag private, so a test cannot ask it
    /// which of `show_cursor` / `hide_cursor` a frame ended on. This one can,
    /// and that is the whole of what it does.
    #[derive(Default)]
    struct CaretBackend {
        visible: bool,
        placed: Option<ratatui::layout::Position>,
    }

    impl ratatui::backend::Backend for CaretBackend {
        type Error = std::io::Error;

        fn draw<'a, I>(&mut self, _content: I) -> std::io::Result<()>
        where
            I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
        {
            Ok(())
        }

        fn hide_cursor(&mut self) -> std::io::Result<()> {
            self.visible = false;
            Ok(())
        }

        fn show_cursor(&mut self) -> std::io::Result<()> {
            self.visible = true;
            Ok(())
        }

        fn get_cursor_position(&mut self) -> std::io::Result<ratatui::layout::Position> {
            Ok(self.placed.unwrap_or_default())
        }

        fn set_cursor_position<P: Into<ratatui::layout::Position>>(
            &mut self,
            position: P,
        ) -> std::io::Result<()> {
            self.placed = Some(position.into());
            Ok(())
        }

        fn clear(&mut self) -> std::io::Result<()> {
            Ok(())
        }

        fn clear_region(
            &mut self,
            _clear_type: ratatui::backend::ClearType,
        ) -> std::io::Result<()> {
            Ok(())
        }

        fn size(&self) -> std::io::Result<ratatui::layout::Size> {
            Ok(ratatui::layout::Size::new(60, 24))
        }

        fn window_size(&mut self) -> std::io::Result<ratatui::backend::WindowSize> {
            Ok(ratatui::backend::WindowSize {
                columns_rows: ratatui::layout::Size::new(60, 24),
                pixels: ratatui::layout::Size::new(0, 0),
            })
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// One frame of `app` through [`CaretBackend`]: what the caret ended up
    /// doing, and where the frame put it.
    fn caret_after(app: &App) -> (bool, Option<ratatui::layout::Position>) {
        let mut terminal = ratatui::Terminal::new(CaretBackend::default()).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let backend = terminal.backend();
        (backend.visible, backend.placed)
    }

    /// The terminal after one frame of `app` on the test backend, for reading
    /// the drawn cells.
    fn terminal_of(
        app: &App,
        width: u16,
        height: u16,
    ) -> ratatui::Terminal<ratatui::backend::TestBackend> {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        terminal
    }

    /// The caret is the composer's, and only while the composer has the
    /// arrows: with the arrows elsewhere the frame names no position, so
    /// ratatui's own step ends on `hide_cursor`.
    ///
    /// This is what a frame that named a position unconditionally would break:
    /// `Terminal::apply_buffer_with_cursor` calls `show_cursor` for `Some`, so
    /// naming a position with the arrows in the panel would show the caret and
    /// undo every hide the loop had asked for.
    #[test]
    fn the_caret_is_the_composers_and_only_while_it_has_the_arrows() {
        let mut app = app_with_sub_agents(1);
        assert_eq!(
            crate::focus::focus_of(&app),
            crate::focus::Focus::Editor,
            "the composer holds the arrows to begin with"
        );
        let (visible, placed) = caret_after(&app);
        assert!(visible, "the composer has the arrows: the caret shows");
        assert!(placed.is_some(), "and the frame names where it stands");

        // Down at an empty composer hands the arrows to the panel.
        app.panel.focus();
        assert_eq!(
            crate::focus::focus_of(&app),
            crate::focus::Focus::SubAgents,
            "the panel took them"
        );
        let (visible, placed) = caret_after(&app);
        assert!(
            !visible,
            "no arrows in the composer, no caret — the frame must not name a \
             position, or ratatui would show it again"
        );
        assert!(
            placed.is_none(),
            "and no position is named at all: {placed:?}"
        );
    }

    /// The composer's rule colour this frame, read off the drawn cells.
    fn rule_colour(app: &App) -> ratatui::style::Color {
        let buffer = terminal_of(app, 60, 24).backend().buffer().clone();
        (0..24u16)
            .find_map(|y| {
                let line: String = (0..60u16)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect();
                (line.matches('─').count() > 40).then(|| buffer[(30, y)].fg)
            })
            .expect("the composer draws its rule")
    }

    /// The composer's rules dim when the arrows leave it: the border grey while
    /// it has them, the muted grey while the panel does.
    #[test]
    fn the_composers_rules_dim_when_the_arrows_leave() {
        let mut app = app_with_sub_agents(1);
        assert_eq!(
            crate::focus::focus_of(&app),
            crate::focus::Focus::Editor,
            "the composer holds the arrows to begin with"
        );
        assert_eq!(
            rule_colour(&app),
            crate::theme::COMPOSER_FG,
            "with the arrows, the rules are in the border grey"
        );

        app.panel.focus();
        assert_eq!(
            crate::focus::focus_of(&app),
            crate::focus::Focus::SubAgents,
            "the panel took them"
        );
        assert_eq!(
            rule_colour(&app),
            crate::theme::MUTED_FG,
            "without them, they dim"
        );
    }

    fn screen(app: &App, width: u16, height: u16) -> Vec<String> {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect()
    }

    /// No sub-agent, no band: the composer keeps every row the terminal can
    /// spare, and nothing of the panel is drawn.
    #[test]
    fn a_panel_with_no_rows_takes_no_room() {
        let plan = app_with_sub_agents(0);
        assert_eq!(plan.panel.height(), 0);
        assert_eq!(
            crate::app::App::composer_height(&plan, 80, 20, 0, std::time::Instant::now()),
            editor_total_height("", 80, 20, 0, 0)
        );
        let text = screen(&plan, 80, 20).join("\n");
        assert!(!text.contains("idle agents"), "{text:?}");
    }

    /// Five rows of the tree — the conversation's own agent and four under it
    /// — take five rows of the screen, at the very bottom of it: the panel is
    /// the last band, under the status bar, so the bar keeps the rows above it.
    #[test]
    fn a_panel_of_five_sits_under_the_status_bar() {
        let plan = app_with_sub_agents(4);
        assert_eq!(plan.panel.height(), 5);
        let tall = "line\n".repeat(13);
        let free = editor_total_height(&tall, 80, 16, 0, 0);
        let beside = editor_total_height(&tall, 80, 16, 5, 0);
        assert_eq!(beside + 5, free, "{beside} beside {free}");

        let rows = screen(&plan, 60, 24);
        let panel_row = rows
            .iter()
            .position(|row| row.contains("s0"))
            .expect("the first sub-agent is drawn");
        assert!(rows[panel_row..].iter().any(|row| row.contains("s3")));
        assert_eq!(
            rows.len() - (panel_row - 1),
            5,
            "the panel is the last five rows of the screen: {rows:#?}"
        );
        assert!(
            !rows[rows.len() - 5].contains("agents"),
            "the status bar sits above the panel, not below it"
        );
        assert!(
            rows[rows.len() - 6].contains("agents"),
            "the status bar keeps its own rows above the panel: {rows:#?}"
        );
    }

    /// An idle or interrupted sub-agent says nothing that outlives its task,
    /// so it holds no band of the screen: the panel is for work in flight and
    /// for what ended failed, as the screen's own list of tasks is.
    #[test]
    fn a_panel_of_quiet_rows_takes_no_room() {
        let mut app = crate::app::test_app();
        let rows: Vec<ride_kernel::view::AgentView> = ["idle", "interrupted"]
            .iter()
            .enumerate()
            .map(|(i, state)| {
                let mut row =
                    crate::agent_picker::agent_row::fixtures::agent(&format!("s{i}"), state);
                row.parent_id = Some("a1".into());
                row
            })
            .collect();
        app.sync_sub_agents(&rows);
        assert_eq!(app.panel.height(), 0, "nothing is at work");
        assert!(app.panel.visible_rows().is_empty());
        let text = screen(&app, 80, 20).join("\n");
        assert!(!text.contains("s0"), "{text:?}");
    }

    /// A failed row is what a reader must see, so it alone keeps the band.
    #[test]
    fn a_failed_row_alone_holds_the_band() {
        let mut app = crate::app::test_app();
        let mut row = crate::agent_picker::agent_row::fixtures::agent("s0", "failed");
        row.parent_id = Some("a1".into());
        app.sync_sub_agents(&[row]);
        assert_eq!(app.panel.height(), 1);
    }

    /// The status bar's second row counts what is running, and says nothing
    /// when nothing is.
    #[test]
    fn the_status_bar_counts_the_running_sub_agents() {
        let plan = app_with_sub_agents(2);
        let panel_h = plan.panel.height() as usize;
        let busy = screen(&plan, 60, 24);
        assert!(
            busy[busy.len() - panel_h - 1].contains("2 agents"),
            "the bar's count row stands above the panel: {busy:#?}"
        );
        let quiet = screen(&app_with_sub_agents(0), 60, 24);
        assert!(!quiet[quiet.len() - 1].contains("agents"), "{quiet:#?}");
    }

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
