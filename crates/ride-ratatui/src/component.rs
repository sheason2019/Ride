//! Declarative TUI component primitives (`TuiNode`, `TuiInline`, `TuiTone`) and
//! the `ride:ratatui@0.1.0` KOA onion presenter.
//!
//! Built-in TUI views are the `Core` of an [`Orchestrator`] onion; external
//! `.wasm` TUI plugins may wrap `present-row` / `present-part` and decorate
//! the returned declarative [`TuiNode`] trees without manual width arithmetic.

use crate::markdown;
use crate::text::{CONTENT_PAD, LEAD, blank_line, with_edge, wrapped};
use crate::theme::{
    BG, CODE_FG, ERROR_FG, MD_NORMAL, MD_THINKING, MUTED_FG, MarkdownTheme, RIDE_ORANGE,
    RIDE_ORANGE_DIM, TEXT_FG, THINKING_FG, TOOL_WARN_FG,
};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_kernel::view::{ChatPart, NoticePart, PromptRole, PromptStatus, PromptView, ToolStatus};
use ride_kernel::{
    Bus, BusModule, ModuleManifest, ModulePhase, ModuleTarget, OnionInvocation, OnionSchema,
    Orchestrator, RidePaths, Val, val_into_serde, wit_interface_matches,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use unicode_width::UnicodeWidthStr;

/// Semantic color tone mapped to the active terminal theme.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TuiTone {
    #[default]
    Default,
    Muted,
    Thinking,
    Accent,
    AccentDim,
    Success,
    Warning,
    Error,
}

impl TuiTone {
    pub fn style(self, bold: bool) -> Style {
        let fg = match self {
            Self::Default => TEXT_FG,
            Self::Muted => MUTED_FG,
            Self::Thinking => THINKING_FG,
            Self::Accent => RIDE_ORANGE,
            Self::AccentDim => RIDE_ORANGE_DIM,
            Self::Success => CODE_FG,
            Self::Warning => TOOL_WARN_FG,
            Self::Error => ERROR_FG,
        };
        let style = Style::new().fg(fg).bg(BG);
        if bold { style.bold() } else { style }
    }

    pub fn markdown_theme(self) -> MarkdownTheme {
        match self {
            Self::Thinking => MD_THINKING,
            Self::Accent | Self::AccentDim => MarkdownTheme {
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
            _ => MD_NORMAL,
        }
    }
}

/// Which fold table in `HistoryList` a [`TuiNode::Fold`] registers its header
/// line offset into.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FoldKind {
    #[default]
    Tool,
    Thinking,
}

/// An inline element inside a single horizontal row ([`TuiNode::HStack`] or
/// [`TuiNode::Fold`] header).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TuiInline {
    Span {
        text: String,
        #[serde(default)]
        tone: TuiTone,
        #[serde(default)]
        bold: bool,
    },
    Badge {
        label: String,
        #[serde(default)]
        tone: TuiTone,
    },
    /// Expands to fill remaining horizontal width so trailing elements align
    /// flush right without manual width math.
    Spacer,
}

impl TuiInline {
    pub fn span(text: impl Into<String>, tone: TuiTone) -> Self {
        Self::Span {
            text: text.into(),
            tone,
            bold: false,
        }
    }

    pub fn bold(text: impl Into<String>, tone: TuiTone) -> Self {
        Self::Span {
            text: text.into(),
            tone,
            bold: true,
        }
    }

    pub fn badge(label: impl Into<String>, tone: TuiTone) -> Self {
        Self::Badge {
            label: label.into(),
            tone,
        }
    }

    pub fn spacer() -> Self {
        Self::Spacer
    }
}

