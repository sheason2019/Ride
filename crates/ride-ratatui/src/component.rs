//! Declarative TUI component primitives (`TuiNode`, `TuiInline`, `TuiTone`) and
//! the `ride:ratatui@0.1.0` (WASIp3) module host (`RatatuiModule`,
//! `RatatuiRegistry`, `RatatuiWasmRuntime`).
//!
//! Modules in Ride are partitioned into three strictly isolated host subjects:
//! `Kernel`, `Ratatui`, and `Flutter`. This module implements the `Ratatui`
//! host subject: both built-in TUI views and external `.wasm` TUI components
//! declare [`ViewSelector`]s and return declarative [`TuiNode`] trees without
//! manual width arithmetic or string padding.

use crate::markdown;
use crate::text::{CONTENT_PAD, LEAD, blank_line, with_edge, wrapped};
use crate::theme::{
    BG, CODE_FG, ERROR_FG, MD_NORMAL, MD_THINKING, MUTED_FG, MarkdownTheme, RIDE_ORANGE,
    RIDE_ORANGE_DIM, TEXT_FG, THINKING_FG, TOOL_WARN_FG,
};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_kernel::{BundleManifest, ChatPart, ChatRow, PROTOCOL_VERSION};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use unicode_width::UnicodeWidthStr;
use wasmtime::component::{Component, HasSelf, Linker};
use wasmtime::{Config, Engine, Store};

/// The raw WIT source defining `ride:ratatui@0.1.0` (WASIp3).
pub const RATATUI_WIT_DEFINITION: &str = include_str!("../wit/ratatui.wit");

pub mod bindings {
    wasmtime::component::bindgen!({
        path: "wit",
        world: "ratatui-module",
        exports: { default: async },
    });
}

use bindings::ride::ratatui::types as wit_types;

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

/// Declarative selector matching `ChatRow`s or `ChatPart`s that a
/// [`RatatuiModule`] takes over rendering for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewSelector {
    pub role: Option<String>,
    pub part_kind: Option<String>,
    pub tool_name: Option<String>,
}

impl ViewSelector {
    pub fn for_role(role: impl Into<String>) -> Self {
        Self {
            role: Some(role.into()),
            part_kind: None,
            tool_name: None,
        }
    }

    pub fn for_part(kind: impl Into<String>) -> Self {
        Self {
            role: None,
            part_kind: Some(kind.into()),
            tool_name: None,
        }
    }

    pub fn for_tool(name: impl Into<String>) -> Self {
        Self {
            role: None,
            part_kind: Some("tool".into()),
            tool_name: Some(name.into()),
        }
    }

    pub fn matches_row(&self, row: &ChatRow) -> bool {
        self.part_kind.is_none()
            && self.tool_name.is_none()
            && self.role.as_deref() == Some(row.role.as_str())
    }

    pub fn matches_part(&self, part: &ChatPart) -> bool {
        if self.role.is_some() {
            return false;
        }
        if let Some(kind) = &self.part_kind
            && kind != &part.kind
        {
            return false;
        }
        if let Some(tool) = &self.tool_name
            && part.name.as_deref() != Some(tool.as_str())
        {
            return false;
        }
        self.part_kind.is_some() || self.tool_name.is_some()
    }
}

/// Pure declarative manifest of a [`RatatuiModule`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RatatuiManifest {
    pub name: String,
    pub version: String,
    pub selectors: Vec<ViewSelector>,
}

impl RatatuiManifest {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: PROTOCOL_VERSION.to_string(),
            selectors: Vec::new(),
        }
    }

    pub fn with_selector(mut self, selector: ViewSelector) -> Self {
        self.selectors.push(selector);
        self
    }
}

/// A TUI-targeted module (`ModuleTarget::Ratatui`) consumed exclusively by
/// `ride-ratatui`.
pub trait RatatuiModule: Send + Sync + 'static {
    fn manifest(&self) -> RatatuiManifest;

    fn view_row(&self, row: &ChatRow) -> Option<TuiNode> {
        let _ = row;
        None
    }

    fn view_part(&self, part: &ChatPart, live: bool, open: bool) -> Option<TuiNode> {
        let _ = (part, live, open);
        None
    }
}

