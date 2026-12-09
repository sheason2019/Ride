//! Declarative terminal layout helpers: a small tree of stacks, rules,
//! markdown blocks and folds, compiled once into the lines a screen draws.

use crate::markdown;
use crate::text::{CONTENT_PAD, LEAD, blank_line};
use crate::theme::{
    BG, MD_NORMAL, MD_THINKING, MUTED_FG, MarkdownTheme, RIDE_ORANGE, RIDE_ORANGE_DIM, TEXT_FG,
    THINKING_FG,
};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

/// Semantic color tone mapped to the active terminal theme.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TuiTone {
    #[default]
    Default,
    Muted,
    Thinking,
    Accent,
    AccentDim,
}

impl TuiTone {
    pub fn style(self, bold: bool) -> Style {
        let fg = match self {
            Self::Default => TEXT_FG,
            Self::Muted => MUTED_FG,
            Self::Thinking => THINKING_FG,
            Self::Accent => RIDE_ORANGE,
            Self::AccentDim => RIDE_ORANGE_DIM,
        };
        let style = Style::new().fg(fg).bg(BG);
        if bold { style.bold() } else { style }
    }

    pub fn markdown_theme(self) -> MarkdownTheme {
        match self {
            Self::Thinking => MD_THINKING,
            Self::Accent | Self::AccentDim => MarkdownTheme {
                bg: BG,
                text_fg: TEXT_FG,
                heading_fg: RIDE_ORANGE,
                inline_code_fg: RIDE_ORANGE_DIM,
                inline_code_bg: BG,
                code_block_fg: MUTED_FG,
                code_block_bg: BG,
                link_fg: RIDE_ORANGE_DIM,
                quote_fg: THINKING_FG,
                border: RIDE_ORANGE_DIM,
            },
            Self::Muted => MarkdownTheme {
                text_fg: MUTED_FG,
                ..MD_NORMAL
            },
            Self::Default => MD_NORMAL,
        }
    }
}

/// One element of a fold header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuiInline {
    text: String,
    tone: TuiTone,
    bold: bool,
}

impl TuiInline {
    pub fn span(text: impl Into<String>, tone: TuiTone) -> Self {
        Self {
            text: text.into(),
            tone,
            bold: false,
        }
    }
}

/// Declarative terminal UI component tree.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum TuiNode {
    #[default]
    Empty,
    /// Vertical stack of child nodes separated by `gap` blank lines.
    VStack { gap: usize, children: Vec<TuiNode> },
    /// Full-width horizontal rule (`─ label ──────────`).
    Rule {
        label: Option<String>,
        tone: TuiTone,
    },
    /// Markdown block rendered with the semantic theme of `tone`.
    Markdown {
        source: String,
        tone: TuiTone,
        indent: usize,
    },
    /// Collapsible section with `▸` / `▾` disclosure arrow.
    Fold {
        block: usize,
        open: bool,
        pad: usize,
        header: Vec<TuiInline>,
        body: Box<TuiNode>,
    },
}

impl TuiNode {
    pub fn vstack(gap: usize, children: impl IntoIterator<Item = TuiNode>) -> Self {
        Self::VStack {
            gap,
            children: children
                .into_iter()
                .filter(|node| !matches!(node, TuiNode::Empty))
                .collect(),
        }
    }

    pub fn rule(label: Option<impl Into<String>>, tone: TuiTone) -> Self {
        Self::Rule {
            label: label.map(Into::into),
            tone,
        }
    }

    pub fn markdown(source: impl Into<String>, tone: TuiTone, indent: usize) -> Self {
        Self::Markdown {
            source: source.into(),
            tone,
            indent,
        }
    }
}

/// Output of compiling a declarative [`TuiNode`] at a given viewport `width`.
#[derive(Clone, Default)]
pub struct CompiledTui {
    pub lines: Vec<Line<'static>>,
    pub thinking_headers: Vec<(usize, usize)>,
}

/// Compiles a declarative [`TuiNode`] tree into terminal [`Line`]s and fold
/// header offsets at `width`.
pub fn compile(node: &TuiNode, width: usize) -> CompiledTui {
    let mut out = CompiledTui::default();
    compile_into(node, width.max(1), &mut out);
    out
}