/// Declarative terminal UI component tree.
///
/// Built-in TUI views and external `ride:ratatui@0.1.0` Wasm modules construct
/// [`TuiNode`] trees declaratively; [`compile`] lays them out into
/// `Line<'static>` buffers and fold header anchors for `HistoryList`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TuiNode {
    #[default]
    Empty,
    /// Vertical stack of child nodes separated by `gap` blank lines.
    VStack {
        #[serde(default)]
        gap: usize,
        children: Vec<TuiNode>,
    },
    /// Single horizontal line with automatic `Spacer` expansion.
    HStack {
        #[serde(default)]
        pad: usize,
        children: Vec<TuiInline>,
    },
    /// Left gutter prefix (e.g. `" "` or `" │ "`) applied to every line of `child`.
    Gutter {
        marker: String,
        #[serde(default)]
        tone: TuiTone,
        child: Box<TuiNode>,
    },
    /// Rounded box border (`╭─ title ─╮` ... `╰─────────╯`) wrapping `child`.
    BoxFrame {
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        tone: TuiTone,
        child: Box<TuiNode>,
    },
    /// Full-width horizontal rule (`─ label ──────────`).
    Rule {
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        tone: TuiTone,
    },
    /// Word-wrapped text paragraph.
    Text {
        text: String,
        #[serde(default)]
        tone: TuiTone,
        #[serde(default)]
        bold: bool,
        #[serde(default)]
        edge: bool,
        #[serde(default)]
        hanging: usize,
    },
    /// Markdown block rendered with the semantic theme of `tone`.
    Markdown {
        source: String,
        #[serde(default)]
        tone: TuiTone,
        #[serde(default)]
        indent: usize,
    },
    /// Aligned key-value rows (`key ······· value`).
    KeyValue {
        #[serde(default)]
        pad: usize,
        rows: Vec<(String, String, TuiTone)>,
    },
    /// Horizontal progress bar (`━━━╺──── 45%`).
    Progress {
        #[serde(default)]
        pad: usize,
        #[serde(default)]
        label: Option<String>,
        ratio: f32,
        #[serde(default)]
        tone: TuiTone,
    },
    /// Collapsible section with `▸` / `▾` disclosure arrow and automatic
    /// header offset registration in `HistoryList`.
    Fold {
        #[serde(default)]
        fold_kind: FoldKind,
        #[serde(default)]
        block: usize,
        open: bool,
        #[serde(default)]
        pad: usize,
        header: Vec<TuiInline>,
        body: Box<TuiNode>,
    },
}

impl TuiNode {
    pub fn empty() -> Self {
        Self::Empty
    }

    pub fn vstack(gap: usize, children: impl IntoIterator<Item = TuiNode>) -> Self {
        Self::VStack {
            gap,
            children: children
                .into_iter()
                .filter(|node| !matches!(node, TuiNode::Empty))
                .collect(),
        }
    }

    pub fn hstack(pad: usize, children: impl IntoIterator<Item = TuiInline>) -> Self {
        Self::HStack {
            pad,
            children: children.into_iter().collect(),
        }
    }

    pub fn rule(label: Option<impl Into<String>>, tone: TuiTone) -> Self {
        Self::Rule {
            label: label.map(Into::into),
            tone,
        }
    }

    pub fn text(text: impl Into<String>, tone: TuiTone) -> Self {
        Self::Text {
            text: text.into(),
            tone,
            bold: false,
            edge: true,
            hanging: 0,
        }
    }

    pub fn markdown(source: impl Into<String>, tone: TuiTone, indent: usize) -> Self {
        Self::Markdown {
            source: source.into(),
            tone,
            indent,
        }
    }

    pub fn box_frame(title: Option<impl Into<String>>, tone: TuiTone, child: TuiNode) -> Self {
        Self::BoxFrame {
            title: title.map(Into::into),
            tone,
            child: Box::new(child),
        }
    }
}

