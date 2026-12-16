use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

pub(super) fn blank_line(width: usize, bg: Color) -> Line<'static> {
    crate::engine::widgets::text::blank_line_bg(width, bg)
}

pub(super) fn full_width_line(
    content: &str,
    width: usize,
    content_style: Style,
    bg: Color,
) -> Line<'static> {
    let used = content.width();
    let mut spans = vec![Span::styled(content.to_string(), content_style)];
    if used < width {
        spans.push(Span::styled(
            " ".repeat(width - used),
            Style::default().bg(bg),
        ));
    }
    Line::from(spans)
}

/// One line of a code block: the screen's own colour across the left
/// gutter — the block is inset like the prose beside it — then the block's
/// own padding and text, and its colour on to the right edge.
pub(super) fn code_block_line(
    gutter: &str,
    outer_bg: Color,
    inner_pad: usize,
    content: &str,
    width: usize,
    content_style: Style,
    bg: Color,
) -> Line<'static> {
    let chars: Vec<(char, Style)> = content.chars().map(|ch| (ch, content_style)).collect();
    code_block_styled_line(
        gutter,
        outer_bg,
        inner_pad,
        &chars,
        width,
        content_style,
        bg,
    )
}

pub(super) fn code_block_styled_line(
    gutter: &str,
    outer_bg: Color,
    inner_pad: usize,
    chars: &[(char, Style)],
    width: usize,
    fill_style: Style,
    bg: Color,
) -> Line<'static> {
    let mut spans = Vec::new();
    if !gutter.is_empty() {
        spans.push(Span::styled(
            gutter.to_string(),
            Style::default().bg(outer_bg),
        ));
    }
    spans.push(Span::styled(" ".repeat(inner_pad), fill_style));
    let mut used = gutter.width() + inner_pad;
    let mut buf = String::new();
    let mut cur = chars.first().map(|(_, s)| *s).unwrap_or(fill_style);
    for (ch, style) in chars {
        if *style != cur {
            if !buf.is_empty() {
                used += buf.width();
                spans.push(Span::styled(std::mem::take(&mut buf), cur));
            }
            cur = *style;
        }
        buf.push(*ch);
    }
    if !buf.is_empty() {
        used += buf.width();
        spans.push(Span::styled(buf, cur));
    }
    if used < width {
        spans.push(Span::styled(
            " ".repeat(width - used),
            Style::default().bg(bg),
        ));
    }
    Line::from(spans)
}

pub(super) fn is_box_drawing(c: char) -> bool {
    matches!(
        c,
        '│' | '║'
            | '┌'
            | '┐'
            | '└'
            | '┘'
            | '├'
            | '┤'
            | '┬'
            | '┴'
            | '┼'
            | '─'
            | '━'
            | '╭'
            | '╮'
            | '╰'
            | '╯'
            | '╔'
            | '╗'
            | '╚'
            | '╝'
            | '═'
            | '╠'
            | '╣'
            | '╦'
            | '╩'
            | '╬'
    )
}

pub(super) fn wrap_styled_code_line(
    chars: &[(char, Style)],
    max_w: usize,
) -> Vec<Vec<(char, Style)>> {
    let max_w = max_w.max(1);
    let mut out = Vec::new();
    let mut buf = Vec::new();
    let mut w = 0usize;
    for &(ch, style) in chars {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw > max_w && !buf.is_empty() {
            out.push(std::mem::take(&mut buf));
            w = 0;
        }
        buf.push((ch, style));
        w += cw;
    }
    if !buf.is_empty() || out.is_empty() {
        out.push(buf);
    }
    out
}

pub(super) fn preserved_line(
    chars: &[(char, Style)],
    pad: &str,
    width: usize,
    bg: Color,
) -> Line<'static> {
    let bg_st = Style::default().bg(bg);
    let mut spans: Vec<Span<'static>> = vec![Span::styled(pad.to_string(), bg_st)];
    let mut used = pad.width();
    for (ch, st) in chars {
        let cw = unicode_width::UnicodeWidthChar::width(*ch).unwrap_or(0);
        if used + cw > width {
            break;
        }
        spans.push(Span::styled(ch.to_string(), *st));
        used += cw;
    }
    if used < width {
        spans.push(Span::styled(" ".repeat(width - used), bg_st));
    }
    Line::from(spans)
}

