//! Shared declarative `HostVNode` helpers for Layer 1 Meta screens (`CentralScreen`,
//! `EmptyWorkspaceScreen`) rendered via `crate::engine`.

use unicode_width::UnicodeWidthStr;

use crate::engine::widgets::text::{fit_ellipsis, wrap_chunks};
use crate::engine::{
    Align, Justify, Spacing, Style, SurfaceTone, TextAlign, TextSpan, Tone, vnode as h,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeTone {
    Ok,
    Sync,
    Warn,
    Err,
    Muted,
}

impl BadgeTone {
    pub fn dot_and_tone(self) -> (&'static str, Tone) {
        match self {
            Self::Ok => ("●", Tone::Success),
            Self::Sync => ("◐", Tone::Accent),
            Self::Warn => ("⚠", Tone::Warning),
            Self::Err => ("!", Tone::Error),
            Self::Muted => ("○", Tone::Muted),
        }
    }
}

pub fn card_dims(area_w: u16, area_h: u16, max_w: u16) -> (u16, u16, usize, u16) {
    let side_margin = if area_w >= max_w + 6 {
        6
    } else if area_w >= 20 {
        4
    } else {
        0
    };
    let w = area_w
        .saturating_sub(side_margin)
        .clamp(1, max_w)
        .min(area_w);
    let h_pad: u16 = if w >= 30 {
        2
    } else if w >= 12 {
        1
    } else {
        0
    };
    let v_pad: u16 = u16::from(area_h >= 12);
    let inner_w = w.saturating_sub(2 * h_pad).max(1) as usize;
    let shadow_reserve = u16::from(area_h >= 6);
    let max_content_h = area_h.saturating_sub(2 * v_pad + shadow_reserve).max(1) as usize;
    (w, h_pad, inner_w, max_content_h as u16)
}

pub fn rail_span(focused: bool, bg: SurfaceTone) -> TextSpan {
    if focused {
        TextSpan::styled("┃ ", Tone::Accent).with_bg(bg).bold()
    } else {
        TextSpan::raw("  ").with_bg(bg)
    }
}

pub fn status_spans(tone: BadgeTone, label: &str, bg: SurfaceTone) -> Vec<TextSpan> {
    let (dot, t) = tone.dot_and_tone();
    vec![
        TextSpan::styled(format!("{dot} "), t).with_bg(bg),
        TextSpan::styled(label.to_string(), t).with_bg(bg),
    ]
}

pub fn lr_row(
    left: Vec<TextSpan>,
    right: Vec<TextSpan>,
    w: usize,
    bg: SurfaceTone,
) -> h::HostVNode {
    let right_w: usize = right.iter().map(|s| s.text.width()).sum();
    let show_right = right_w > 0 && right_w + 2 <= w;
    let left_w = if show_right { w - right_w - 1 } else { w };
    let mut children = vec![h::rich_text_trunc(
        left,
        Style::row().w(left_w as u16).h(1).bg(bg),
    )];
    if show_right {
        children.push(h::rich_text(
            right,
            Style::row().w(right_w as u16).h(1).bg(bg),
        ));
    }
    h::row(
        Style::row()
            .w(w as u16)
            .h(1)
            .bg(bg)
            .justify(Justify::SpaceBetween),
        children,
    )
}

pub fn line_row(spans: Vec<TextSpan>, w: usize, bg: SurfaceTone) -> h::HostVNode {
    h::rich_text_trunc(spans, Style::row().w(w as u16).h(1).bg(bg))
}

pub fn blank_row(w: usize, bg: SurfaceTone) -> h::HostVNode {
    h::box_(Style::row().w(w as u16).h(1).bg(bg), vec![])
}

pub fn card_top_actions(bg: SurfaceTone) -> Vec<TextSpan> {
    vec![
        TextSpan::styled("s", Tone::Accent).with_bg(bg).bold(),
        TextSpan::styled(" 设置  ", Tone::Muted).with_bg(bg),
        TextSpan::styled("?", Tone::Accent).with_bg(bg).bold(),
    ]
}

pub fn append_feedback_rows(
    busy: Option<&str>,
    notice: Option<&(bool, String)>,
    w: usize,
    bg: SurfaceTone,
    out: &mut Vec<h::HostVNode>,
) {
    if let Some(label) = busy {
        out.push(line_row(
            vec![TextSpan::styled(format!("◐ {label}"), Tone::Accent).with_bg(bg)],
            w,
            bg,
        ));
    } else if let Some((is_err, text)) = notice {
        let tone = if *is_err { Tone::Error } else { Tone::Success };
        out.push(line_row(
            vec![TextSpan::styled(text.clone(), tone).with_bg(bg)],
            w,
            bg,
        ));
    }
}

pub fn keybar_vnode(width: u16, items: &[(&str, &str)]) -> h::HostVNode {
    let w = width as usize;
    let mut spans = Vec::new();
    let mut items_w = 0usize;
    for &(key, verb) in items {
        let sep_w = usize::from(!spans.is_empty()) * 2;
        let piece_w = key.width() + usize::from(!verb.is_empty()) + verb.width();
        if 1 + items_w + sep_w + piece_w > w {
            break;
        }
        if sep_w > 0 {
            spans.push(TextSpan::raw("  "));
            items_w += 2;
        }
        spans.push(TextSpan::styled(key, Tone::Accent).bold());
        if !verb.is_empty() {
            spans.push(TextSpan::styled(format!(" {verb}"), Tone::Muted));
        }
        items_w += piece_w;
    }
    h::rich_text_align(
        spans,
        TextAlign::Center,
        Style::row().w(width).h(1).bg(SurfaceTone::Canvas),
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "two-tone page builder takes body geometry, card sections, footer keybar, and optional modal"
)]
pub fn two_tone_page_vnode(
    area_w: u16,
    area_h: u16,
    card_w: u16,
    h_pad: u16,
    header_rows: Vec<h::HostVNode>,
    body_rows: Vec<h::HostVNode>,
    keybar: &[(&str, &str)],
    modal: Option<h::HostVNode>,
) -> h::HostVNode {
    let has_footer = area_h > 1;
    let body_h = area_h.saturating_sub(u16::from(has_footer));
    let mut root_children = Vec::new();

    if body_h >= 5 && area_w >= 18 {
        let top_pad = u16::from(area_h >= 8);
        let seam_pad = u16::from(area_h >= 12);
        let body_top_pad = u16::from(area_h >= 14);
        let bot_pad = u16::from(area_h >= 8);

        let header_band = h::box_(
            Style::col().bg(SurfaceTone::Header).pad_edges(Spacing {
                top: top_pad,
                right: h_pad,
                bottom: seam_pad,
                left: h_pad,
            }),
            header_rows,
        );
        let body_band = h::box_(
            Style::col().bg(SurfaceTone::Elevated).pad_edges(Spacing {
                top: body_top_pad,
                right: h_pad,
                bottom: bot_pad,
                left: h_pad,
            }),
            body_rows,
        );
        let card = h::col(
            Style::col().w(card_w).shadow(true),
            vec![header_band, body_band],
        );
        root_children.push(h::col(
            Style::col()
                .w(area_w)
                .h(body_h)
                .align(Align::Center)
                .justify(Justify::Center),
            vec![card],
        ));
    } else {
        root_children.push(h::box_(Style::col().grow(1.0), vec![]));
    }

    if has_footer {
        root_children.push(keybar_vnode(area_w, keybar));
    }
    if let Some(m) = modal {
        root_children.push(m);
    }
    h::col(
        Style::col().w(area_w).h(area_h).bg(SurfaceTone::Canvas),
        root_children,
    )
}

pub fn huh_input_vnodes(
    label: &str,
    value: &str,
    cursor_byte: Option<usize>,
    focused: bool,
    placeholder: &str,
    w: usize,
) -> Vec<h::HostVNode> {
    let lbl = if focused {
        TextSpan::styled(label.to_string(), Tone::Default)
            .with_bg(SurfaceTone::Modal)
            .bold()
    } else {
        TextSpan::styled(label.to_string(), Tone::Muted).with_bg(SurfaceTone::Modal)
    };
    let slot_bg = SurfaceTone::Input;
    let val_spans = if value.is_empty() && !focused {
        vec![
            rail_span(false, slot_bg),
            TextSpan::styled(fit_ellipsis(placeholder, w.saturating_sub(2)), Tone::Muted)
                .with_bg(slot_bg),
        ]
    } else if value.is_empty() && focused {
        vec![
            rail_span(true, slot_bg),
            TextSpan::styled("▏", Tone::Accent).with_bg(slot_bg),
            TextSpan::styled(fit_ellipsis(placeholder, w.saturating_sub(3)), Tone::Muted)
                .with_bg(slot_bg),
        ]
    } else {
        let mut rendered = value.to_string();
        if focused {
            let pos = cursor_byte.unwrap_or(rendered.len()).min(rendered.len());
            rendered.insert(pos, '▏');
        }
        let body_w = w.saturating_sub(2);
        let visible = tail_fit(&rendered, body_w);
        let tone = if focused {
            Tone::Default
        } else {
            Tone::Secondary
        };
        vec![
            rail_span(focused, slot_bg),
            TextSpan::styled(visible, tone).with_bg(slot_bg),
        ]
    };
    vec![
        line_row(vec![lbl], w, SurfaceTone::Modal),
        line_row(val_spans, w, slot_bg),
    ]
}

fn tail_fit(text: &str, max_w: usize) -> String {
    if text.width() <= max_w {
        return text.to_string();
    }
    if max_w == 0 {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut kept = Vec::new();
    let mut used = 1usize;
    for &ch in chars.iter().rev() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw > max_w {
            break;
        }
        used += cw;
        kept.push(ch);
    }
    kept.reverse();
    let tail: String = kept.into_iter().collect();
    format!("…{tail}")
}

pub fn error_vnodes(error: Option<&str>, w: usize) -> Vec<h::HostVNode> {
    let Some(msg) = error else {
        return Vec::new();
    };
    let body_w = w.saturating_sub(2).max(1);
    wrap_chunks(msg, body_w)
        .into_iter()
        .map(|chunk| {
            line_row(
                vec![
                    TextSpan::styled("! ", Tone::Error)
                        .with_bg(SurfaceTone::Modal)
                        .bold(),
                    TextSpan::styled(chunk, Tone::Error).with_bg(SurfaceTone::Modal),
                ],
                w,
                SurfaceTone::Modal,
            )
        })
        .collect()
}

pub fn warn_vnode(msg: &str, w: usize) -> h::HostVNode {
    line_row(
        vec![
            TextSpan::styled("⚠ ", Tone::Warning)
                .with_bg(SurfaceTone::Modal)
                .bold(),
            TextSpan::styled(fit_ellipsis(msg, w.saturating_sub(2)), Tone::Warning)
                .with_bg(SurfaceTone::Modal),
        ],
        w,
        SurfaceTone::Modal,
    )
}

pub fn choice_vnode(
    focused: bool,
    marker: &str,
    label: &str,
    detail: Option<&str>,
    marker_tone: Tone,
    w: usize,
) -> h::HostVNode {
    let bg = if focused {
        SurfaceTone::RowFocus
    } else {
        SurfaceTone::Modal
    };
    let mut spans = vec![rail_span(focused, bg)];
    if !marker.is_empty() {
        spans.push(
            TextSpan::styled(format!("{marker} "), marker_tone)
                .with_bg(bg)
                .bold(),
        );
    }
    let lbl = TextSpan::styled(label.to_string(), Tone::Default).with_bg(bg);
    spans.push(if focused { lbl.bold() } else { lbl });
    if let Some(extra) = detail {
        spans.push(TextSpan::styled(format!("  {extra}"), Tone::Muted).with_bg(bg));
    }
    line_row(spans, w, bg)
}

pub fn modal_buttons_vnode(buttons: &[(&str, bool)], w: usize) -> h::HostVNode {
    let mut spans = Vec::new();
    for (idx, &(label, primary)) in buttons.iter().enumerate() {
        if idx > 0 {
            spans.push(TextSpan::raw("   ").with_bg(SurfaceTone::Modal));
        }
        if primary {
            spans.push(
                TextSpan::styled(format!("[ {label} ]"), Tone::Inverse)
                    .with_bg(SurfaceTone::Cta)
                    .bold(),
            );
        } else {
            spans
                .push(TextSpan::styled(label.to_string(), Tone::Muted).with_bg(SurfaceTone::Modal));
        }
    }
    line_row(spans, w, SurfaceTone::Modal)
}