/// Output of compiling a declarative [`TuiNode`] at a given viewport `width`.
#[derive(Clone, Default)]
pub struct CompiledTui {
    pub lines: Vec<Line<'static>>,
    pub thinking_headers: Vec<(usize, usize)>,
    pub tool_headers: Vec<(usize, usize)>,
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
                out.tool_headers.extend(
                    sub.tool_headers
                        .into_iter()
                        .map(|(line, block)| (base + line, block)),
                );
                out.lines.extend(sub.lines);
            }
        }
        TuiNode::HStack { pad, children } => {
            out.lines.push(compile_inlines(*pad, children, width));
        }
        TuiNode::Gutter {
            marker,
            tone,
            child,
        } => {
            let marker_w = UnicodeWidthStr::width(marker.as_str());
            let inner_w = width.saturating_sub(marker_w).max(1);
            let mut sub = CompiledTui::default();
            compile_into(child, inner_w, &mut sub);
            let base = out.lines.len();
            out.thinking_headers.extend(
                sub.thinking_headers
                    .into_iter()
                    .map(|(line, block)| (base + line, block)),
            );
            out.tool_headers.extend(
                sub.tool_headers
                    .into_iter()
                    .map(|(line, block)| (base + line, block)),
            );
            let prefix_style = tone.style(false);
            for mut line in sub.lines {
                line.spans
                    .insert(0, Span::styled(marker.clone(), prefix_style));
                out.lines.push(line);
            }
        }
        TuiNode::BoxFrame { title, tone, child } => {
            let border_style = tone.style(false);
            let title_style = tone.style(true);
            let inner_w = width.saturating_sub(4).max(1);
            let top = match title.as_deref().filter(|t| !t.is_empty()) {
                Some(label) => {
                    let label_w = UnicodeWidthStr::width(label);
                    let dashes = width.saturating_sub(label_w + 5);
                    Line::from(vec![
                        Span::styled("╭─ ", border_style),
                        Span::styled(label.to_string(), title_style),
                        Span::styled(format!(" {}╮", "─".repeat(dashes)), border_style),
                    ])
                }
                None => Line::from(Span::styled(
                    format!("╭{}╮", "─".repeat(width.saturating_sub(2))),
                    border_style,
                )),
            };
            out.lines.push(top);

            let mut sub = CompiledTui::default();
            compile_into(child, inner_w, &mut sub);
            let base = out.lines.len();
            out.thinking_headers.extend(
                sub.thinking_headers
                    .into_iter()
                    .map(|(line, block)| (base + line, block)),
            );
            out.tool_headers.extend(
                sub.tool_headers
                    .into_iter()
                    .map(|(line, block)| (base + line, block)),
            );
            for line in sub.lines {
                let used: usize = line.spans.iter().map(Span::width).sum();
                let mut spans = vec![Span::styled("│ ", border_style)];
                spans.extend(line.spans);
                if used < inner_w {
                    spans.push(Span::styled(" ".repeat(inner_w - used), border_style));
                }
                spans.push(Span::styled(" │", border_style));
                out.lines.push(Line::from(spans));
            }
            out.lines.push(Line::from(Span::styled(
                format!("╰{}╯", "─".repeat(width.saturating_sub(2))),
                border_style,
            )));
        }
        TuiNode::Rule { label, tone } => {
            let accent = tone.style(false);
            let dim = match tone {
                TuiTone::Accent => TuiTone::AccentDim.style(false),
                other => other.style(false),
            };
            let line = match label.as_deref().filter(|s| !s.is_empty()) {
                Some(text) => {
                    let label_w = UnicodeWidthStr::width(text);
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
        TuiNode::Text {
            text,
            tone,
            bold,
            edge,
            hanging,
        } => {
            let style = tone.style(*bold);
            let inner = if *edge {
                width.saturating_sub(CONTENT_PAD).max(1)
            } else {
                width.max(1)
            };
            let lines = wrapped(text, inner, style, *hanging);
            if *edge {
                out.lines.extend(with_edge(lines, style));
            } else {
                out.lines.extend(lines);
            }
        }
        TuiNode::Markdown {
            source,
            tone,
            indent,
        } => {
            let mut body = markdown::render_lines_at(source, width, tone.markdown_theme(), *indent);
            body.retain(|l| !l.spans.is_empty());
            if body.is_empty() {
                body.push(Line::from(""));
            }
            out.lines.extend(body);
        }
        TuiNode::KeyValue { pad, rows } => {
            let max_key = rows
                .iter()
                .map(|(k, _, _)| UnicodeWidthStr::width(k.as_str()))
                .max()
                .unwrap_or(0);
            let muted = TuiTone::Muted.style(false);
            for (k, v, tone) in rows {
                let key_w = UnicodeWidthStr::width(k.as_str());
                let dots = max_key.saturating_sub(key_w) + 2;
                let spans = vec![
                    Span::styled(" ".repeat(*pad), muted),
                    Span::styled(k.clone(), muted),
                    Span::styled(format!(" {} ", "·".repeat(dots)), muted),
                    Span::styled(v.clone(), tone.style(false)),
                ];
                out.lines.push(Line::from(spans));
            }
        }
        TuiNode::Progress {
            pad,
            label,
            ratio,
            tone,
        } => {
            let clamped = ratio.clamp(0.0, 1.0);
            let pct = format!(" {:>3}%", (clamped * 100.0).round() as u32);
            let prefix = label
                .as_deref()
                .map(|l| format!("{l} "))
                .unwrap_or_default();
            let reserved = *pad
                + UnicodeWidthStr::width(prefix.as_str())
                + UnicodeWidthStr::width(pct.as_str());
            let bar_w = width.saturating_sub(reserved).max(4);
            let filled = ((bar_w as f32) * clamped).round() as usize;
            let empty = bar_w.saturating_sub(filled);
            let bar = format!("{}{}", "━".repeat(filled), "─".repeat(empty));
            let muted = TuiTone::Muted.style(false);
            out.lines.push(Line::from(vec![
                Span::styled(" ".repeat(*pad), muted),
                Span::styled(prefix, muted),
                Span::styled(bar, tone.style(true)),
                Span::styled(pct, muted),
            ]));
        }
        TuiNode::Fold {
            fold_kind,
            block,
            open,
            pad,
            header,
            body,
        } => {
            let header_idx = out.lines.len();
            match fold_kind {
                FoldKind::Thinking => out.thinking_headers.push((header_idx, *block)),
                FoldKind::Tool => out.tool_headers.push((header_idx, *block)),
            }
            let arrow = if *open { "▾ " } else { "▸ " };
            let arrow_tone = header
                .iter()
                .find_map(|item| match item {
                    TuiInline::Span { tone, .. } | TuiInline::Badge { tone, .. } => Some(*tone),
                    TuiInline::Spacer => None,
                })
                .unwrap_or(TuiTone::Muted);
            let mut full_header = Vec::with_capacity(header.len() + 1);
            full_header.push(TuiInline::Span {
                text: arrow.to_string(),
                tone: arrow_tone,
                bold: false,
            });
            full_header.extend(header.iter().cloned());
            out.lines.push(compile_inlines(*pad, &full_header, width));
            if *open {
                let mut sub = CompiledTui::default();
                compile_into(body, width, &mut sub);
                if !sub.lines.is_empty() {
                    out.lines.push(blank_line(width));
                    let base = out.lines.len();
                    out.thinking_headers.extend(
                        sub.thinking_headers
                            .into_iter()
                            .map(|(line, b)| (base + line, b)),
                    );
                    out.tool_headers.extend(
                        sub.tool_headers
                            .into_iter()
                            .map(|(line, b)| (base + line, b)),
                    );
                    out.lines.extend(sub.lines);
                }
            }
        }
    }
}

fn compile_inlines(pad: usize, items: &[TuiInline], width: usize) -> Line<'static> {
    let mut left_spans = Vec::new();
    let mut right_spans = Vec::new();
    let mut seen_spacer = false;
    if pad > 0 {
        left_spans.push(Span::styled(" ".repeat(pad), TuiTone::Default.style(false)));
    }
    for item in items {
        match item {
            TuiInline::Spacer => seen_spacer = true,
            TuiInline::Span { text, tone, bold } => {
                let span = Span::styled(text.clone(), tone.style(*bold));
                if seen_spacer {
                    right_spans.push(span);
                } else {
                    left_spans.push(span);
                }
            }
            TuiInline::Badge { label, tone } => {
                let span = Span::styled(format!("[{label}]"), tone.style(true));
                if seen_spacer {
                    right_spans.push(span);
                } else {
                    left_spans.push(span);
                }
            }
        }
    }
    if seen_spacer && !right_spans.is_empty() {
        let left_w: usize = left_spans.iter().map(Span::width).sum();
        let right_w: usize = right_spans.iter().map(Span::width).sum();
        let fill = width.saturating_sub(left_w + right_w).max(1);
        left_spans.push(Span::styled(
            " ".repeat(fill),
            TuiTone::Default.style(false),
        ));
        left_spans.extend(right_spans);
    }
    Line::from(left_spans)
}