pub(super) fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3000..=0x303F | 0xFF00..=0xFFEF)
}

pub(super) fn wrap_inline(
    chars: &[(char, Style)],
    inner_w: usize,
    pad: &str,
    bg: Color,
    hanging: usize,
) -> Vec<Line<'static>> {
    let full_w = inner_w + pad.width();
    if chars.is_empty() {
        return vec![full_width_line(pad, full_w, Style::default().bg(bg), bg)];
    }
    // Continuation rows sit under the content, past the marker column.
    let body_w = inner_w.saturating_sub(hanging).max(1);
    let cont = (' ', Style::default().bg(bg));

    let mut out = Vec::new();
    let mut current: Vec<(char, Style)> = Vec::new();
    let mut current_w = 0usize;
    // The first row carries the prefix; rows after it hang `hanging` in,
    // so their budget shrinks by the same amount.
    let mut budget = inner_w;
    let mut break_row =
        |current: &mut Vec<(char, Style)>, current_w: &mut usize, budget: &mut usize| {
            out.push(styled_line(current, pad, full_w, bg));
            current.clear();
            for _ in 0..hanging {
                current.push(cont);
            }
            *current_w = hanging;
            *budget = body_w;
        };

    let mut i = 0;
    while i < chars.len() {
        if current.is_empty() && chars[i].0 == ' ' {
            i += 1;
            continue;
        }

        let ws = i;
        while i < chars.len() && chars[i].0 != ' ' {
            i += 1;
        }
        let word = &chars[ws..i];
        let word_w: usize = word
            .iter()
            .map(|(c, _)| unicode_width::UnicodeWidthChar::width(*c).unwrap_or(0))
            .sum();

        if current_w + word_w > budget && !current.is_empty() {
            break_row(&mut current, &mut current_w, &mut budget);
        }

        // Chinese has no spaces: its runs break by character, not by word.
        if word_w > budget || word.iter().any(|(c, _)| is_cjk(*c)) {
            for (ch, st) in word {
                let cw = unicode_width::UnicodeWidthChar::width(*ch).unwrap_or(0);
                if current_w + cw > budget && !current.is_empty() {
                    break_row(&mut current, &mut current_w, &mut budget);
                }
                current.push((*ch, *st));
                current_w += cw;
            }
        } else {
            current.extend_from_slice(word);
            current_w += word_w;
        }

        if i < chars.len() && chars[i].0 == ' ' {
            if current_w < budget {
                current.push((' ', chars[i].1));
                current_w += 1;
            }
            i += 1;
        }
    }

    if !current.is_empty() {
        out.push(styled_line(&current, pad, full_w, bg));
    }
    if out.is_empty() {
        out.push(blank_line(full_w, bg));
    }
    out
}

pub(super) fn styled_line(
    chars: &[(char, Style)],
    pad: &str,
    full_w: usize,
    bg: Color,
) -> Line<'static> {
    let mut spans: Vec<Span<'static>> =
        vec![Span::styled(pad.to_string(), Style::default().bg(bg))];
    let mut used = pad.width();
    let mut buf = String::new();
    let mut cur = chars
        .first()
        .map(|(_, s)| *s)
        .unwrap_or(Style::default().bg(bg));

    for (ch, style) in chars {
        if *style != cur {
            if !buf.is_empty() {
                used += &buf.width();
                spans.push(Span::styled(std::mem::take(&mut buf), cur));
            }
            cur = *style;
        }
        buf.push(*ch);
    }
    if !buf.is_empty() {
        used += &buf.width();
        spans.push(Span::styled(buf, cur));
    }
    if used < full_w {
        spans.push(Span::styled(
            " ".repeat(full_w - used),
            Style::default().bg(bg),
        ));
    }
    Line::from(spans)
}
