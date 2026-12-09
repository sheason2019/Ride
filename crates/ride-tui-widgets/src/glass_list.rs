//! Borderless Stained Glass list widget with left `┃` focus rail,
//! `row_focus_bg` highlight, secondary description line, right-aligned meta,
//! centered empty state, and subtle keybar.

use std::cell::Cell;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};
use unicode_width::UnicodeWidthStr;

use crate::text::{blank_line_bg, clip_display_width, scroll_top};
use crate::theme::WidgetTheme;

const RAIL_ACTIVE: &str = "┃ ";
const RAIL_IDLE: &str = "  ";
const SCROLL_MARGIN: usize = 1;

#[derive(Debug, Clone, Default)]
pub struct GlassRow {
    pub primary: Vec<Span<'static>>,
    pub right: Vec<Span<'static>>,
    pub description: Option<String>,
}

impl GlassRow {
    pub fn new(primary: Vec<Span<'static>>) -> Self {
        Self {
            primary,
            right: Vec::new(),
            description: None,
        }
    }

    pub fn right(mut self, right: Vec<Span<'static>>) -> Self {
        self.right = right;
        self
    }

    pub fn description(mut self, desc: impl Into<String>) -> Self {
        let s = desc.into();
        if !s.is_empty() {
            self.description = Some(s);
        }
        self
    }

    fn line_count(&self) -> usize {
        1 + usize::from(self.description.is_some())
    }
}

pub struct GlassList<'a> {
    pub title: Option<&'a str>,
    pub title_right: Vec<Span<'static>>,
    pub rows: &'a [GlassRow],
    pub selected: usize,
    pub top: &'a Cell<usize>,
    pub empty: &'a str,
    pub keybar: &'a [(&'a str, &'a str)],
    pub theme: WidgetTheme,
    pub surface_bg: Color,
}