const RENDER_ROW: &str = "ride:ratatui/render-row@0.1.0";
const RENDER_PART: &str = "ride:ratatui/render-part@0.1.0";

#[derive(serde::Deserialize, serde::Serialize)]
struct RenderRowContext {
    state: Vec<(String, String)>,
    row: PromptView,
    node_json: Option<String>,
}

#[derive(serde::Deserialize, serde::Serialize)]
struct RenderPartContext {
    state: Vec<(String, String)>,
    index: u32,
    part: ChatPart,
    live: bool,
    open: bool,
    node_json: Option<String>,
}

/// The built-in terminal presenter: the `Core` of the Ratatui onion.
struct DefaultRatatuiCore {
    schema: OnionSchema,
}

impl DefaultRatatuiCore {
    fn new() -> Self {
        let function = || ride_kernel::OnionFunction {
            name: "handle".into(),
            params: Vec::new(),
            results: Vec::new(),
            is_async: true,
            imports_same_iface: false,
            export_index: None,
        };
        Self {
            schema: OnionSchema {
                exports: [RENDER_ROW, RENDER_PART]
                    .into_iter()
                    .map(|name| ride_kernel::OnionInterface {
                        name: name.into(),
                        functions: vec![function()],
                    })
                    .collect(),
                ..OnionSchema::default()
            },
        }
    }
}

