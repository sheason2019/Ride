//! Shared declarative `HostVNode` helpers for Layer 1 Meta screens (`CentralScreen`,
//! `EmptyWorkspaceScreen`) rendered via `crate::engine`.

use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

use crate::engine::widgets::editor::Editor;
use crate::engine::widgets::text::{fit_ellipsis, wrap_chunks};
use crate::engine::{
    Align, BorderStyle, InputProps, Justify, Spacing, Style, SurfaceTone, TextSpan, Tone,
    vnode as h,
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

pub fn line_row_id(
    spans: Vec<TextSpan>,
    w: usize,
    bg: SurfaceTone,
    id: impl Into<String>,
) -> h::HostVNode {
    h::rich_text_trunc(spans, Style::row().w(w as u16).h(1).bg(bg).with_id(id))
}

pub fn lr_row_id(
    left: Vec<TextSpan>,
    right: Vec<TextSpan>,
    w: usize,
    bg: SurfaceTone,
    id: impl Into<String>,
) -> h::HostVNode {
    let mut node = lr_row(left, right, w, bg);
    node.style.id = Some(id.into());
    node
}

pub fn blank_row(w: usize, bg: SurfaceTone) -> h::HostVNode {
    h::box_(Style::row().w(w as u16).h(1).bg(bg), vec![])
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
    let mut children = Vec::new();
    let mut items_w = 0usize;
    for &(key, verb) in items {
        let sep_w = usize::from(!children.is_empty()) * 2;
        let piece_w = key.width() + usize::from(!verb.is_empty()) + verb.width();
        if 1 + items_w + sep_w + piece_w > w {
            break;
        }
        let mut spans = vec![TextSpan::styled(key, Tone::Accent).bold()];
        if !verb.is_empty() {
            spans.push(TextSpan::styled(format!(" {verb}"), Tone::Muted));
        }
        let mut st = Style::row().w(piece_w as u16).h(1);
        let clickable =
            !matches!(key, "↑↓" | "←→" | "↑" | "↓" | "PgUp/Dn") && !verb.contains("无可用路由");
        if clickable {
            st = st.with_id(format!("keybar:{key}"));
        }
        children.push(h::rich_text(spans, st));
        items_w += sep_w + piece_w;
    }
    h::row(
        Style::row()
            .w(width)
            .h(1)
            .bg(SurfaceTone::Canvas)
            .justify(Justify::Center)
            .gap(2),
        children,
    )
}

pub fn fit_two_tone_bands(
    area_h: u16,
    body_h: u16,
    outer_v_margin: u16,
    has_feedback: bool,
    zone1: &mut Vec<h::HostVNode>,
) -> usize {
    let top_pad = u16::from(area_h >= 8);
    let seam_pad = u16::from(area_h >= 12);
    let header_outer_h = (top_pad + zone1.len() as u16 + seam_pad).min(area_h / 2 + 2);
    zone1.truncate(header_outer_h.saturating_sub(top_pad) as usize);

    let body_top_pad = u16::from(area_h >= 14);
    let bot_pad = u16::from(area_h >= 8);
    let shadow_reserve = u16::from(body_h >= 6);
    let avail_h = body_h
        .saturating_sub(shadow_reserve + outer_v_margin)
        .max(1);
    (avail_h as usize)
        .saturating_sub(header_outer_h as usize + body_top_pad as usize + bot_pad as usize)
        .saturating_sub(usize::from(has_feedback))
}

pub fn two_tone_page_vnode(
    area: Rect,
    card_w: u16,
    h_pad: u16,
    header_rows: Vec<h::HostVNode>,
    body_rows: Vec<h::HostVNode>,
    keybar: &[(&str, &str)],
    modal: Option<h::HostVNode>,
) -> h::HostVNode {
    let area_w = area.width;
    let area_h = area.height;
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

pub struct ModalInputSpec<'a> {
    pub label: &'a str,
    pub editor: &'a Editor,
    pub placeholder: &'a str,
    pub input_id: &'a str,
    pub focused: bool,
    pub password: bool,
    pub has_error: bool,
}

pub fn huh_input_vnodes(spec: ModalInputSpec<'_>, w: usize) -> Vec<h::HostVNode> {
    let lbl = if spec.focused {
        TextSpan::styled(spec.label.to_string(), Tone::Default)
            .with_bg(SurfaceTone::Modal)
            .bold()
    } else {
        TextSpan::styled(spec.label.to_string(), Tone::Secondary).with_bg(SurfaceTone::Modal)
    };
    let border_tone = if spec.has_error {
        Tone::Error
    } else if spec.focused {
        Tone::Accent
    } else {
        Tone::Muted
    };
    let inp = h::input(
        InputProps {
            value: spec.editor.input.clone(),
            placeholder: spec.placeholder.to_string(),
            multiline: false,
            max_lines: 1,
            submit_on_enter: true,
            password: spec.password,
            intercept_keys: Vec::new(),
            cursor_char: Some(spec.editor.cursor),
        },
        Style::row()
            .grow(1.0)
            .h(1)
            .bg(SurfaceTone::Input)
            .fg(if spec.focused {
                Tone::Default
            } else {
                Tone::Secondary
            }),
    );
    let inp = if spec.focused { inp.focused() } else { inp };
    let field = h::row(
        Style::row()
            .w(w as u16)
            .h(3)
            .bg(SurfaceTone::Input)
            .border(BorderStyle::Rounded)
            .border_tone(border_tone)
            .pad_hv(1, 0)
            .with_id(spec.input_id),
        vec![inp],
    );
    vec![line_row(vec![lbl], w, SurfaceTone::Modal), field]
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

pub fn choice_vnodes(
    focused: bool,
    marker: &str,
    label: &str,
    detail: Option<&str>,
    marker_tone: Tone,
    w: usize,
    choice_id: &str,
) -> Vec<h::HostVNode> {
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
    let label_tone = if marker.is_empty() && marker_tone == Tone::Error {
        Tone::Error
    } else {
        Tone::Default
    };
    let lbl = TextSpan::styled(label.to_string(), label_tone).with_bg(bg);
    spans.push(if focused { lbl.bold() } else { lbl });
    let top_row = line_row_id(spans, w, bg, choice_id);
    if let Some(extra) = detail {
        vec![
            top_row.hover_surface(),
            line_row_id(
                vec![
                    rail_span(focused, bg),
                    TextSpan::styled(format!("    {extra}"), Tone::Muted).with_bg(bg),
                ],
                w,
                bg,
                choice_id,
            )
            .hover_surface(),
        ]
    } else {
        vec![top_row]
    }
}

pub fn modal_buttons_vnode(buttons: &[(&str, &str, bool)], w: usize) -> h::HostVNode {
    let children = buttons
        .iter()
        .map(|&(id, label, primary)| {
            let (text, fg, bg, bold) = if primary {
                (
                    format!("  {label}  "),
                    Tone::Inverse,
                    SurfaceTone::Cta,
                    true,
                )
            } else {
                (
                    format!(" {label} "),
                    Tone::Secondary,
                    SurfaceTone::Chip,
                    false,
                )
            };
            let bw = text.width() as u16;
            let span = TextSpan::styled(text, fg).with_bg(bg);
            let span = if bold { span.bold() } else { span };
            h::rich_text(vec![span], Style::row().w(bw).h(1).bg(bg).with_id(id))
        })
        .collect();
    h::row(
        Style::row().w(w as u16).h(1).bg(SurfaceTone::Modal).gap(2),
        children,
    )
}