/// Registry of declarative [`RatatuiModule`]s mounted in the TUI client.
#[derive(Clone, Default)]
pub struct RatatuiRegistry {
    modules: Vec<(RatatuiManifest, Arc<dyn RatatuiModule>)>,
}

impl RatatuiRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_module(mut self, module: impl RatatuiModule) -> Self {
        self.register(module);
        self
    }

    pub fn register(&mut self, module: impl RatatuiModule) -> &mut Self {
        let manifest = module.manifest();
        self.modules.push((manifest, Arc::new(module)));
        self
    }

    pub fn render_row(&self, row: &ChatRow) -> Option<TuiNode> {
        for (manifest, module) in self.modules.iter().rev() {
            if manifest.selectors.iter().any(|s| s.matches_row(row))
                && let Some(node) = module.view_row(row)
            {
                return Some(node);
            }
        }
        None
    }

    pub fn render_part(&self, part: &ChatPart, live: bool, open: bool) -> Option<TuiNode> {
        for (manifest, module) in self.modules.iter().rev() {
            if manifest.selectors.iter().any(|s| s.matches_part(part))
                && let Some(node) = module.view_part(part, live, open)
            {
                return Some(node);
            }
        }
        None
    }
}

struct RatatuiHostState;

impl bindings::ride::ratatui::types::Host for RatatuiHostState {}

/// Wasmtime 50 WASIp3 runtime for `ride:ratatui@0.1.0` TUI modules.
///
/// Strictly loads only `targets.ratatui` modules from a bundle directory and
/// never touches `kernel` or `flutter` modules.
#[derive(Clone)]
pub struct RatatuiWasmRuntime {
    engine: Engine,
}

impl Default for RatatuiWasmRuntime {
    fn default() -> Self {
        Self::new().expect("default ratatui wasmtime engine builds")
    }
}

impl RatatuiWasmRuntime {
    pub fn new() -> Result<Self, String> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.wasm_component_model_async(true);
        let engine = Engine::new(&config).map_err(|err| err.to_string())?;
        Ok(Self { engine })
    }

    pub fn load_module(&self, bytes: impl AsRef<[u8]>) -> Result<WasmRatatuiModule, String> {
        let component = Component::new(&self.engine, bytes).map_err(|err| err.to_string())?;
        let mut linker = Linker::new(&self.engine);
        bindings::RatatuiModule::add_to_linker::<_, HasSelf<_>>(&mut linker, |s| s)
            .map_err(|err| err.to_string())?;
        let mut store = Store::new(&self.engine, RatatuiHostState);
        let wit_manifest = futures::executor::block_on(async {
            let instance =
                bindings::RatatuiModule::instantiate_async(&mut store, &component, &linker)
                    .await
                    .map_err(|err| err.to_string())?;
            instance
                .call_manifest(&mut store)
                .await
                .map_err(|err| err.to_string())
        })?;
        let manifest = from_wit_manifest(wit_manifest);
        Ok(WasmRatatuiModule {
            engine: self.engine.clone(),
            component,
            manifest,
        })
    }

    /// Loads only the `ratatui`-targeted modules from a bundle directory into
    /// `registry`, ignoring any `kernel` or `flutter` artifacts.
    pub async fn load_bundle_dir(
        &self,
        dir: &Path,
        registry: &mut RatatuiRegistry,
    ) -> Result<(), String> {
        let manifest_path = dir.join("bundle.json");
        if let Ok(raw) = tokio::fs::read_to_string(&manifest_path).await {
            let manifest: BundleManifest =
                serde_json::from_str(&raw).map_err(|err| err.to_string())?;
            if manifest.protocol != ride_kernel::PROTOCOL_VERSION {
                return Err(format!(
                    "bundle `{}` targets kernel protocol `{}`, expected `{}`",
                    manifest.name,
                    manifest.protocol,
                    ride_kernel::PROTOCOL_VERSION
                ));
            }
        }
        let ratatui_dir = dir.join("ratatui");
        let Ok(mut entries) = tokio::fs::read_dir(&ratatui_dir).await else {
            return Ok(());
        };
        let mut files = Vec::new();
        while let Some(entry) = entries.next_entry().await.map_err(|err| err.to_string())? {
            let path = entry.path();
            if path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext == "wasm" || ext == "wat")
            {
                files.push(path);
            }
        }
        files.sort();

        for path in files {
            let bytes = tokio::fs::read(&path)
                .await
                .map_err(|err| format!("{}: {err}", path.display()))?;
            let module = self.load_module(&bytes)?;
            registry.register(module);
        }
        Ok(())
    }
}

