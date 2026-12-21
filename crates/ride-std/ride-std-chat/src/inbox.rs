//! Queued inbox items rendered above the composer in muted `◆` style via WIT `ride:ratatui@0.1.2`.

use crate::model::MessageDraft;
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{Justify, SurfaceTone, Tone};
use crate::ui;

const MAX_VISIBLE_ITEMS: usize = 3;
const HINT: &str = "↑ 编辑";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxLine {
    Summary(String),
    Item { body: String, show_hint: bool },
}

pub fn format_inbox_lines(items: &[MessageDraft]) -> Vec<InboxLine> {
    if items.is_empty() {
        return Vec::new();
    }
    let earlier = items.len().saturating_sub(MAX_VISIBLE_ITEMS);
    let mut lines = Vec::new();
    if earlier > 0 {
        lines.push(InboxLine::Summary(format!("↳ … 还有 {earlier} 条更早排队")));
    }
    for (i, item) in items.iter().enumerate().skip(earlier) {
        let is_last = i + 1 == items.len();
        let text = item.text.trim();
        let body = if text.is_empty() && !item.media.is_empty() {
            format!("◆ [{} 张图片]", item.media.len())
        } else if item.media.is_empty() {
            format!("◆ {text}")
        } else {
            format!("◆ {text} [{} 张图片]", item.media.len())
        };
        lines.push(InboxLine::Item {
            body,
            show_hint: is_last,
        });
    }
    lines
}

pub fn sync_slot(surface: &Surface, slot: &Node, items: &[MessageDraft]) {
    slot.clear_children();
    let lines = format_inbox_lines(items);
    if lines.is_empty() {
        return;
    }
    let mut box_s = ui::col();
    box_s.padding = ui::pad(2, 0);
    box_s.bg = SurfaceTone::Canvas;
    let wrapper = surface.create_box(&box_s);
    for line in lines {
        match line {
            InboxLine::Summary(txt) => {
                wrapper.append_child(&ui::text_trunc(surface, &txt, Tone::Muted))
            }
            InboxLine::Item { body, show_hint } if show_hint => {
                let mut rs = ui::row();
                rs.justify_content = Justify::SpaceBetween;
                let row = surface.create_box(&rs);
                let mut bs = ui::col();
                bs.fg = Tone::Secondary;
                bs.flex_grow = 1.0;
                row.append_child(&surface.create_text(
                    &body,
                    crate::ride::ratatui::types::TextWrap::Wrap,
                    crate::ride::ratatui::types::TextAlign::Left,
                    &bs,
                ));
                row.append_child(&ui::text(surface, HINT, Tone::Muted));
                wrapper.append_child(&row);
            }
            InboxLine::Item { body, .. } => {
                wrapper.append_child(&ui::text(surface, &body, Tone::Secondary));
            }
        }
    }
    slot.append_child(&wrapper);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_inbox_renders_none() {
        assert!(format_inbox_lines(&[]).is_empty());
    }

    #[test]
    fn renders_diamond_hint_and_earlier_summary() {
        let items = vec![
            MessageDraft {
                id: None,
                text: "one".into(),
                media: vec![],
                display_text: "one".into(),
            },
            MessageDraft {
                id: None,
                text: "two".into(),
                media: vec![],
                display_text: "two".into(),
            },
            MessageDraft {
                id: None,
                text: "three".into(),
                media: vec![],
                display_text: "three".into(),
            },
            MessageDraft {
                id: None,
                text: "latest".into(),
                media: vec![],
                display_text: "latest".into(),
            },
        ];
        let lines = format_inbox_lines(&items);
        assert_eq!(lines[0], InboxLine::Summary("↳ … 还有 1 条更早排队".into()));
        assert_eq!(
            lines.last(),
            Some(&InboxLine::Item {
                body: "◆ latest".into(),
                show_hint: true,
            })
        );
    }
}