impl BusModule for DefaultRatatuiCore {
    fn manifest(&self) -> ModuleManifest {
        let mut manifest = ModuleManifest::new("builtin-ratatui-presenter")
            .with_target(ModuleTarget::Ratatui)
            .with_phase(ModulePhase::Core);
        for interface in &self.schema.exports {
            manifest = manifest.with_accept(&interface.name);
        }
        manifest
    }

    fn onion_schema(&self) -> OnionSchema {
        self.schema.clone()
    }

    fn invoke_onion(
        &self,
        _bus: &Bus,
        invocation: OnionInvocation,
    ) -> futures::future::BoxFuture<'_, Result<Vec<Val>, ride_kernel::BusError>> {
        Box::pin(async move {
            let mut context = invocation.params[0].clone();
            if wit_interface_matches(RENDER_ROW, &invocation.iface) {
                let row: RenderRowContext = val_into_serde(context.clone())
                    .map_err(|err| ride_kernel::BusError::internal(err.message))?;
                let node_json = (row.row.role == PromptRole::Compaction).then(|| {
                    let text = row
                        .row
                        .parts
                        .iter()
                        .find_map(|part| match part {
                            ChatPart::Content(content) => Some(content.text.clone()),
                            _ => None,
                        })
                        .unwrap_or_default();
                    serde_json::to_string(&compaction_node(
                        &text,
                        row.row.status != PromptStatus::Streaming,
                    ))
                    .unwrap_or_default()
                });
                set_node_json(&mut context, node_json);
            } else {
                let part: RenderPartContext = val_into_serde(context.clone())
                    .map_err(|err| ride_kernel::BusError::internal(err.message))?;
                let node = part_node(&part.part, part.index, part.live, part.open);
                set_node_json(&mut context, serde_json::to_string(&node).ok());
            }
            Ok(vec![Val::Result(Ok(Some(Box::new(context))))])
        })
    }
}

fn set_node_json(context: &mut Val, node_json: Option<String>) {
    let Val::Record(fields) = context else {
        return;
    };
    if let Some((_, slot)) = fields.iter_mut().find(|(name, _)| name == "node-json") {
        *slot = Val::Option(node_json.map(|json| Box::new(Val::String(json))));
    }
}

fn presenter_interfaces(schema: &OnionSchema) -> Vec<ride_kernel::OnionInterface> {
    schema
        .exports
        .iter()
        .filter(|interface| {
            wit_interface_matches(RENDER_ROW, &interface.name)
                || wit_interface_matches(RENDER_PART, &interface.name)
        })
        .cloned()
        .collect()
}