fn from_wit_manifest(m: wit_types::RatatuiManifest) -> RatatuiManifest {
    RatatuiManifest {
        name: m.name,
        version: m.version,
        selectors: m
            .selectors
            .into_iter()
            .map(|s| ViewSelector {
                role: s.role,
                part_kind: s.part_kind,
                tool_name: s.tool_name,
            })
            .collect(),
    }
}

/// A compiled WASIp3 component implementing `ride:ratatui/ratatui-module@0.1.0`.
#[derive(Clone)]
pub struct WasmRatatuiModule {
    engine: Engine,
    component: Component,
    manifest: RatatuiManifest,
}

impl WasmRatatuiModule {
    fn instantiate(&self) -> Result<(Store<RatatuiHostState>, bindings::RatatuiModule), String> {
        let mut linker = Linker::new(&self.engine);
        bindings::RatatuiModule::add_to_linker::<_, HasSelf<_>>(&mut linker, |s| s)
            .map_err(|err| err.to_string())?;
        let mut store = Store::new(&self.engine, RatatuiHostState);
        let instance = futures::executor::block_on(bindings::RatatuiModule::instantiate_async(
            &mut store,
            &self.component,
            &linker,
        ))
        .map_err(|err| err.to_string())?;
        Ok((store, instance))
    }
}

impl RatatuiModule for WasmRatatuiModule {
    fn manifest(&self) -> RatatuiManifest {
        self.manifest.clone()
    }

    fn view_row(&self, row: &ChatRow) -> Option<TuiNode> {
        let row_json = serde_json::to_string(row).ok()?;
        let (mut store, instance) = self.instantiate().ok()?;
        let out_json = futures::executor::block_on(async {
            store
                .run_concurrent(async |accessor| instance.call_view_row(accessor, row_json).await)
                .await
                .ok()?
                .ok()?
                .ok()
        })??;
        serde_json::from_str(&out_json).ok()
    }

    fn view_part(&self, part: &ChatPart, live: bool, _open: bool) -> Option<TuiNode> {
        let part_json = serde_json::to_string(part).ok()?;
        let (mut store, instance) = self.instantiate().ok()?;
        let out_json = futures::executor::block_on(async {
            store
                .run_concurrent(async |accessor| {
                    instance.call_view_part(accessor, part_json, live).await
                })
                .await
                .ok()?
                .ok()?
                .ok()
        })??;
        serde_json::from_str(&out_json).ok()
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

pub fn control_node(action: &str) -> TuiNode {
    let label = match action {
        "story_start" => "story started",
        "story_continue" => "story continued",
        "story_advance" => "story advanced",
        "script_updated" => "script updated",
        other => other,
    };
    TuiNode::text(label, TuiTone::Muted)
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

    #[test]
    fn custom_ratatui_module_intercepts_tool_part_declaratively() {
        struct WeatherCardModule;

        impl RatatuiModule for WeatherCardModule {
            fn manifest(&self) -> RatatuiManifest {
                RatatuiManifest::new("weather-tui").with_selector(ViewSelector::for_tool("weather"))
            }

            fn view_part(&self, part: &ChatPart, _live: bool, _open: bool) -> Option<TuiNode> {
                let target = part.target.as_deref().unwrap_or("Unknown");
                Some(TuiNode::box_frame(
                    Some("Weather Card"),
                    TuiTone::Accent,
                    TuiNode::text(format!("Forecast for {target}"), TuiTone::Default),
                ))
            }
        }

        let registry = RatatuiRegistry::new().with_module(WeatherCardModule);
        let part = ChatPart {
            kind: "tool".into(),
            name: Some("weather".into()),
            target: Some("Tokyo".into()),
            ..Default::default()
        };
        let node = registry.render_part(&part, false, false).expect("matched");
        let compiled = compile(&node, 40);
        let all = compiled
            .lines
            .iter()
            .map(line_text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all.contains("Weather Card"));
        assert!(all.contains("Forecast for Tokyo"));
    }
}
