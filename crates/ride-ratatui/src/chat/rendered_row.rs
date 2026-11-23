//! The rendered row a viewport slot holds, and how a rebuild gathers its
//! fold headers into the scroll buffer. Kept apart from the viewport walk so
//! `history_list.rs` stays small enough to navigate.

use std::sync::Arc;

use ratatui::text::Line;

#[derive(Clone, Default)]
pub(crate) struct RenderedRow {
    pub(crate) lines: Arc<[Line<'static>]>,
    /// Each thinking header's line offset and content block index.
    pub(crate) thinking_headers: Arc<[(usize, usize)]>,
    /// Each tool header's line offset and content block index.
    pub(crate) tool_headers: Arc<[(usize, usize)]>,
    /// Each report header's line offset and content block index.
    pub(crate) report_headers: Arc<[(usize, usize)]>,
}

impl From<Vec<Line<'static>>> for RenderedRow {
    fn from(lines: Vec<Line<'static>>) -> Self {
        Self {
            lines: lines.into(),
            thinking_headers: Arc::default(),
            tool_headers: Arc::default(),
            report_headers: Arc::default(),
        }
    }
}

/// The three families of fold headers a rebuild gathers, keyed by absolute
/// line, row and block. Bundled so `push_rendered` need not thread three
/// near-identical vectors through its arguments.
pub(crate) struct HeaderSets<'a> {
    pub(crate) thinking: &'a mut Vec<(usize, usize, usize)>,
    pub(crate) tool: &'a mut Vec<(usize, usize, usize)>,
    pub(crate) report: &'a mut Vec<(usize, usize, usize)>,
}

pub(crate) fn push_rendered(
    ordered: &mut Vec<(usize, std::ops::Range<usize>, RenderedRow)>,
    total_lines: &mut usize,
    headers: &mut HeaderSets<'_>,
    key: usize,
    rendered: RenderedRow,
    gap: usize,
) {
    if rendered.lines.is_empty() {
        return;
    }
    let start = *total_lines;
    let end = start + rendered.lines.len() + gap;
    for (out, local) in [
        (&mut headers.thinking, &rendered.thinking_headers),
        (&mut headers.tool, &rendered.tool_headers),
        (&mut headers.report, &rendered.report_headers),
    ] {
        out.extend(
            local
                .iter()
                .map(|&(line, block)| (start + line, key, block)),
        );
    }
    ordered.push((key, start..end, rendered));
    *total_lines = end;
}