impl GlassList<'_> {
    pub fn lines(&self, width: usize, height: usize) -> Vec<Line<'static>> {
        let w = width.max(1);
        let h = height.max(1);
        let has_header = self.title.is_some() || !self.title_right.is_empty();
        let has_keybar = !self.keybar.is_empty() && h >= 2 + usize::from(has_header);
        let body_h = h.saturating_sub(usize::from(has_header) + usize::from(has_keybar));

        let mut out = Vec::with_capacity(h);
        if has_header {
            let mut left = Vec::new();
            if let Some(t) = self.title {
                left.push(Span::styled(
                    t.to_string(),
                    Style::new()
                        .fg(self.theme.fg)
                        .bg(self.surface_bg)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            out.push(join_lr(left, &self.title_right, w, self.surface_bg, false));
        }

        if body_h > 0 {
            if self.rows.is_empty() {
                let mid = body_h / 2;
                for row_idx in 0..body_h {
                    if row_idx == mid && !self.empty.is_empty() {
                        out.push(center_text(
                            self.empty,
                            w,
                            Style::new().fg(self.theme.muted).bg(self.surface_bg),
                            self.surface_bg,
                        ));
                    } else {
                        out.push(blank_line_bg(w, self.surface_bg));
                    }
                }
            } else {
                self.push_body(&mut out, w, body_h);
            }
        }

        if has_keybar {
            out.push(self.keybar_line(w));
        }
        out.truncate(h);
        while out.len() < h {
            out.push(blank_line_bg(w, self.surface_bg));
        }
        out
    }

    pub fn render(&self, buf: &mut Buffer, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let lines = self.lines(area.width as usize, area.height as usize);
        Paragraph::new(lines)
            .style(Style::new().bg(self.surface_bg).fg(self.theme.fg))
            .render(area, buf);
    }

    fn push_body(&self, out: &mut Vec<Line<'static>>, width: usize, body_h: usize) {
        let selected = self.selected.min(self.rows.len() - 1);
        let (start, end) = glass_window(self.rows, self.top.get(), selected, body_h);
        self.top.set(start);

        let mut emitted = 0usize;
        for (offset, row) in self.rows[start..end].iter().enumerate() {
            if emitted >= body_h {
                break;
            }
            let picked = start + offset == selected;
            let row_bg = if picked {
                self.theme.row_focus_bg
            } else {
                self.surface_bg
            };
            let rail = if picked {
                Span::styled(
                    RAIL_ACTIVE,
                    Style::new()
                        .fg(self.theme.accent)
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled(RAIL_IDLE, Style::new().bg(row_bg))
            };
            let mut left = Vec::with_capacity(row.primary.len() + 1);
            left.push(rail);
            for sp in &row.primary {
                let mut st = sp.style.bg(row_bg);
                if picked {
                    st = st.add_modifier(Modifier::BOLD);
                }
                left.push(Span::styled(sp.content.clone(), st));
            }
            let right_painted: Vec<Span<'static>> = row
                .right
                .iter()
                .map(|sp| Span::styled(sp.content.clone(), sp.style.bg(row_bg)))
                .collect();
            out.push(join_lr(left, &right_painted, width, row_bg, true));
            emitted += 1;

            if let Some(desc) = &row.description
                && emitted < body_h
            {
                let budget = width.saturating_sub(RAIL_IDLE.width());
                let clipped = clip_display_width(desc, budget);
                let pad = width.saturating_sub(RAIL_IDLE.width() + clipped.width());
                out.push(Line::from(vec![
                    Span::styled(RAIL_IDLE, Style::new().bg(row_bg)),
                    Span::styled(clipped, Style::new().fg(self.theme.fg_secondary).bg(row_bg)),
                    Span::styled(" ".repeat(pad), Style::new().bg(row_bg)),
                ]));
                emitted += 1;
            }
        }
        while emitted < body_h {
            out.push(blank_line_bg(width, self.surface_bg));
            emitted += 1;
        }
    }

    fn keybar_line(&self, width: usize) -> Line<'static> {
        let bg = self.surface_bg;
        let mut spans = Vec::new();
        let mut used = 0usize;
        for &(key, verb) in self.keybar {
            let sep_w = usize::from(!spans.is_empty()) * 2;
            let verb_gap = usize::from(!verb.is_empty());
            let item_w = key.width() + verb_gap + verb.width();
            if 1 + used + sep_w + item_w > width {
                break;
            }
            if sep_w > 0 {
                spans.push(Span::styled("  ", Style::new().bg(bg)));
                used += 2;
            }
            spans.push(Span::styled(
                key.to_string(),
                Style::new()
                    .fg(self.theme.accent)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ));
            if !verb.is_empty() {
                spans.push(Span::styled(
                    format!(" {verb}"),
                    Style::new().fg(self.theme.muted).bg(bg),
                ));
            }
            used += item_w;
        }
        let left_pad = width.saturating_sub(used) / 2;
        let right_pad = width.saturating_sub(left_pad + used);
        let mut line_spans = Vec::with_capacity(spans.len() + 2);
        if left_pad > 0 {
            line_spans.push(Span::styled(" ".repeat(left_pad), Style::new().bg(bg)));
        }
        line_spans.extend(spans);
        if right_pad > 0 {
            line_spans.push(Span::styled(" ".repeat(right_pad), Style::new().bg(bg)));
        }
        Line::from(line_spans)
    }
}

fn glass_window(rows: &[GlassRow], top: usize, selected: usize, body_h: usize) -> (usize, usize) {
    let all_single = rows.iter().all(|r| r.line_count() == 1);
    if all_single {
        let start = scroll_top(top, selected, rows.len(), body_h, SCROLL_MARGIN);
        let end = (start + body_h).min(rows.len());
        return (start, end);
    }
    let span = |s: usize, e: usize| -> usize { rows[s..e].iter().map(GlassRow::line_count).sum() };
    let mut start = top.min(selected.saturating_sub(SCROLL_MARGIN));
    let beyond = (selected + SCROLL_MARGIN + 1).min(rows.len());
    while start < selected && span(start, beyond) > body_h {
        start += 1;
    }
    while start > 0 && span(start - 1, rows.len()) <= body_h {
        start -= 1;
    }
    let mut end = selected + 1;
    while end < rows.len() && span(start, end + 1) <= body_h {
        end += 1;
    }
    (start, end)
}

fn join_lr(
    left: Vec<Span<'static>>,
    right: &[Span<'static>],
    width: usize,
    bg: Color,
    right_margin: bool,
) -> Line<'static> {
    let margin_w = usize::from(right_margin && !right.is_empty());
    let right_w: usize = right.iter().map(Span::width).sum();
    let show_right = right_w > 0 && right_w + margin_w + 2 <= width;
    let left_budget = if show_right {
        width - right_w - margin_w - 1
    } else {
        width
    };
    let mut out = clip_span_vec(left, left_budget);
    let left_w: usize = out.iter().map(Span::width).sum();
    let tail_w = if show_right { right_w + margin_w } else { 0 };
    let gap = width.saturating_sub(left_w + tail_w);
    if gap > 0 {
        out.push(Span::styled(" ".repeat(gap), Style::new().bg(bg)));
    }
    if show_right {
        out.extend(right.iter().cloned());
        if margin_w > 0 {
            out.push(Span::styled(" ", Style::new().bg(bg)));
        }
    }
    Line::from(out)
}

fn clip_span_vec(spans: Vec<Span<'static>>, max_w: usize) -> Vec<Span<'static>> {
    let mut out = Vec::with_capacity(spans.len());
    let mut rem = max_w;
    for sp in spans {
        if rem == 0 {
            break;
        }
        let w = sp.width();
        if w <= rem {
            rem -= w;
            out.push(sp);
        } else {
            let cut = if rem <= 1 {
                clip_display_width(&sp.content, rem)
            } else {
                format!("{}…", clip_display_width(&sp.content, rem - 1))
            };
            rem = rem.saturating_sub(cut.width());
            if !cut.is_empty() {
                out.push(Span::styled(cut, sp.style));
            }
        }
    }
    out
}

fn center_text(text: &str, width: usize, style: Style, bg: Color) -> Line<'static> {
    let clipped = clip_display_width(text, width);
    let tw = clipped.width();
    let left = width.saturating_sub(tw) / 2;
    let right = width.saturating_sub(left + tw);
    let mut spans = Vec::with_capacity(3);
    if left > 0 {
        spans.push(Span::styled(" ".repeat(left), Style::new().bg(bg)));
    }
    spans.push(Span::styled(clipped, style));
    if right > 0 {
        spans.push(Span::styled(" ".repeat(right), Style::new().bg(bg)));
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn glass_list_renders_borderless_with_focus_rail_description_and_keybar() {
        for theme in [WidgetTheme::DARK_DEFAULT, WidgetTheme::LIGHT_DEFAULT] {
            let rows = vec![
                GlassRow::new(vec![Span::styled("Alpha", Style::new().fg(theme.fg))])
                    .right(vec![Span::styled("● 就绪", Style::new().fg(theme.success))])
                    .description("第一条描述信息"),
                GlassRow::new(vec![Span::styled(
                    "Beta 中文名称",
                    Style::new().fg(theme.fg),
                )])
                .right(vec![Span::styled("2m ago", Style::new().fg(theme.muted))])
                .description("第二条描述信息"),
            ];
            let top = Cell::new(0);
            let list = GlassList {
                title: Some("工作区 · 会话"),
                title_right: vec![Span::styled("2", Style::new().fg(theme.muted))],
                rows: &rows,
                selected: 1,
                top: &top,
                empty: "暂无会话",
                keybar: &[("↵", "打开"), ("n", "新建"), ("Esc", "返回")],
                theme,
                surface_bg: theme.surface_elevated,
            };
            let lines = list.lines(44, 7);
            assert_eq!(lines.len(), 7);
            let rendered: Vec<String> = lines.iter().map(line_text).collect();
            for row in &rendered {
                assert_eq!(row.width(), 44, "row width mismatch: {row:?}");
                assert!(!row.contains('╭') && !row.contains('│') && !row.contains('└'));
            }
            assert!(rendered[0].contains("工作区 · 会话"), "{rendered:?}");
            assert!(rendered[1].starts_with("  Alpha"), "{rendered:?}");
            assert!(rendered[3].starts_with("┃ Beta 中文名称"), "{rendered:?}");
            assert!(rendered[3].ends_with("2m ago "), "{rendered:?}");
            assert!(rendered[4].contains("第二条描述信息"), "{rendered:?}");
            assert!(
                rendered[6].contains("↵ 打开") && rendered[6].contains("Esc 返回"),
                "{rendered:?}"
            );
            assert_eq!(lines[3].spans[0].style.bg, Some(theme.row_focus_bg));
            assert_eq!(lines[1].spans[0].style.bg, Some(theme.surface_elevated));
        }
    }

    #[test]
    fn glass_list_centers_empty_state_and_handles_narrow_cjk() {
        let top = Cell::new(0);
        let list = GlassList {
            title: Some("模型"),
            title_right: Vec::new(),
            rows: &[],
            selected: 0,
            top: &top,
            empty: "暂无可用模型",
            keybar: &[("Esc", "关闭")],
            theme: WidgetTheme::DARK_DEFAULT,
            surface_bg: WidgetTheme::DARK_DEFAULT.bg,
        };
        let lines = list.lines(25, 6);
        let text: Vec<String> = lines.iter().map(line_text).collect();
        for row in &text {
            assert_eq!(row.width(), 25, "{row:?}");
        }
        assert!(text.iter().any(|l| l.contains("暂无可用模型")), "{text:?}");
        assert!(text[5].contains("Esc 关闭"), "{text:?}");
    }
}