fn part_node(part: &ChatPart, index: u32, live: bool, open: bool) -> TuiNode {
    match part {
        ChatPart::Content(content) => {
            TuiNode::markdown(content.text.clone(), TuiTone::Default, CONTENT_PAD)
        }
        ChatPart::Thinking(thinking) => thinking_node(&thinking.text, None, index as usize, open),
        ChatPart::Tool(tool) => {
            let mut header = vec![TuiInline::bold(tool.name.clone(), TuiTone::Default)];
            if let Some(target) = tool.summary.as_deref().or(tool.verb.as_deref()) {
                header.push(TuiInline::span(format!(" {target}"), TuiTone::Muted));
            }
            if live || tool.status == ToolStatus::Running {
                header.push(TuiInline::span(" running", TuiTone::Warning));
            }
            let mut children = vec![TuiNode::hstack(CONTENT_PAD, header)];
            if open {
                if let Some(output) = tool.output.as_deref().filter(|text| !text.is_empty()) {
                    children.push(TuiNode::text(output, TuiTone::Muted));
                }
                if let Some(stderr) = tool.stderr.as_deref().filter(|text| !text.is_empty()) {
                    children.push(TuiNode::text(stderr, TuiTone::Error));
                }
            }
            TuiNode::vstack(0, children)
        }
        ChatPart::Video(video) => TuiNode::text(format!("[video] {}", video.alt), TuiTone::Muted),
        ChatPart::File(file) => TuiNode::text(format!("[file] {}", file.name), TuiTone::Muted),
        ChatPart::Notice(notice) => match notice {
            NoticePart::Interrupted => TuiNode::text("interrupted", TuiTone::Error),
            NoticePart::Failed(message) => TuiNode::text(message.clone(), TuiTone::Error),
        },
    }
}

/// The TUI presenter onion: built-in terminal views at `Core`, external plugins
/// around them.
pub struct RatatuiOnion {
    orchestrator: Orchestrator,
    has_row_middlewares: AtomicBool,
    has_part_middlewares: AtomicBool,
    core_mounted: AtomicBool,
}

impl Default for RatatuiOnion {
    fn default() -> Self {
        Self::new()
    }
}

impl RatatuiOnion {
    pub fn new() -> Self {
        Self {
            orchestrator: Orchestrator::for_target(ModuleTarget::Ratatui),
            has_row_middlewares: AtomicBool::new(false),
            has_part_middlewares: AtomicBool::new(false),
            core_mounted: AtomicBool::new(false),
        }
    }

    /// Opens the home's `bundles/*` and mounts every `ratatui` plugin.
    pub fn from_home(paths: &RidePaths) -> Self {
        let orchestrator =
            ride_kernel::host::boot_target_orchestrator(ModuleTarget::Ratatui, paths)
                .unwrap_or_else(|_| Orchestrator::for_target(ModuleTarget::Ratatui));
        let mut interfaces = Vec::new();
        for schema in orchestrator.onion_schemas() {
            for interface in presenter_interfaces(&schema) {
                if !interfaces
                    .iter()
                    .any(|known: &ride_kernel::OnionInterface| known.name == interface.name)
                {
                    interfaces.push(interface);
                }
            }
        }
        let onion = Self {
            orchestrator,
            has_row_middlewares: AtomicBool::new(
                interfaces
                    .iter()
                    .any(|interface| wit_interface_matches(RENDER_ROW, &interface.name)),
            ),
            has_part_middlewares: AtomicBool::new(
                interfaces
                    .iter()
                    .any(|interface| wit_interface_matches(RENDER_PART, &interface.name)),
            ),
            core_mounted: AtomicBool::new(false),
        };
        if !interfaces.is_empty() {
            onion.mount_core();
        }
        onion
    }

    pub fn mount_module(&self, module: Arc<dyn BusModule>) {
        let interfaces = presenter_interfaces(&module.onion_schema());
        self.orchestrator.mount_module(module);
        if interfaces
            .iter()
            .any(|interface| wit_interface_matches(RENDER_ROW, &interface.name))
        {
            self.has_row_middlewares.store(true, Ordering::Relaxed);
        }
        if interfaces
            .iter()
            .any(|interface| wit_interface_matches(RENDER_PART, &interface.name))
        {
            self.has_part_middlewares.store(true, Ordering::Relaxed);
        }
        if !interfaces.is_empty() {
            self.mount_core();
        }
    }

    fn mount_core(&self) {
        if !self.core_mounted.swap(true, Ordering::Relaxed) {
            self.orchestrator
                .mount_module(Arc::new(DefaultRatatuiCore::new()));
        }
    }

    pub fn present_row(&self, row: &PromptView) -> Option<TuiNode> {
        if !self.has_row_middlewares.load(Ordering::Relaxed) {
            return None;
        }
        let ctx = RenderRowContext {
            state: Vec::new(),
            row: row.clone(),
            node_json: None,
        };
        let out = futures::executor::block_on(self.orchestrator.bus().call_slice(RENDER_ROW, &ctx))
            .ok()?;
        let json = out.node_json?;
        serde_json::from_str(&json).ok()
    }

