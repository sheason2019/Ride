//! Zone 2 calm two-line module `ListTile` rows for Page 2 (`CentralSubView::Detail`).
//! Status badge sits top-right; `>` sits bottom-right and appears only on hover.
//! Clicking or pressing Enter drills into Page 3 (`CentralSubView::Module`).

use ride_kernel::module::ModuleView;
use unicode_width::UnicodeWidthStr;

use crate::engine::widgets::text::{fit_ellipsis, scroll_top};
use crate::engine::{InputProps, Justify, Style, SurfaceTone, TextSpan, Tone, vnode as h};

use super::central::{CentralScreen, DetailZone};
use super::central_resources::format_module_inline_resource;
use super::meta_ui::{BadgeTone, blank_row, line_row, lr_row_id, rail_span, status_spans};

pub(super) fn module_status_badge(
    screen: &CentralScreen,
    b: &ModuleView,
) -> (BadgeTone, &'static str) {
    let has_pending = !b.pending_permissions.is_empty();
    let has_pending_dep = !has_pending && !screen.find_pending_dependencies(b).is_empty();
    if has_pending || has_pending_dep {
        (BadgeTone::Warn, "待审批")
    } else if b.last_error.is_some() {
        (BadgeTone::Err, "运行异常")
    } else if !b.warnings.is_empty() {
        (BadgeTone::Warn, "契约警告")
    } else if b.enabled {
        (BadgeTone::Ok, "已启用")
    } else {
        (BadgeTone::Muted, "已停用")
    }
}

pub(super) fn append_zone2_modules(
    screen: &CentralScreen,
    matches_active: bool,
    budget: usize,
    w: usize,
    out: &mut Vec<h::HostVNode>,
) {
    if budget == 0 {
        return;
    }
    let filtered = screen.filtered_modules();
    let section_focused = matches!(
        screen.detail_zone,
        DetailZone::Install | DetailZone::Filter | DetailZone::Modules
    );
    let zone2_focused = screen.detail_zone == DetailZone::Modules;
    let body_bg = SurfaceTone::Elevated;

    let header = build_zone2_header(
        screen,
        matches_active,
        section_focused,
        filtered.len(),
        w,
        body_bg,
    );
    out.push(header);

    if !matches_active {
        if budget >= 2 {
            out.push(line_row(
                vec![
                    rail_span(false, body_bg),
                    TextSpan::styled("未连接", Tone::Muted).with_bg(body_bg),
                ],
                w,
                body_bg,
            ));
        }
        return;
    }

    let show_filter_bar = budget >= 3 && screen.has_filter_bar();
    let spacious_filter = show_filter_bar && budget >= 7;
    if spacious_filter {
        out.push(blank_row(w, body_bg));
        out.push(build_filter_input_row(screen, w, true));
        out.push(blank_row(w, body_bg));
    } else if show_filter_bar {
        out.push(build_filter_input_row(screen, w, false));
    }

    let filter_rows = if spacious_filter {
        5
    } else {
        usize::from(show_filter_bar)
    };
    let used = 1 + filter_rows;
    let list_rows = budget.saturating_sub(used);

    if filtered.is_empty() {
        if list_rows >= 1 {
            let empty_msg = if screen.modules.is_empty() {
                "暂无模块"
            } else {
                "无匹配项"
            };
            out.push(line_row(
                vec![
                    rail_span(false, body_bg),
                    TextSpan::styled(empty_msg, Tone::Muted).with_bg(body_bg),
                ],
                w,
                body_bg,
            ));
        }
        return;
    }

    if list_rows == 0 {
        return;
    }
    if list_rows == 1 {
        let idx = screen.module_cursor.min(filtered.len() - 1);
        let (_, b) = filtered[idx];
        out.push(build_module_top_row(screen, idx, b, zone2_focused, w));
        return;
    }
    let shown = (list_rows / 2).min(filtered.len());
    let top = scroll_top(
        screen.module_scroll.get(),
        screen.module_cursor,
        filtered.len(),
        shown,
        1,
    );
    screen.module_scroll.set(top);

    for (pos, (_, b)) in filtered.iter().enumerate().skip(top).take(shown) {
        let selected = zone2_focused && pos == screen.module_cursor;
        append_module_tile(screen, pos, b, selected, w, out);
    }
}

