//! Incremental rendering for an answer that arrives one tail at a time. The
//! settled prefix — everything up to the last top-level blank line no later
//! growth can reflow — renders once and is kept; the moving tail re-renders
//! every frame; and a finished text is rendered whole by the caller, exactly
//! the lines a single pass makes.

use ratatui::style::{Color, Style};
use ratatui::text::Line;

use super::render_lines_at;
use crate::engine::theme::MarkdownTheme;
use crate::engine::widgets::text::{blank_line_bg, lead_span};

/// The wrap one streaming answer keeps across frames: what has settled, and
/// the lines it rendered to.
#[derive(Clone, Default)]
pub struct StreamMarkdownCache {
    width: usize,
    indent: usize,
    lead: bool,
    theme: Option<MarkdownTheme>,
    /// Byte length of the settled prefix: it ends on a top-level blank line,
    /// never inside an unclosed fence or a table.
    stable_bytes: usize,
    /// The settled prefix as text, so a rewrite of what came before is seen
    /// and paid for in full.
    stable_prefix: String,
    /// The settled prefix's rendered lines.
    stable_lines: Vec<Line<'static>>,
}

impl StreamMarkdownCache {
    /// The lines `text` draws at this frame: everything settled since the
    /// last call kept as it was, only the moving tail re-rendered. A text
    /// that no longer begins with what was settled — an edit, a rewrite —
    /// pays for itself from the first byte again.
    pub fn render(
        &mut self,
        text: &str,
        width: usize,
        theme: MarkdownTheme,
        indent: usize,
        lead: bool,
    ) -> Vec<Line<'static>> {
        let width = width.max(1);
        if self.width != width
            || self.indent != indent
            || self.lead != lead
            || self.theme != Some(theme)
            || !text.starts_with(&self.stable_prefix)
        {
            *self = Self {
                width,
                indent,
                lead,
                theme: Some(theme),
                ..Self::default()
            };
        }

        if self.stable_bytes < text.len() {
            let split = find_stable_split(&text[self.stable_bytes..]);
            if split > 0 {
                let settled = &text[self.stable_bytes..self.stable_bytes + split];
                let mut fresh = render_lines_at(settled, width, theme, indent);
                fresh.retain(|line| !line.spans.is_empty());
                if self.stable_lines.is_empty() {
                    open_with_lead(&mut fresh, lead, indent, theme.text_fg, theme.bg);
                } else if !fresh.is_empty() {
                    fresh.insert(0, blank_line_bg(width, theme.bg));
                }
                self.stable_lines.extend(fresh);
                self.stable_bytes += split;
                self.stable_prefix.clear();
                self.stable_prefix.push_str(&text[..self.stable_bytes]);
            }
        }

        let mut out = self.stable_lines.clone();
        if self.stable_bytes < text.len() {
            let mut tail = render_lines_at(&text[self.stable_bytes..], width, theme, indent);
            tail.retain(|line| !line.spans.is_empty());
            if !self.stable_lines.is_empty() && !tail.is_empty() {
                out.push(blank_line_bg(width, theme.bg));
            }
            if self.stable_lines.is_empty() {
                open_with_lead(&mut tail, lead, indent, theme.text_fg, theme.bg);
            }
            out.extend(tail);
        }
        if out.is_empty() {
            out.push(Line::from(""));
        }
        out
    }

    /// The wrap a settled answer keeps: none. It was rendered whole, and
    /// nothing reads its incremental state again — a finished reply does
    /// not carry a second copy of itself in the cache.
    pub fn keep_while_streaming(self, streaming: bool) -> Self {
        if streaming { self } else { Self::default() }
    }
}

