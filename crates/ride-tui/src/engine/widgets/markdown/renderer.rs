use pulldown_cmark::{Event, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use unicode_width::UnicodeWidthStr;

use super::InlineStyle;
use super::highlight::CodeHighlighter;
use super::table::{TableBuild, table_row_line};
use super::wrap::{
    blank_line, code_block_line, code_block_styled_line, full_width_line, is_box_drawing,
    preserved_line, wrap_inline, wrap_styled_code_line,
};
use crate::engine::theme::MarkdownTheme;
use crate::engine::widgets::text::CONTENT_PAD;

/// The room a code block leaves between its colour's inner edge and the code
/// itself: the block is a surface, and text sitting on its very edge reads
/// as a mistake.
const INNER_PAD: usize = CONTENT_PAD;

#[derive(Clone)]
struct ListCtx {
    ordered: bool,
    counter: u64,
}

pub(super) struct Renderer {
    width: usize,
    inner_w: usize,
    pad: String,
    /// The edge a block — a code fence, a table, a rule — sits at, and the
    /// room it has: blocks span the width they are given, whatever the
    /// text's own indent, so a fence's colour still reads as one bar.
    block_pad: String,
    block_inner: usize,
    pub(super) out: Vec<Line<'static>>,
    inline: Vec<(char, Style)>,
    style: InlineStyle,
    heading_level: usize,
    in_code: bool,
    code_lang: String,
    code_buf: String,
    list_stack: Vec<ListCtx>,
    quote_depth: usize,
    item_prefix: String,
    table: Option<TableBuild>,
    need_separator: bool,
    theme: MarkdownTheme,
}

impl Renderer {
    pub(super) fn new(width: usize, inner_w: usize, pad: String, theme: MarkdownTheme) -> Self {
        // A block — a fence, a table, a rule — sits at the same edge the
        // prose does: it shares the caller's indent, so everything a reply
        // draws lines up on one left edge instead of the blocks hanging a
        // column or two to the left of the words around them.
        let block_pad = pad.clone();
        let block_inner = width.saturating_sub(pad.len()).max(1);
        Self {
            width,
            inner_w,
            pad,
            block_pad,
            block_inner,
            out: Vec::new(),
            inline: Vec::new(),
            style: InlineStyle::default(),
            heading_level: 0,
            in_code: false,
            code_lang: String::new(),
            code_buf: String::new(),
            list_stack: Vec::new(),
            quote_depth: 0,
            item_prefix: String::new(),
            table: None,
            need_separator: false,
            theme,
        }
    }

    fn separator(&mut self) {
        if self.need_separator && !self.out.is_empty() {
            self.out.push(blank_line(self.width, self.theme.bg));
        }
        self.need_separator = true;
    }

    // A markdown event table: one arm per event kind pulldown-cmark emits.
    #[allow(
        clippy::too_many_lines,
        reason = "DEBT: one arm per markdown event kind, each two to four lines"
    )]
    pub(super) fn handle(&mut self, event: Event) {
        if let Some(tbl) = &mut self.table {
            match &event {
                Event::Start(Tag::Table(_)) => {}
                Event::End(TagEnd::Table) => {
                    let tbl = self.table.take().unwrap();
                    self.separator();
                    self.render_table(tbl);
                    return;
                }
                Event::Start(Tag::TableHead) | Event::Start(Tag::TableRow) => {
                    tbl.row_buf.clear();
                    return;
                }
                Event::End(TagEnd::TableHead) | Event::End(TagEnd::TableRow) => {
                    tbl.rows.push(std::mem::take(&mut tbl.row_buf));
                    return;
                }
                Event::Start(Tag::TableCell) => {
                    tbl.cell_buf.clear();
                    return;
                }
                Event::End(TagEnd::TableCell) => {
                    tbl.row_buf.push(std::mem::take(&mut tbl.cell_buf));
                    return;
                }
                Event::Text(s) | Event::Code(s) => {
                    tbl.cell_buf.push_str(s);
                    return;
                }
                _ => {
                    return;
                }
            }
        }

        match event {
            Event::Start(Tag::Paragraph) => {
                self.separator();
            }
            Event::End(TagEnd::Paragraph) | Event::End(TagEnd::Item) => {
                self.flush_inline();
            }

            Event::Start(Tag::Heading { level, .. }) => {
                self.separator();
                self.flush_inline();
                self.heading_level = level as usize;
            }
            Event::End(TagEnd::Heading(_)) => {
                self.flush_inline();
                self.heading_level = 0;
            }

            Event::Start(Tag::CodeBlock(kind)) => {
                self.separator();
                self.flush_inline();
                self.in_code = true;
                self.code_buf.clear();
                self.code_lang = match kind {
                    pulldown_cmark::CodeBlockKind::Fenced(lang) => lang.into_string(),
                    _ => String::new(),
                };
            }
            Event::End(TagEnd::CodeBlock) => {
                self.flush_code_block();
                self.in_code = false;
            }

            Event::Start(Tag::List(start)) => {
                self.separator();
                self.flush_inline();
                self.list_stack.push(ListCtx {
                    ordered: start.is_some(),
                    counter: start.map_or(0, |start| start.saturating_sub(1)),
                });
            }
            Event::End(TagEnd::List(_)) => {
                self.flush_inline();
                self.list_stack.pop();
            }

            Event::Start(Tag::Item) => {
                self.flush_inline();
                self.compute_item_prefix();
            }
            Event::Start(Tag::BlockQuote { .. }) => {
                self.separator();
                self.flush_inline();
                self.quote_depth += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                self.flush_inline();
                if self.quote_depth > 0 {
                    self.quote_depth -= 1;
                }
            }

            Event::Start(Tag::Table(alignments)) => {
                self.separator();
                self.flush_inline();
                self.table = Some(TableBuild::new(alignments));
            }

            Event::Start(Tag::Strong) => {
                self.style.bold = true;
            }
            Event::End(TagEnd::Strong) => {
                self.style.bold = false;
            }
            Event::Start(Tag::Emphasis) => {
                self.style.italic = true;
            }
            Event::End(TagEnd::Emphasis) => {
                self.style.italic = false;
            }
            Event::Start(Tag::Link { .. }) => {
                self.style.link = true;
            }
            Event::End(TagEnd::Link) => {
                self.style.link = false;
            }
            Event::Start(Tag::Strikethrough) => {
                self.style.strike = true;
            }
            Event::End(TagEnd::Strikethrough) => {
                self.style.strike = false;
            }

            Event::Text(s) => {
                if self.in_code {
                    self.code_buf.push_str(&s);
                } else {
                    let st =
                        self.style
                            .to_style(self.heading_level, self.quote_depth > 0, self.theme);
                    self.inline.reserve(s.len());
                    for ch in s.chars() {
                        self.inline.push((ch, st));
                    }
                }
            }
            // Inline code and math are drawn the same way: the code style,
            // then each character pushed with it.
            Event::Code(s) | Event::InlineMath(s) | Event::DisplayMath(s) => {
                self.style.code = true;
                let st = self
                    .style
                    .to_style(self.heading_level, self.quote_depth > 0, self.theme);
                self.inline.reserve(s.len());
                for ch in s.chars() {
                    self.inline.push((ch, st));
                }
                self.style.code = false;
            }
            Event::SoftBreak => {
                self.inline.push(('\n', Style::default().bg(self.theme.bg)));
            }
            Event::HardBreak => {
                self.flush_inline();
                self.push_blank();
            }
            Event::Rule => {
                self.separator();
                self.flush_inline();
                self.push_rule();
            }

            _ => {}
        }
    }

    fn compute_item_prefix(&mut self) {
        let depth = self.list_stack.len();
        let indent = (depth - 1) * 2;
        let marker = match self.list_stack.last_mut() {
            Some(ctx) if ctx.ordered => {
                ctx.counter += 1;
                format!("{}. ", ctx.counter)
            }
            Some(_) => "• ".to_string(),
            None => String::new(),
        };
        self.item_prefix = format!("{}{}", " ".repeat(indent), marker);
    }

    fn flush_inline(&mut self) {
        if self.inline.is_empty() && self.item_prefix.is_empty() && self.quote_depth == 0 {
            return;
        }
        if self.inline.is_empty() {
            self.push_blank();
            self.item_prefix.clear();
            return;
        }

        let prefix = if !self.item_prefix.is_empty() {
            std::mem::take(&mut self.item_prefix)
        } else if self.quote_depth > 0 {
            "│ ".to_string()
        } else {
            String::new()
        };

        let prefix_style = if self.quote_depth > 0 {
            Style::default().bg(self.theme.bg).fg(self.theme.quote_fg)
        } else if !prefix.is_empty() {
            Style::default().bg(self.theme.bg).fg(self.theme.marker_fg)
        } else {
            Style::default().bg(self.theme.bg).fg(self.theme.text_fg)
        };

        // The prefix joins the buffer; with none, the buffer itself is
        // handed over whole — nothing copies a long line twice.
        let mut chars: Vec<(char, Style)> = if prefix.is_empty() {
            std::mem::take(&mut self.inline)
        } else {
            let mut chars = Vec::with_capacity(prefix.len() + self.inline.len());
            chars.extend(prefix.chars().map(|ch| (ch, prefix_style)));
            chars.append(&mut self.inline);
            chars
        };

        let has_box_art = chars.iter().any(|(c, _)| is_box_drawing(*c));

        if has_box_art {
            for segment in chars.split(|(c, _)| *c == '\n') {
                if segment.is_empty() {
                    self.push_blank();
                } else {
                    self.out.push(preserved_line(
                        segment,
                        &self.pad,
                        self.width,
                        self.theme.bg,
                    ));
                }
            }
        } else {
            // A soft break is a space to the wrapper; fixed in place.
            for (c, _) in &mut chars {
                if *c == '\n' {
                    *c = ' ';
                }
            }
            let hanging = prefix.width();
            let lines = wrap_inline(&chars, self.inner_w, &self.pad, self.theme.bg, hanging);
            self.out.extend(lines);
        }
    }

    fn flush_code_block(&mut self) {
        let code_style = Style::default()
            .bg(self.theme.code_block_bg)
            .fg(self.theme.code_block_fg);
        let bg = self.theme.code_block_bg;

        // The block's own padding inside its colour, beside the gutter that
        // is the screen's: a line reads as the code with room around it, not
        // as text pressed against the block's left edge.
        self.out.push(code_block_line(
            &self.block_pad,
            self.theme.bg,
            INNER_PAD,
            "",
            self.width,
            code_style,
            bg,
        ));

        let mut highlighter = CodeHighlighter::new(&self.code_lang);
        let max_w = self.block_inner.saturating_sub(INNER_PAD);
        for raw in self.code_buf.lines() {
            let styled = highlighter.highlight_line(raw, self.theme);
            for segment in wrap_styled_code_line(&styled, max_w) {
                self.out.push(code_block_styled_line(
                    &self.block_pad,
                    self.theme.bg,
                    INNER_PAD,
                    &segment,
                    self.width,
                    code_style,
                    bg,
                ));
            }
        }

        self.out.push(code_block_line(
            &self.block_pad,
            self.theme.bg,
            INNER_PAD,
            "",
            self.width,
            code_style,
            bg,
        ));
    }

    fn render_table(&mut self, tbl: TableBuild) {
        let n_cols = tbl.alignments.len();
        if n_cols == 0 || tbl.rows.is_empty() {
            return;
        }

        if tbl.rows.len() < 2 {
            return;
        }

        let mut col_w: Vec<usize> = vec![1; n_cols];
        for row in &tbl.rows {
            for (i, cell) in row.iter().enumerate() {
                if i < n_cols {
                    col_w[i] = col_w[i].max(cell.width());
                }
            }
        }

        let cell_pad = 2usize;
        let overhead = n_cols + 1 + n_cols * cell_pad;
        let avail = self.block_inner.saturating_sub(overhead);
        let total: usize = col_w.iter().sum();
        if total > avail && avail > 0 {
            const MIN_W: usize = 3;

            let shrinkable: usize = col_w.iter().map(|w| w.saturating_sub(MIN_W)).sum();
            let target_shrink = total - avail;
            for w in &mut col_w {
                let s = w.saturating_sub(MIN_W);
                let Some(shrink) = (s * target_shrink).checked_div(shrinkable) else {
                    break;
                };
                *w = w.saturating_sub(shrink).max(MIN_W);
            }
            while col_w.iter().sum::<usize>() > avail {
                let Some(i) = col_w
                    .iter()
                    .enumerate()
                    .filter(|(_, w)| **w > MIN_W)
                    .max_by_key(|(_, w)| **w)
                    .map(|(i, _)| i)
                else {
                    break;
                };
                col_w[i] -= 1;
            }
        }

        let bw = |w: usize| w + cell_pad;

        let outer_bg = self.theme.bg;
        let border_st = Style::default().bg(outer_bg).fg(self.theme.border);
        let head_st = Style::default()
            .bg(outer_bg)
            .fg(self.theme.heading_fg)
            .add_modifier(Modifier::BOLD);
        let cell_st = Style::default().bg(outer_bg).fg(self.theme.text_fg);

        let mut top = format!("{}┌", self.block_pad);
        for (i, w) in col_w.iter().enumerate() {
            top.push_str(&"─".repeat(bw(*w)));
            top.push(if i + 1 < n_cols { '┬' } else { '┐' });
        }
        self.out
            .push(full_width_line(&top, self.width, border_st, outer_bg));

        let header = &tbl.rows[0];
        self.out.push(table_row_line(
            self.block_pad.as_str(),
            header,
            &col_w,
            &tbl.alignments,
            head_st,
            border_st,
            self.width,
        ));

        for row in &tbl.rows[1..] {
            let mut sep = format!("{}├", self.block_pad);
            for (i, w) in col_w.iter().enumerate() {
                sep.push_str(&"─".repeat(bw(*w)));
                sep.push(if i + 1 < n_cols { '┼' } else { '┤' });
            }
            self.out
                .push(full_width_line(&sep, self.width, border_st, outer_bg));

            self.out.push(table_row_line(
                self.block_pad.as_str(),
                row,
                &col_w,
                &tbl.alignments,
                cell_st,
                border_st,
                self.width,
            ));
        }

        let mut bot = format!("{}└", self.block_pad);
        for (i, w) in col_w.iter().enumerate() {
            bot.push_str(&"─".repeat(bw(*w)));
            bot.push(if i + 1 < n_cols { '┴' } else { '┘' });
        }
        self.out
            .push(full_width_line(&bot, self.width, border_st, outer_bg));
    }

    fn push_rule(&mut self) {
        let bar: String = std::iter::repeat_n('─', self.block_inner).collect();
        let line = format!("{}{}", self.block_pad, bar);
        let st = Style::default().bg(self.theme.bg).fg(self.theme.border);
        self.out
            .push(full_width_line(&line, self.width, st, self.theme.bg));
    }

    fn push_blank(&mut self) {
        self.out.push(blank_line(self.width, self.theme.bg));
    }

    pub(super) fn finish(&mut self) {
        self.flush_inline();
        if self.out.is_empty() {
            self.out.push(blank_line(self.width, self.theme.bg));
        }
    }
}
