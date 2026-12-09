//! Inline persona profile editor pane for `ride-std-persona-tui`.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ride_tui_widgets::editor::{Editor, all_wrapped_rows, cursor_visual_pos};
use ride_tui_widgets::text::blank_line_bg;
use ride_tui_widgets::theme::WidgetTheme;
use unicode_width::UnicodeWidthStr;

pub struct PersonaEditorState<'a> {
    pub active_field: usize,
    pub name_ed: &'a Editor,
    pub desc_ed: &'a Editor,
    pub body_ed: &'a mut Editor,
}

pub fn render_persona_editor(
    buf: &mut Buffer,
    area: Rect,
    theme: &WidgetTheme,
    surface_bg: Color,
    state: PersonaEditorState<'_>,
) -> Option<Position> {
    let PersonaEditorState {
        active_field,
        name_ed,
        desc_ed,
        body_ed,
    } = state;
    let w = area.width as usize;
    for dy in 0..area.height {
        buf.set_line(
            area.x,
            area.y + dy,
            &blank_line_bg(w, surface_bg),
            area.width,
        );
    }

    let tab_bar = [("名称", 0usize), ("简介", 1usize), ("人设指令", 2usize)];
    let mut header_spans = vec![Span::styled(
        "  编辑人设  ",
        Style::new().fg(theme.accent).bg(surface_bg).bold(),
    )];
    for (label, idx) in tab_bar {
        let active = active_field == idx;
        let st = if active {
            Style::new().fg(theme.cta_fg).bg(theme.cta_bg).bold()
        } else {
            Style::new().fg(theme.muted).bg(surface_bg)
        };
        header_spans.push(Span::styled(format!(" {label} "), st));
        header_spans.push(Span::styled(" ", Style::new().bg(surface_bg)));
    }
    header_spans.push(Span::styled(
        "· Tab 切换 · Ctrl+S 保存 · Esc 取消编辑",
        Style::new().fg(theme.muted).bg(surface_bg),
    ));
    buf.set_line(area.x, area.y, &Line::from(header_spans), area.width);
    buf.set_stringn(
        area.x,
        area.y + 1,
        "─".repeat(w),
        w,
        Style::new().fg(theme.border).bg(surface_bg),
    );

    let fields = [("名称：", name_ed, 0usize), ("简介：", desc_ed, 1usize)];
    let mut cursor_pos = None;
    for (idx, (lbl, ed, field_id)) in fields.iter().enumerate() {
        let y = area.y + 2 + idx as u16;
        let active = active_field == *field_id;
        let row_bg = if active {
            theme.row_focus_bg
        } else {
            surface_bg
        };
        let prefix_style = Style::new()
            .fg(if active { theme.accent } else { theme.muted })
            .bg(row_bg)
            .bold();
        buf.set_line(area.x, y, &blank_line_bg(w, row_bg), area.width);
        buf.set_line(
            area.x,
            y,
            &Line::from(vec![
                Span::styled(format!("  {lbl}"), prefix_style),
                Span::styled(ed.input.clone(), Style::new().fg(theme.fg).bg(row_bg)),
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

    let body_header_y = area.y + 4;
    let body_top = area.y + 5;
    let body_h = area.height.saturating_sub(5).max(1) as usize;
    let text_w = w.saturating_sub(4).max(1);
    body_ed.text_width = text_w;
    body_ed.sync_scroll(body_h);
    buf.set_stringn(
        area.x,
        body_header_y,
        "  人设指令：",
        w,
        Style::new()
            .fg(if active_field == 2 {
                theme.accent
            } else {
                theme.muted
            })
            .bg(surface_bg)
            .bold(),
    );
    let body_bg = if active_field == 2 {
        theme.input_bg
    } else {
        surface_bg
    };
    let wrapped = all_wrapped_rows(&body_ed.input, text_w);
    for row_idx in 0..body_h {
        let y = body_top + row_idx as u16;
        buf.set_line(area.x, y, &blank_line_bg(w, body_bg), area.width);
        let line = wrapped
            .get(body_ed.scroll + row_idx)
            .cloned()
            .unwrap_or_default();
        buf.set_stringn(
            area.x + 2,
            y,
            line,
            text_w,
            Style::new().fg(theme.fg).bg(body_bg),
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
