use pulldown_cmark::{Options, Parser};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

pub mod stream;

use crate::text::CONTENT_PAD;
use crate::theme::*;

pub fn render_lines(text: &str, width: usize) -> Vec<Line<'static>> {
    render_lines_at(text, width, MD_NORMAL, CONTENT_PAD)
}

/// Render with the text's indent chosen by the caller — the column a
/// paragraph's first letter sits at — while a block (a code fence, a
/// table, a rule) keeps the block's edge and fills the whole width it
/// is given, so its colour still reads as one bar.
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

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    fn text_of(lines: &[Line]) -> String {
        lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect::<String>()
    }

    #[test]
    fn cjk_text_breaks_between_characters() {
        let text = "这是一段没有任何空格的中文内容它应该在任意字符处折行而不是作为整块跳到下一行";
        let lines = render_lines(text, 20);
        assert!(
            lines.len() > 3,
            "a long CJK run must wrap at width, got {}",
            lines.len()
        );
        for l in &lines {
            let used: usize = l.spans.iter().map(|s| s.content.width()).sum();
            assert!(used <= 20 + 1, "line over width: {used}");
        }
    }

    #[test]
    fn latin_words_stay_whole_but_cjk_does_not() {
        let text = "cargo 这行是中文没有空格 test";
        let lines = render_lines(text, 10);
        let widths: Vec<usize> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.width()).sum())
            .collect();
        let joined = text_of(&lines);
        assert!(widths.len() == 4, "{widths:?}");
        // The Latin words ride whole lines; the CJK run fills the rest by
        // characters, none of it pushed aside as an unbreakable block.
        assert!(widths.iter().all(|w| *w <= 11), "{widths:?}");
        assert!(
            joined.contains("cargo") && joined.contains("test"),
            "{joined:?}"
        );
    }

    #[test]
    fn heading_and_paragraph() {
        let lines = render_lines("# Hello\n\nWorld text.", 80);
        let t = text_of(&lines);
        assert!(t.contains("Hello"));
        assert!(t.contains("World"));
    }

    #[test]
    fn code_block_with_lang() {
        let lines = render_lines("```rust\nfn main() {}\n```", 80);
        let t = text_of(&lines);
        assert!(t.contains("fn main()"), "code content: {t}");
    }

    #[test]
    fn code_block_wraps_long_lines() {
        let long_line = "a".repeat(100);
        let md = format!("```\n{long_line}\n```");
        let lines = render_lines(&md, 20);

        let t = text_of(&lines);
        assert_eq!(t.matches('a').count(), 100, "content truncated: {t}");

        assert!(
            lines.len() > 6,
            "long code line should wrap across rows: {} lines",
            lines.len()
        );
    }

    #[test]
    fn inline_code() {
        let lines = render_lines("Use `cargo build` now.", 80);
        let t = text_of(&lines);
        assert!(t.contains("cargo build"));
    }

    #[test]
    fn unordered_list() {
        let lines = render_lines("- apple\n- banana\n- cherry", 80);
        let t = text_of(&lines);
        assert!(t.contains("apple") && t.contains("banana") && t.contains("cherry"));
    }

    #[test]
    fn ordered_list() {
        let lines = render_lines("1. first\n2. second", 80);
        let t = text_of(&lines);
        assert!(t.contains("1. first") && t.contains("2. second"), "{t}");
    }

    #[test]
    fn blockquote() {
        let lines = render_lines("> wisdom here", 80);
        let t = text_of(&lines);
        assert!(t.contains("wisdom") && t.contains("│"));
    }

    #[test]
    fn table_basic() {
        let md = "| Name | Age |\n|------|-----|\n| Alice | 30 |\n| Bob | 25 |";
        let lines = render_lines(md, 80);
        let t = text_of(&lines);
        assert!(t.contains("Name") && t.contains("Alice") && t.contains("Bob"));
        assert!(t.contains('┌'), "top border");
        assert!(t.contains('┐'), "top-right corner");
        assert!(t.contains('└'), "bottom border");
        assert!(t.contains('┘'), "bottom-right corner");
        assert!(t.contains('┼'), "row separator");
    }

    #[test]
    fn horizontal_rule() {
        let lines = render_lines("before\n\n---\n\nafter", 80);
        let t = text_of(&lines);
        assert!(t.contains("before") && t.contains("after"));
        assert!(t.contains("─"));
    }

    #[test]
    fn bold_italic() {
        let lines = render_lines("**bold** and *italic*", 80);
        let t = text_of(&lines);
        assert!(t.contains("bold") && t.contains("italic"));
    }

    #[test]
    fn nested_list() {
        let md = "- outer\n  - inner";
        let lines = render_lines(md, 80);
        let t = text_of(&lines);
        assert!(t.contains("outer") && t.contains("inner"));
    }

    #[test]
    fn empty_input() {
        let lines = render_lines("", 80);
        assert!(!lines.is_empty());
    }

    #[test]
    fn word_wrap() {
        let long = "word ".repeat(50);
        let lines = render_lines(&long, 20);
        assert!(lines.len() > 1);
    }

    #[test]
    fn table_shrinks_wide_columns() {
        let md = "| short | very long column header |\n|-------|-------------------------|\n| a | bbbbbbbbbbbbbbbbbbb |";
        let lines = render_lines(md, 40);

        let t = text_of(&lines);
        assert!(t.contains("│"));
    }

    #[test]
    fn table_cjk_unicode_width() {
        let md = "| 名字 | 年龄 |\n|------|------|\n| 张三 | 30 |\n| 李四 | 25 |";
        let lines = render_lines(md, 80);
        let t = text_of(&lines);
        assert!(t.contains('┌'), "top border");
        assert!(t.contains('└'), "bottom border");
        assert!(t.contains("张三") && t.contains("李四"));

        assert!(
            t.contains("┌──────┬──────┐"),
            "top border should match CJK width: {t}"
        );
    }

    #[test]
    fn link() {
        let lines = render_lines("[click](https://example.com)", 80);
        let t = text_of(&lines);
        assert!(t.contains("click"));
    }

    #[test]
    fn list_item_continuation_aligns_under_content() {
        let md = "- one two three four five six seven eight nine ten eleven twelve";
        let lines = render_lines(md, 20);
        let second: String = lines[1].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            second.starts_with("  "),
            "continuation indents under the marker: {second:?}"
        );
    }

    #[test]
    fn cjk_list_item_continuation_aligns() {
        let md = "- 这是一段很长的中文列表项内容没有空格也会逐字折行并且续行需要对齐到内容列继续输出更多文字";
        let lines = render_lines(md, 24);
        let second: String = lines[1].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            second.starts_with("  "),
            "CJK continuation indents: {second:?}"
        );
        for (i, l) in lines.iter().enumerate().skip(1) {
            let t: String = l.spans.iter().map(|s| s.content.as_ref()).collect();
            let w = t.trim_end().width();
            assert!(w <= 25, "row {i} within width: {w}: {t:?}");
        }
    }

    /// A fence and a table line up on the same left edge as the prose
    /// around them: whatever indent the caller gives, the blocks share it.
    #[test]
    fn blocks_share_the_prose_left_edge() {
        let md =
            "before\n\n```\ncode line\n```\n\n| a | b |\n| - | - |\n| 1 | 2 |\n| 3 | 4 |\n\nafter";
        let lines = render_lines_at(md, 40, MD_NORMAL, CONTENT_PAD + crate::text::LEAD);
        let rows: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();

        let prose: &String = rows
            .iter()
            .find(|r| r.contains("before"))
            .expect("the prose line");
        let fence: &String = rows
            .iter()
            .find(|r| r.contains("code line"))
            .expect("the code line");
        let table: &String = rows
            .iter()
            .find(|r| r.contains("│ a"))
            .expect("the table header");
        // The fence's colour starts at the prose's edge; the code inside it
        // carries the block's own one-column padding after that.
        let indent = CONTENT_PAD + crate::text::LEAD;
        assert_eq!(
            prose.len() - prose.trim_start().len(),
            indent,
            "the prose sits at the caller's indent: {rows:?}"
        );
        assert_eq!(
            fence.len() - fence.trim_start().len(),
            indent + 1,
            "the code sits one padding column inside the block's edge: {rows:?}"
        );
        assert_eq!(
            prose.len() - prose.trim_start().len(),
            table.len() - table.trim_start().len(),
            "a table sits at the prose's edge: {rows:?}"
        );
    }

    /// A code block's colour starts after the left gutter — the part that
    /// keeps the prose's edge — and runs on to the right edge; the code
    /// itself has one column of the block's own padding before it.
    #[test]
    fn a_code_block_leaves_its_gutter_and_pads_its_text() {
        let md = "```\nlet x = 1;\n```";
        let indent = CONTENT_PAD + crate::text::LEAD;
        let lines = render_lines_at(md, 40, MD_NORMAL, indent);

        let code = lines
            .iter()
            .find(|l| {
                let t: String = l.spans.iter().map(|s| s.content.as_ref()).collect();
                t.contains("let x")
            })
            .expect("the code line");

        let gutter = &code.spans[0];
        assert_eq!(
            gutter.content.as_ref(),
            " ".repeat(indent),
            "the gutter stays the screen's"
        );
        assert_eq!(
            gutter.style.bg,
            Some(crate::theme::BG),
            "the gutter is not painted with the block's colour"
        );
        let painted = code
            .spans
            .iter()
            .skip(1)
            .find(|s| s.style.bg.is_some() && s.style.bg != Some(crate::theme::BG))
            .expect("the block's colour starts after the gutter");
        assert!(
            painted.content.starts_with(' '),
            "one column of the block's own padding before the code: {:?}",
            painted.content
        );
    }

    #[test]
    fn dynamic_light_widget_theme_paints_prose_and_blanks_with_theme_bg() {
        let light = WidgetTheme::LIGHT_DEFAULT;
        let light_bg = ratatui::style::Color::Rgb(245, 247, 250);
        let mut themed = light;
        themed.bg = light_bg;
        let md = themed.markdown_normal();

        let lines = render_lines_at("Hello **world**.\n\nSecond.", 30, md, CONTENT_PAD);
        assert!(lines.len() >= 3);
        for line in &lines {
            for span in &line.spans {
                assert_eq!(span.style.bg, Some(light_bg), "span={span:?}");
            }
        }
    }

    fn find_span<'a>(lines: &'a [Line<'static>], needle: &str) -> &'a ratatui::text::Span<'static> {
        lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content.contains(needle))
            .unwrap_or_else(|| panic!("missing span containing {needle:?} in {lines:?}"))
    }

    fn assert_inline_highlights(label: &str, lines: &[Line<'static>], md: MarkdownTheme) {
        let h1 = find_span(lines, "Top Heading");
        assert_eq!(h1.style.fg, Some(md.heading_fg), "{label} h1 fg");
        assert!(
            h1.style.add_modifier.contains(Modifier::BOLD),
            "{label} h1 bold"
        );

        let h4 = find_span(lines, "Sub Heading");
        assert_eq!(h4.style.fg, Some(md.heading_fg), "{label} h4 fg");
        assert!(
            h4.style.add_modifier.contains(Modifier::BOLD),
            "{label} h4 bold"
        );

        let inline_code = find_span(lines, "cargo check");
        assert_eq!(
            inline_code.style.fg,
            Some(md.inline_code_fg),
            "{label} inline code fg"
        );
        assert_ne!(
            inline_code.style.fg,
            Some(md.text_fg),
            "{label} inline code must differ from body text"
        );
        assert_eq!(
            inline_code.style.bg,
            Some(md.inline_code_bg),
            "{label} inline code bg"
        );

        let strong = find_span(lines, "strong");
        assert!(
            strong.style.add_modifier.contains(Modifier::BOLD),
            "{label} strong"
        );

        let em = find_span(lines, "italic");
        assert!(
            em.style.add_modifier.contains(Modifier::ITALIC),
            "{label} italic"
        );

        let strike = find_span(lines, "old");
        assert_eq!(strike.style.fg, Some(md.quote_fg), "{label} strike fg");
        assert!(
            strike.style.add_modifier.contains(Modifier::CROSSED_OUT),
            "{label} strike modifier"
        );

        let link = find_span(lines, "docs");
        assert_eq!(link.style.fg, Some(md.link_fg), "{label} link fg");
        assert!(
            link.style.add_modifier.contains(Modifier::UNDERLINED),
            "{label} link underline"
        );
    }

    fn assert_block_highlights(label: &str, lines: &[Line<'static>], md: MarkdownTheme) {
        let quote_line = lines
            .iter()
            .find(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
                    .contains("quoted wisdom")
            })
            .expect("quote line");
        let quote_bar = quote_line
            .spans
            .iter()
            .find(|s| s.content.as_ref() == "│")
            .expect("quote bar span");
        assert_eq!(quote_bar.style.fg, Some(md.quote_fg), "{label} quote bar");
        let quote_body = quote_line
            .spans
            .iter()
            .find(|s| s.content.as_ref() == "q")
            .expect("quote body span");
        assert_eq!(quote_body.style.fg, Some(md.quote_fg), "{label} quote body");
        assert!(
            quote_body.style.add_modifier.contains(Modifier::ITALIC),
            "{label} quote italic"
        );

        let bullet = find_span(lines, "• ");
        assert_eq!(bullet.style.fg, Some(md.marker_fg), "{label} bullet marker");
        let ordered = find_span(lines, "1. ");
        assert_eq!(
            ordered.style.fg,
            Some(md.marker_fg),
            "{label} ordered marker"
        );

        let th = find_span(lines, "ColA");
        assert_eq!(th.style.fg, Some(md.heading_fg), "{label} table header fg");
        assert!(
            th.style.add_modifier.contains(Modifier::BOLD),
            "{label} table header bold"
        );

        let rule = find_span(lines, "───");
        assert_eq!(rule.style.fg, Some(md.border), "{label} hr border fg");

        let kw = find_span(lines, "fn");
        assert_eq!(
            kw.style.fg,
            Some(md.syntax.keyword),
            "{label} rust fn keyword"
        );
        assert_eq!(kw.style.bg, Some(md.code_block_bg), "{label} code bg");

        let func = find_span(lines, "main");
        assert_eq!(
            func.style.fg,
            Some(md.syntax.function),
            "{label} rust fn name"
        );

        let str_tok = find_span(lines, "\"hi\"");
        assert_eq!(
            str_tok.style.fg,
            Some(md.syntax.string),
            "{label} rust string"
        );

        let block_comment_cont = find_span(lines, "comment */");
        assert_eq!(
            block_comment_cont.style.fg,
            Some(md.syntax.comment),
            "{label} multiline block comment"
        );
        assert!(
            block_comment_cont
                .style
                .add_modifier
                .contains(Modifier::ITALIC),
            "{label} comment italic"
        );

        let line_comment = find_span(lines, "// inline");
        assert_eq!(
            line_comment.style.fg,
            Some(md.syntax.comment),
            "{label} line comment"
        );
    }

    #[test]
    fn restores_highlight_colors_and_modifiers_across_dark_and_light_themes() {
        let sample = "\
# Top Heading\n\
\n\
#### Sub Heading\n\
\n\
Use `cargo check`, **strong**, *italic*, ~~old~~, and [docs](https://example.com).\n\
\n\
> quoted wisdom\n\
\n\
- bullet item\n\
1. ordered item\n\
\n\
| ColA | ColB |\n\
|------|------|\n\
| val1 | val2 |\n\
\n\
---\n\
\n\
```rust\n\
/* block\n\
   comment */\n\
fn main() {\n\
    let msg = \"hi\"; // inline\n\
}\n\
```";

        for (label, widget_theme) in [
            ("dark", WidgetTheme::DARK_DEFAULT),
            ("light", WidgetTheme::LIGHT_DEFAULT),
        ] {
            let md = widget_theme.markdown_normal();
            let lines = render_lines_at(sample, 72, md, CONTENT_PAD);
            assert_inline_highlights(label, &lines, md);
            assert_block_highlights(label, &lines, md);
        }
    }

    #[test]
    fn markdown_table_fits_the_available_width() {
        use unicode_width::UnicodeWidthStr as W;
        for width in [20usize, 24, 30, 40, 60] {
            let md = "| aaaaaaaaaa | bbbbbbbbbb | cccccccccc |\n\
                      |------------|------------|------------|\n\
                      | vvvvvvvvvv | wwwwwwwwww | xxxxxxxxxx |\n";
            for line in render_lines(md, width) {
                let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                let w = W::width(text.trim_end());
                assert!(
                    w <= width,
                    "table line is {w} wide but the block is {width}: {text:?}"
                );
            }
        }
    }
}
