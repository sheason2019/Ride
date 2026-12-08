//! Inline persona profile editor pane for `ride-std-persona-tui`.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_tui_widgets::editor::{Editor, all_wrapped_rows, cursor_visual_pos};
use ride_tui_widgets::theme::{BG, MUTED_FG, RIDE_ORANGE, TEXT_FG};
use unicode_width::UnicodeWidthStr;

pub fn render_persona_editor(
    buf: &mut Buffer,
    area: Rect,
    active_field: usize,
    name_ed: &Editor,
    desc_ed: &Editor,
    body_ed: &mut Editor,
) -> Option<Position> {
    buf.set_stringn(
        area.x,
        area.y,
        "  Edit Persona · Tab switch field · Ctrl+S save · Esc cancel",
        area.width as usize,
        Style::new().fg(RIDE_ORANGE).bg(BG).bold(),
    );
    let fields = [("Name: ", name_ed, 0usize), ("Desc: ", desc_ed, 1usize)];
    let mut cursor_pos = None;
    for (idx, (lbl, ed, field_id)) in fields.iter().enumerate() {
        let y = area.y + 2 + idx as u16;
        let active = active_field == *field_id;
        let prefix_style = Style::new()
            .fg(if active { RIDE_ORANGE } else { MUTED_FG })
            .bg(BG)
            .bold();
        buf.set_line(
            area.x,
            y,
            &Line::from(vec![
                Span::styled(format!("  {lbl}"), prefix_style),
                Span::styled(ed.input.clone(), Style::new().fg(TEXT_FG).bg(BG)),
            ]),
            area.width,
        );
        if active {
            let pre = 2 + lbl.width() as u16;
            let off = ed.input[..ed.cursor_byte()].width() as u16;
            cursor_pos = Some(Position::new(
                (area.x + pre + off).min(area.x + area.width.saturating_sub(1)),
                y,
            ));
        }
    }

    let body_top = area.y + 5;
    let body_h = area.height.saturating_sub(5).max(1) as usize;
    let text_w = (area.width as usize).saturating_sub(4).max(1);
    body_ed.text_width = text_w;
    body_ed.sync_scroll(body_h);
    buf.set_stringn(
        area.x,
        body_top.saturating_sub(1),
        "  Persona Instructions:",
        area.width as usize,
        Style::new()
            .fg(if active_field == 2 {
                RIDE_ORANGE
            } else {
                MUTED_FG
            })
            .bg(BG)
            .bold(),
    );
    let wrapped = all_wrapped_rows(&body_ed.input, text_w);
    for row_idx in 0..body_h {
        let line = wrapped
            .get(body_ed.scroll + row_idx)
            .cloned()
            .unwrap_or_default();
        buf.set_stringn(
            area.x + 2,
            body_top + row_idx as u16,
            line,
            text_w,
            Style::new().fg(TEXT_FG).bg(BG),
        );
    }
    if active_field == 2 {
        let (vr, vc) = cursor_visual_pos(&body_ed.input, body_ed.cursor, text_w);
        let rel_y = vr.saturating_sub(body_ed.scroll).min(body_h - 1);
        cursor_pos = Some(Position::new(
            area.x + 2 + (vc as u16).min(text_w as u16),
            body_top + rel_y as u16,
        ));
    }
    cursor_pos
}