    pub fn present_part(
        &self,
        part: &ChatPart,
        index: u32,
        live: bool,
        open: bool,
    ) -> Option<TuiNode> {
        if !self.has_part_middlewares.load(Ordering::Relaxed) {
            return None;
        }
        let ctx = RenderPartContext {
            state: Vec::new(),
            index,
            part: part.clone(),
            live,
            open,
            node_json: None,
        };
        let out =
            futures::executor::block_on(self.orchestrator.bus().call_slice(RENDER_PART, &ctx))
                .ok()?;
        let json = out.node_json?;
        serde_json::from_str(&json).ok()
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
        fold_kind: FoldKind::Thinking,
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
    fn declarative_hstack_spacer_right_aligns_without_manual_math() {
        let node = TuiNode::hstack(
            1,
            [
                TuiInline::bold("bash", TuiTone::Default),
                TuiInline::span(" cargo check", TuiTone::Muted),
                TuiInline::spacer(),
                TuiInline::span("1.2s ✓", TuiTone::Success),
            ],
        );
        let compiled = compile(&node, 40);
        assert_eq!(compiled.lines.len(), 1);
        let rendered = line_text(&compiled.lines[0]);
        assert_eq!(rendered.width(), 40);
        assert!(rendered.starts_with(" bash cargo check"));
        assert!(rendered.ends_with("1.2s ✓"));
    }

    #[test]
    fn declarative_box_frame_and_key_value_render_cleanly() {
        let card = TuiNode::box_frame(
            Some("Weather"),
            TuiTone::Accent,
            TuiNode::KeyValue {
                pad: 0,
                rows: vec![
                    ("City".into(), "Hangzhou".into(), TuiTone::Default),
                    ("Temp".into(), "22°C".into(), TuiTone::Success),
                ],
            },
        );
        let compiled = compile(&card, 36);
        assert_eq!(compiled.lines.len(), 4);
        assert!(line_text(&compiled.lines[0]).contains("Weather"));
        assert!(line_text(&compiled.lines[1]).contains("Hangzhou"));
        assert!(line_text(&compiled.lines[2]).contains("22°C"));
        assert_eq!(line_text(&compiled.lines[0]).width(), 36);
        assert_eq!(line_text(&compiled.lines[3]).width(), 36);
    }

    fn presenter_schema() -> ride_kernel::OnionSchema {
        let function = ride_kernel::OnionFunction {
            name: "handle".into(),
            params: Vec::new(),
            results: Vec::new(),
            is_async: true,
            imports_same_iface: true,
            export_index: None,
        };
        ride_kernel::OnionSchema {
            imports: vec![ride_kernel::OnionInterface {
                name: RENDER_PART.into(),
                functions: vec![function.clone()],
            }],
            exports: vec![ride_kernel::OnionInterface {
                name: RENDER_PART.into(),
                functions: vec![function],
            }],
            ..ride_kernel::OnionSchema::default()
        }
    }

    fn presenter_manifest(name: &str) -> ModuleManifest {
        ModuleManifest::new(name)
            .with_target(ModuleTarget::Ratatui)
            .with_phase(ModulePhase::Intercept)
            .with_emit(RENDER_PART)
            .with_accept(RENDER_PART)
    }

    fn weather_part() -> ChatPart {
        ChatPart::Tool(ride_kernel::view::ToolPart {
            call_id: "c1".into(),
            name: "weather".into(),
            verb: None,
            summary: Some("Tokyo".into()),
            arguments: None,
            media: Vec::new(),
            output: None,
            stderr: None,
            exit_code: None,
            status: ToolStatus::Succeeded,
            started_at: None,
            elapsed_ms: None,
        })
    }

    fn compiled_text(node: &TuiNode) -> String {
        compile(node, 44)
            .lines
            .iter()
            .map(line_text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_presenter_middleware_can_answer_a_tool_part() {
        struct WeatherCard;

        impl BusModule for WeatherCard {
            fn manifest(&self) -> ModuleManifest {
                presenter_manifest("weather-tui")
            }

            fn onion_schema(&self) -> ride_kernel::OnionSchema {
                presenter_schema()
            }

            fn invoke_onion(
                &self,
                bus: &ride_kernel::Bus,
                invocation: OnionInvocation,
            ) -> futures::future::BoxFuture<'_, Result<Vec<ride_kernel::Val>, ride_kernel::BusError>>
            {
                let bus = bus.clone();
                Box::pin(async move {
                    let mut context = invocation.params[0].clone();
                    let ctx: RenderPartContext = ride_kernel::val_into_serde(context.clone())?;
                    if invocation.iface == RENDER_PART
                        && let ChatPart::Tool(tool) = &ctx.part
                        && tool.name == "weather"
                    {
                        let target = tool.summary.as_deref().unwrap_or("Unknown");
                        let node = TuiNode::box_frame(
                            Some("Weather Card"),
                            TuiTone::Accent,
                            TuiNode::text(format!("Forecast for {target}"), TuiTone::Default),
                        );
                        set_node_json(&mut context, serde_json::to_string(&node).ok());
                        return Ok(vec![Val::Result(Ok(Some(Box::new(context))))]);
                    }
                    bus.continue_onion(invocation.chain_id, invocation.next_step, invocation.params)
                        .await
                })
            }
        }

        let onion = RatatuiOnion::new();
        onion.mount_module(Arc::new(WeatherCard));
        let node = onion
            .present_part(&weather_part(), 0, false, false)
            .expect("the middleware answers");
        let text = compiled_text(&node);
        assert!(text.contains("Weather Card"), "{text}");
        assert!(text.contains("Forecast for Tokyo"), "{text}");
    }

    #[test]
    fn a_presenter_middleware_can_wrap_the_core_node() {
        struct Decorator;

        impl BusModule for Decorator {
            fn manifest(&self) -> ModuleManifest {
                presenter_manifest("decorator-tui")
            }

            fn onion_schema(&self) -> ride_kernel::OnionSchema {
                presenter_schema()
            }

            fn invoke_onion(
                &self,
                bus: &ride_kernel::Bus,
                invocation: OnionInvocation,
            ) -> futures::future::BoxFuture<'_, Result<Vec<ride_kernel::Val>, ride_kernel::BusError>>
            {
                let bus = bus.clone();
                Box::pin(async move {
                    let mut params = invocation.params;
                    if let Some(ride_kernel::Val::Record(fields)) = params.first_mut()
                        && let Some((_, ride_kernel::Val::List(state))) =
                            fields.iter_mut().find(|(name, _)| name == "state")
                    {
                        state.push(ride_kernel::Val::Tuple(vec![
                            ride_kernel::Val::String("outer".into()),
                            ride_kernel::Val::String("trace".into()),
                        ]));
                    }
                    let out = bus
                        .continue_onion(invocation.chain_id, invocation.next_step, params)
                        .await?;
                    let Some(ride_kernel::Val::Result(Ok(Some(value)))) = out.first() else {
                        return Ok(out);
                    };
                    let mut context = value.as_ref().clone();
                    let ctx: RenderPartContext = ride_kernel::val_into_serde(context.clone())?;
                    let Some(json) = ctx.node_json.as_deref() else {
                        return Ok(out);
                    };
                    let inner: TuiNode = serde_json::from_str(json).unwrap_or_default();
                    let traced = ctx
                        .state
                        .iter()
                        .any(|(key, value)| key == "outer" && value == "trace");
                    let title = if traced {
                        "Wrapped by Onion · traced"
                    } else {
                        "Wrapped by Onion"
                    };
                    let wrapped = TuiNode::box_frame(Some(title), TuiTone::Accent, inner);
                    set_node_json(&mut context, serde_json::to_string(&wrapped).ok());
                    Ok(vec![ride_kernel::Val::Result(Ok(Some(Box::new(context))))])
                })
            }
        }

        let onion = RatatuiOnion::new();
        onion.mount_module(Arc::new(Decorator));
        let node = onion
            .present_part(&weather_part(), 0, false, false)
            .expect("the wrapped core answers");
        let text = compiled_text(&node);
        assert!(text.contains("Wrapped by Onion · traced"), "{text}");
        assert!(
            text.contains("weather"),
            "the inner core node remains: {text}"
        );
    }
}
