use pulldown_cmark::Alignment;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

pub(super) struct TableBuild {
    pub(super) alignments: Vec<Alignment>,
    pub(super) rows: Vec<Vec<String>>,
    pub(super) row_buf: Vec<String>,
    pub(super) cell_buf: String,
}

impl TableBuild {
    pub(super) fn new(alignments: Vec<Alignment>) -> Self {
        Self {
            alignments,
            rows: Vec::new(),
            row_buf: Vec::new(),
            cell_buf: String::new(),
        }
    }
}

pub(super) fn table_row_line(
    pad: &str,
    cells: &[String],
    col_w: &[usize],
    alignments: &[Alignment],
    content_st: Style,
    border_st: Style,
    width: usize,
) -> Line<'static> {
    let bg = border_st
        .bg
        .map(|c| Style::default().bg(c))
        .unwrap_or_default();
    let mut spans: Vec<Span<'static>> = vec![Span::styled(pad.to_string(), bg)];
    spans.push(Span::styled("│", border_st));
    for (i, cell) in cells.iter().enumerate() {
        let cw = col_w.get(i).copied().unwrap_or(0);
        let aligned = align_cell(cell, cw, alignments.get(i));
        spans.push(Span::styled(" ", content_st));
        spans.push(Span::styled(aligned, content_st));
        spans.push(Span::styled(" ", content_st));
        spans.push(Span::styled("│", border_st));
    }

    let used: usize = spans.iter().map(|s| s.content.width()).sum();
    if used < width {
        spans.push(Span::styled(" ".repeat(width - used), bg));
    }
    Line::from(spans)
}

pub(super) fn align_cell(text: &str, width: usize, alignment: Option<&Alignment>) -> String {
    let cell_w = text.width();
    if cell_w >= width {
        let mut out = String::new();
        let mut used = 0;
        for ch in text.chars() {
            let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + cw > width {
                break;
            }
            out.push(ch);
            used += cw;
        }
        if used < width {
            out.push_str(&" ".repeat(width - used));
        }
        out
    } else {
        let pad = width - cell_w;
        match alignment {
            Some(Alignment::Center) => {
                let left = pad / 2;
                format!("{}{}{}", " ".repeat(left), text, " ".repeat(pad - left))
            }
            Some(Alignment::Right) => format!("{}{}", " ".repeat(pad), text),
            _ => format!("{}{}", text, " ".repeat(pad)),
        }
    }
}