fn compile_into(node: &TuiNode, width: usize, out: &mut CompiledTui) {
    match node {
        TuiNode::Empty => {}
        TuiNode::VStack { gap, children } => {
            let mut first = true;
            for child in children {
                let mut sub = CompiledTui::default();
                compile_into(child, width, &mut sub);
                if sub.lines.is_empty() {
                    continue;
                }
                if !first {
                    for _ in 0..*gap {
                        out.lines.push(blank_line(width));
                    }
                }
                first = false;
                let base = out.lines.len();
                out.thinking_headers.extend(
                    sub.thinking_headers
                        .into_iter()
                        .map(|(line, block)| (base + line, block)),
                );
                out.lines.extend(sub.lines);
            }
        }
        TuiNode::Rule { label, tone } => {
            let accent = tone.style(false);
            let dim = match tone {
                TuiTone::Accent => TuiTone::AccentDim.style(false),
                other => other.style(false),
            };
            let line = match label.as_deref().filter(|s| !s.is_empty()) {
                Some(text) => {
                    let label_w = unicode_width::UnicodeWidthStr::width(text);
                    Line::from(vec![
                        Span::styled("─", dim),
                        Span::styled(format!(" {text} "), accent),
                        Span::styled("─".repeat(width.saturating_sub(label_w + 3)), dim),
                    ])
                }
                None => Line::from(Span::styled("─".repeat(width), dim)),
            };
            out.lines.push(line);
        }
        TuiNode::Markdown {
            source,
            tone,
            indent,
        } => {
            let mut body = markdown::render_lines_at(source, width, tone.markdown_theme(), *indent);
            body.retain(|line| !line.spans.is_empty());
            if body.is_empty() {
                body.push(Line::from(""));
            }
            out.lines.extend(body);
        }
        TuiNode::Fold {
            block,
            open,
            pad,
            header,
            body,
        } => {
            let header_idx = out.lines.len();
            out.thinking_headers.push((header_idx, *block));
            let arrow = if *open { "▾ " } else { "▸ " };
            let arrow_tone = header.first().map_or(TuiTone::Muted, |item| item.tone);
            let mut spans = vec![Span::styled(
                format!("{}{arrow}", " ".repeat(*pad)),
                arrow_tone.style(false),
            )];
            spans.extend(
                header
                    .iter()
                    .map(|item| Span::styled(item.text.clone(), item.tone.style(item.bold))),
            );
            out.lines.push(Line::from(spans));
            if *open {
                let mut sub = CompiledTui::default();
                compile_into(body, width, &mut sub);
                if !sub.lines.is_empty() {
                    out.lines.push(blank_line(width));
                    let base = out.lines.len();
                    out.thinking_headers.extend(
                        sub.thinking_headers
                            .into_iter()
                            .map(|(line, block)| (base + line, block)),
                    );
                    out.lines.extend(sub.lines);
                }
            }
        }
    }
}

/// Built-in declarative [`TuiNode`] constructors for standard chat elements.
pub fn compaction_node(text: &str, done: bool) -> TuiNode {
    TuiNode::vstack(
        1,
        [
            TuiNode::rule(Some("Conversation Compact Start"), TuiTone::Accent),
            TuiNode::markdown(text, TuiTone::Accent, CONTENT_PAD),
            if done {
                TuiNode::rule(Some("Conversation Compact Completed"), TuiTone::Accent)
            } else {
                TuiNode::Empty
            },
        ],
    )
}

pub fn thinking_node(text: &str, elapsed: Option<&str>, block: usize, open: bool) -> TuiNode {
    let header_text = match elapsed {
        Some(elapsed) => format!("THINKING · {elapsed}"),
        None => "THINKING".to_string(),
    };
    TuiNode::Fold {
        block,
        open,
        pad: CONTENT_PAD,
        header: vec![TuiInline::span(header_text, TuiTone::Thinking)],
        body: Box::new(TuiNode::markdown(
            text,
            TuiTone::Thinking,
            CONTENT_PAD + LEAD,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn a_vstack_separates_its_children_by_the_gap() {
        let node = TuiNode::vstack(
            1,
            [
                TuiNode::markdown("one", TuiTone::Default, 0),
                TuiNode::markdown("two", TuiTone::Default, 0),
            ],
        );
        let compiled = compile(&node, 20);
        assert_eq!(line_text(&compiled.lines[0]).trim_end(), "one");
        assert!(line_text(&compiled.lines[1]).trim().is_empty());
        assert_eq!(line_text(&compiled.lines[2]).trim_end(), "two");
    }

    #[test]
    fn a_rule_labels_its_line() {
        let compiled = compile(&TuiNode::rule(Some("done"), TuiTone::Accent), 20);
        let text = line_text(&compiled.lines[0]);
        assert!(text.contains(" done "), "{text}");
        assert_eq!(unicode_width::UnicodeWidthStr::width(text.as_str()), 20);
    }

    #[test]
    fn a_fold_registers_its_header_and_reveals_its_body() {
        let node = thinking_node("a thought", None, 3, false);
        let closed = compile(&node, 40);
        assert_eq![closed.thinking_headers, vec![(0, 3)]];
        assert_eq![line_text(&closed.lines[0]).trim_end(), " ▸ THINKING"];

        let open = compile(&thinking_node("a thought", None, 3, true), 40);
        assert![line_text(&open.lines[0]).starts_with(" ▾ THINKING")];
        assert![
            open.lines
                .iter()
                .any(|line| line_text(line).contains("a thought"))
        ];
    }
}
