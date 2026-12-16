//! Host Markdown renderer and streaming cache moved cleanly into `ride-ratatui`.

use pulldown_cmark::{Options, Parser};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use crate::engine::theme::{MD_NORMAL, MarkdownTheme};
use crate::engine::widgets::text::CONTENT_PAD;

pub mod stream;

pub fn render_lines(text: &str, width: usize) -> Vec<Line<'static>> {
    render_lines_at(text, width, MD_NORMAL, CONTENT_PAD)
}

pub fn render_lines_at(
    text: &str,
    width: usize,
    theme: MarkdownTheme,
    indent: usize,
) -> Vec<Line<'static>> {
    let width = width.max(1);
    let inner_w = width.saturating_sub(indent).max(1);
    let pad = " ".repeat(indent);

    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    let parser = Parser::new_ext(text, opts);

    let mut r = Renderer::new(width, inner_w, pad, theme);
    for event in parser {
        r.handle(event);
    }
    r.finish();
    r.out
}

#[derive(Clone, Copy, Default, PartialEq)]
struct InlineStyle {
    bold: bool,
    italic: bool,
    code: bool,
    link: bool,
    strike: bool,
}

impl InlineStyle {
    fn to_style(self, heading_level: usize, quote: bool, theme: MarkdownTheme) -> Style {
        let mut m = Modifier::empty();
        if self.bold || heading_level > 0 {
            m |= Modifier::BOLD;
        }
        if self.italic || (quote && heading_level == 0 && !self.code) {
            m |= Modifier::ITALIC;
        }
        if self.strike {
            m |= Modifier::CROSSED_OUT;
        }
        if self.link {
            m |= Modifier::UNDERLINED;
        }

        let (fg, bg) = if self.code {
            let fg = if self.link {
                theme.link_fg
            } else {
                theme.inline_code_fg
            };
            (fg, theme.inline_code_bg)
        } else if self.link {
            (theme.link_fg, theme.bg)
        } else if heading_level > 0 {
            (theme.heading_fg, theme.bg)
        } else if self.strike || quote {
            (theme.quote_fg, theme.bg)
        } else {
            (theme.text_fg, theme.bg)
        };

        let mut s = Style::default().bg(bg).fg(fg);
        if !m.is_empty() {
            s = s.add_modifier(m);
        }
        s
    }
}

mod highlight;
mod renderer;
mod table;
mod wrap;

use renderer::Renderer;