fn build_zone2_header(
    screen: &CentralScreen,
    matches_active: bool,
    zone2_focused: bool,
    filtered_len: usize,
    w: usize,
    body_bg: SurfaceTone,
) -> h::HostVNode {
    let title = if screen.filter_query.input.trim().is_empty() {
        format!("模块 ({})", screen.modules.len())
    } else {
        format!("模块 ({}/{})", filtered_len, screen.modules.len())
    };
    let title_tone = if zone2_focused {
        Tone::Accent
    } else {
        Tone::Default
    };

    if matches_active {
        let install_lbl = " + 安装模块 ";
        let btn_w = install_lbl.width() as u16;
        let install_focused = screen.detail_zone == DetailZone::Install;
        let (inst_fg, inst_bg) = if install_focused {
            (Tone::Inverse, SurfaceTone::Cta)
        } else {
            (Tone::Accent, SurfaceTone::Chip)
        };
        h::row(
            Style::row()
                .w(w as u16)
                .h(1)
                .bg(body_bg)
                .justify(Justify::SpaceBetween),
            vec![
                h::rich_text_trunc(
                    vec![TextSpan::styled(title, title_tone).with_bg(body_bg).bold()],
                    Style::row()
                        .w(w.saturating_sub(btn_w as usize + 1) as u16)
                        .h(1)
                        .bg(body_bg),
                ),
                h::rich_text(
                    vec![
                        TextSpan::styled(install_lbl, inst_fg)
                            .with_bg(inst_bg)
                            .bold(),
                    ],
                    Style::row()
                        .w(btn_w)
                        .h(1)
                        .bg(inst_bg)
                        .with_id("detail:install"),
                ),
            ],
        )
    } else {
        line_row(
            vec![TextSpan::styled(title, title_tone).with_bg(body_bg).bold()],
            w,
            body_bg,
        )
    }
}

fn build_filter_input_row(screen: &CentralScreen, w: usize, spacious: bool) -> h::HostVNode {
    let focused = screen.detail_zone == DetailZone::Filter;
    let bg = if focused {
        SurfaceTone::RowFocus
    } else {
        SurfaceTone::Input
    };
    let query_empty = screen.filter_query.input.is_empty();
    let h_pad = if spacious { 2 } else { 1 };
    let v_pad = u16::from(spacious);
    let inp = h::input(
        InputProps {
            value: screen.filter_query.input.clone(),
            placeholder: "搜索模块…".to_string(),
            multiline: false,
            max_lines: 1,
            submit_on_enter: true,
            password: false,
            intercept_keys: Vec::new(),
            cursor_char: Some(screen.filter_query.cursor),
        },
        Style::row()
            .grow(1.0)
            .h(1)
            .bg(bg)
            .fg(if focused || !query_empty {
                Tone::Default
            } else {
                Tone::Muted
            }),
    );
    let inp = if focused { inp.focused() } else { inp };
    let mut children = vec![inp];
    if !query_empty {
        children.push(h::rich_text(
            vec![TextSpan::styled(" × ", Tone::Muted).with_bg(bg)],
            Style::row().w(3).h(1).bg(bg).with_id("detail:filter:clear"),
        ));
    }
    h::row(
        Style::row()
            .w(w as u16)
            .h(if spacious { 3 } else { 1 })
            .bg(bg)
            .pad_hv(h_pad, v_pad)
            .justify(Justify::SpaceBetween)
            .with_id("detail:filter"),
        children,
    )
}

fn build_module_top_row(
    screen: &CentralScreen,
    pos: usize,
    b: &ModuleView,
    selected: bool,
    w: usize,
) -> h::HostVNode {
    let (tone, badge) = module_status_badge(screen, b);
    let row_bg = if selected {
        SurfaceTone::RowFocus
    } else {
        SurfaceTone::Elevated
    };
    let right = status_spans(tone, badge, row_bg);
    let right_w: usize = right.iter().map(|s| s.text.width()).sum();
    let id_budget = w.saturating_sub(right_w + 3).max(8);
    let id_span = TextSpan::styled(fit_ellipsis(&b.id, id_budget), Tone::Default).with_bg(row_bg);
    let id_span = if selected { id_span.bold() } else { id_span };
    lr_row_id(
        vec![rail_span(selected, row_bg), id_span],
        right,
        w,
        row_bg,
        format!("detail:module:{pos}"),
    )
    .hover_surface()
}

fn append_module_tile(
    screen: &CentralScreen,
    pos: usize,
    b: &ModuleView,
    selected: bool,
    w: usize,
    out: &mut Vec<h::HostVNode>,
) {
    let row_bg = if selected {
        SurfaceTone::RowFocus
    } else {
        SurfaceTone::Elevated
    };
    let row_id = format!("detail:module:{pos}");
    out.push(build_module_top_row(screen, pos, b, selected, w));
    let ver_tone = if selected {
        Tone::Secondary
    } else {
        Tone::Muted
    };
    let sub_text = match screen
        .resource_stats
        .as_ref()
        .and_then(|snap| format_module_inline_resource(snap, &b.id))
    {
        Some(res) => format!("v{} · {res}", b.version),
        None => format!("v{}", b.version),
    };
    out.push(
        lr_row_id(
            vec![
                rail_span(selected, row_bg),
                TextSpan::styled(sub_text, ver_tone).with_bg(row_bg),
            ],
            vec![
                TextSpan::styled(">", Tone::Secondary)
                    .with_bg(row_bg)
                    .bold()
                    .hover_only(),
            ],
            w,
            row_bg,
            row_id,
        )
        .hover_surface(),
    );
}