/// The reply's first line opens on the filled circle, the mark of an answer:
/// the same pad the block's own edge had becomes the mark's column.
fn open_with_lead(
    lines: &mut [Line<'static>],
    lead: bool,
    indent: usize,
    lead_fg: Color,
    lead_bg: Color,
) {
    if !lead {
        return;
    }
    if let Some(first) = lines.first_mut()
        && let Some(span) = first.spans.first_mut()
        && span.content.trim().is_empty()
        && span.content.len() == indent
    {
        *span = lead_span(Some(("●", Style::new().fg(lead_fg))), lead_bg);
    }
}

/// The byte offset that ends the last line a growing text can safely keep
/// rendered: a top-level blank line, outside fences and tables, with more
/// content after it. Conservative by design — it would rather cut nothing
/// than cut into a block a later append would have to reflow, and an
/// ordered list freezes the cut for good: its numbering may re-flow.
fn find_stable_split(text: &str) -> usize {
    let mut last_safe_end = 0usize;
    let mut candidate: Option<usize> = None;
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_table = false;
    let mut frozen = false;
    let mut seen_content = false;
    let mut at = 0usize;
    for line in text.split_inclusive('\n') {
        let end = at + line.len();
        let body = line.trim_end_matches(['\n', '\r']);
        let lead = body.trim_start();
        let blank = lead.is_empty();
        if let Some((ch, len)) = in_fence {
            // A closing fence runs the same mark, at least as long as the
            // line that opened it, and nothing else — within three spaces
            // of the margin, as the opening fence may have been.
            let t = lead.trim_end();
            let run = t.chars().take_while(|&c| c == ch).count();
            if run >= len && t[run..].trim().is_empty() {
                in_fence = None;
            }
        } else if blank {
            // Leading blank lines belong to no settled block: cutting at one
            // would put the reply's own first mark on the wrong line.
            if in_table {
                in_table = false;
            } else if !frozen && seen_content {
                candidate = Some(end);
            }
        } else {
            seen_content = true;
            // Content after the empty line confirms it: the cut before it
            // can stand — unless the content reaches back into what the
            // cut would sever, an indented continuation, a quote's tail,
            // or a table, whose leading separator depends on what is
            // rendered before it.
            if let Some(cut) = candidate.take()
                && !body.starts_with([' ', '\t'])
                && !lead.starts_with('>')
                && !lead.starts_with('|')
            {
                last_safe_end = cut;
            }
            if let Some(marker) = fence_marker(lead) {
                in_fence = Some(marker);
            } else if lead.starts_with('|') {
                in_table = true;
            } else if ordered_item(lead) {
                frozen = true;
            }
        }
        at = end;
    }
    last_safe_end
}

/// A fenced code block's opening line: three or more backticks or tildes.
fn fence_marker(lead: &str) -> Option<(char, usize)> {
    let ch = lead.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let run = lead.chars().take_while(|&c| c == ch).count();
    (run >= 3).then_some((ch, run))
}

/// An ordered list's line: digits, a dot, a space — the numbering whose
/// re-flow a settled cut cannot survive.
fn ordered_item(lead: &str) -> bool {
    let digits = lead.chars().take_while(|c| c.is_ascii_digit()).count();
    digits > 0
        && digits <= 9
        && lead[digits..].starts_with('.')
        && lead[digits + 1..].starts_with(' ')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::theme::MD_NORMAL;
    use crate::engine::widgets::text::{CONTENT_PAD, LEAD};

    /// A growing answer — CJK paragraphs, a fenced block, a table — read one
    /// to five chars at a time ends at exactly the lines a single pass makes,
    /// and something has settled long before the end.
    #[test]
    fn a_stream_grows_to_the_lines_a_single_pass_makes() {
        let full = "第一段开场，足够长以跨过一次折行的边界。\n\n第二段带 **强调** 与 `代码`。\n\n```rust\nfn main() {\n    println!(\"你好\");\n}\n```\n\n| 列一 | 列二 |\n|------|------|\n| 值一 | 值二 |\n\n结尾段落，中文。\n";
        let width = 40usize;
        let indent = CONTENT_PAD + LEAD;
        let mut cache = StreamMarkdownCache::default();

        let chars: Vec<char> = full.chars().collect();
        let mut grown = String::new();
        let mut at = 0usize;
        let mut settled_early = false;
        while at < chars.len() {
            let step = 1 + at % 5;
            for ch in &chars[at..(at + step).min(chars.len())] {
                grown.push(*ch);
            }
            at = (at + step).min(chars.len());
            let _ = cache.render(&grown, width, MD_NORMAL, indent, false);
            if cache.stable_bytes > 0 {
                settled_early = true;
            }
        }
        assert!(settled_early, "something settled before the end");

        let streamed = cache.render(full, width, MD_NORMAL, indent, false);
        let single = render_lines_at(full, width, MD_NORMAL, indent);
        assert_eq!(streamed, single);
    }

    /// An edit below the stream's surface — a rewrite of what had settled —
    /// is paid for from the first byte: the cache resets and the lines are
    /// the ones the rewritten text makes whole.
    #[test]
    fn a_rewrite_below_the_surface_resets_the_cut() {
        let first = "旧的段落，已经落定。\n\n正在打字的尾巴。\n";
        let width = 40usize;
        let indent = CONTENT_PAD + LEAD;
        let mut cache = StreamMarkdownCache::default();
        let _ = cache.render(first, width, MD_NORMAL, indent, false);
        assert!(cache.stable_bytes > 0, "the first paragraph settled");

        let rewritten = "新的段落，从头再来。\n\n正在打字的尾巴。\n";
        let streamed = cache.render(rewritten, width, MD_NORMAL, indent, false);
        let single = render_lines_at(rewritten, width, MD_NORMAL, indent);
        assert_eq!(streamed, single);
        assert_eq!(cache.stable_prefix, rewritten[..cache.stable_bytes]);
    }

    /// An ordered list freezes the cut: numbering that may re-flow never
    /// leaves a settled block behind it.
    #[test]
    fn an_ordered_list_freezes_the_settled_cut() {
        let full = "先说结论。\n\n1. 第一步\n2. 第二步\n";
        let width = 40usize;
        let indent = CONTENT_PAD + LEAD;
        let mut cache = StreamMarkdownCache::default();
        let _ = cache.render(full, width, MD_NORMAL, indent, false);
        // The cut stands at the paragraph's blank line, never past the list.
        assert!(
            cache.stable_bytes <= full.find("1. ").unwrap_or(full.len()),
            "the cut stays before the ordered list: {}",
            cache.stable_bytes
        );
        let streamed = cache.render(full, width, MD_NORMAL, indent, false);
        let single = render_lines_at(full, width, MD_NORMAL, indent);
        assert_eq!(streamed, single);
    }

    /// A blank line followed by an indented continuation cuts nothing: the
    /// indentation reaches back into the block above it (a list's item, or a
    /// code block waiting to happen), and a quote's tail reaches too.
    #[test]
    fn an_indented_continuation_never_settles_the_cut() {
        let width = 40usize;
        let indent = CONTENT_PAD + LEAD;

        for (full, marker) in [
            ("- 第一项\n\n  续段仍在列表里。\n", "  续段"),
            ("正文一行。\n\n    像是代码块的缩进。\n", "    像是"),
            ("> 引用开头。\n\n> 引用继续。\n", "> 引用继续"),
        ] {
            let mut cache = StreamMarkdownCache::default();
            let _ = cache.render(full, width, MD_NORMAL, indent, false);
            let cut = full.find(marker).unwrap();
            assert!(
                cache.stable_bytes <= cut,
                "the cut stays before the continuation: {} vs {cut}",
                cache.stable_bytes
            );
            let streamed = cache.render(full, width, MD_NORMAL, indent, false);
            let single = render_lines_at(full, width, MD_NORMAL, indent);
            assert_eq!(streamed, single, "for {full:?}");
        }
    }

    /// A closing fence may carry up to three spaces of its own indent: it
    /// still closes the block that opened with the same mark.
    #[test]
    fn an_indented_closing_fence_closes_the_block() {
        let full = "```rust\nfn main() {}\n   ```\n\n后续段落。\n";
        let width = 40usize;
        let indent = CONTENT_PAD + LEAD;
        let mut cache = StreamMarkdownCache::default();
        let _ = cache.render(full, width, MD_NORMAL, indent, false);
        let cut = full.find("后续段落").unwrap();
        assert!(
            cache.stable_bytes >= cut,
            "the block after the indented close settled: {}",
            cache.stable_bytes
        );
        let streamed = cache.render(full, width, MD_NORMAL, indent, false);
        let single = render_lines_at(full, width, MD_NORMAL, indent);
        assert_eq!(streamed, single);
    }

    /// Blank lines before the answer's first word belong to no block: the
    /// reply's own mark still opens the first line that exists.
    #[test]
    fn leading_blank_lines_never_settle_and_the_mark_stays() {
        let full = "\n\nhello\n";
        let width = 40usize;
        let indent = CONTENT_PAD + LEAD;
        let mut cache = StreamMarkdownCache::default();
        let _ = cache.render(full, width, MD_NORMAL, indent, true);
        assert_eq!(cache.stable_bytes, 0, "nothing before content settles");

        let streamed = cache.render(full, width, MD_NORMAL, indent, true);
        let said = |lines: &[Line<'static>]| -> Vec<String> {
            lines
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect()
        };
        let plain = said(&render_lines_at(full, width, MD_NORMAL, indent));
        let marked = said(&streamed);
        assert_eq!(marked.len(), plain.len(), "{marked:?} vs {plain:?}");
        assert!(
            marked[0].contains('●') && !plain[0].contains('●'),
            "the mark opens the first real line: {marked:?}"
        );
        assert_eq!(&marked[1..], &plain[1..]);
    }
}
