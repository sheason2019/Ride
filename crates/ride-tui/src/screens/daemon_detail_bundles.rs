//! Zone 2 bundle list & expanded bundle card rendering for Page 2.

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_kernel::bundle::{BundleSource, BundleView, permission_name};
use ride_tui_widgets::text::{scroll_top, wrap_chunks};
use ride_tui_widgets::theme::{BG, ERROR_FG, MUTED_FG, RIDE_ORANGE, TOOL_WARN_FG};

use super::daemon::{DaemonScreen, DetailZone};
use super::kit::{PRIMARY_FG, Tone, fit_ellipsis, rail_span, row_lr, status_spans, styled_line};

pub(super) fn append_zone2_bundles(
    screen: &DaemonScreen,
    matches_active: bool,
    budget: usize,
    w: usize,
    lines: &mut Vec<Line<'static>>,
) {
    if budget == 0 {
        return;
    }
    let filtered = screen.filtered_bundles();
    let zone2_focused = screen.detail_zone == DetailZone::Bundles;

    let title = if screen.filter_query.input.trim().is_empty() {
        format!("扩展包 ({})", screen.bundles.len())
    } else {
        format!("扩展包 ({}/{})", filtered.len(), screen.bundles.len())
    };
    let right_hdr = if screen.filter_active {
        let mut q = screen.filter_query.input.clone();
        q.insert(screen.filter_query.cursor_byte(), '▏');
        vec![
            Span::styled("/ ", Style::new().fg(RIDE_ORANGE).bg(BG).bold()),
            Span::styled(q, Style::new().fg(PRIMARY_FG).bg(BG)),
        ]
    } else {
        let mut spans = Vec::new();
        if zone2_focused && !filtered.is_empty() {
            spans.push(Span::styled(
                format!("[{}/{}]  ", screen.bundle_cursor + 1, filtered.len()),
                Style::new().fg(MUTED_FG).bg(BG),
            ));
        }
        spans.push(Span::styled(
            "i ",
            Style::new().fg(RIDE_ORANGE).bg(BG).bold(),
        ));
        spans.push(Span::styled("安装  ", Style::new().fg(MUTED_FG).bg(BG)));
        spans.push(Span::styled(
            "/ ",
            Style::new().fg(RIDE_ORANGE).bg(BG).bold(),
        ));
        spans.push(Span::styled("过滤", Style::new().fg(MUTED_FG).bg(BG)));
        spans
    };
    lines.push(row_lr(
        vec![Span::styled(
            title,
            Style::new()
                .fg(if zone2_focused {
                    RIDE_ORANGE
                } else {
                    PRIMARY_FG
                })
                .bg(BG)
                .bold(),
        )],
        right_hdr,
        w,
    ));

    if !matches_active {
        lines.push(styled_line(
            vec![
                rail_span(false),
                Span::styled("未连接", Style::new().fg(MUTED_FG).bg(BG)),
            ],
            w,
        ));
        return;
    }
    if filtered.is_empty() {
        let empty_msg = if screen.bundles.is_empty() {
            "暂无扩展包"
        } else {
            "无匹配项"
        };
        lines.push(styled_line(
            vec![
                rail_span(false),
                Span::styled(empty_msg, Style::new().fg(MUTED_FG).bg(BG)),
            ],
            w,
        ));
        return;
    }

    let list_rows = budget.saturating_sub(2);
    let approx_shown = (list_rows / 2).max(1).min(filtered.len());
    let top = scroll_top(
        screen.bundle_scroll.get(),
        screen.bundle_cursor,
        filtered.len(),
        approx_shown,
        1,
    );
    screen.bundle_scroll.set(top);

    let mut used_rows = 0usize;
    for (pos, (_, b)) in filtered.iter().enumerate().skip(top) {
        let selected = zone2_focused && pos == screen.bundle_cursor;
        let card = build_bundle_card(screen, b, selected, w);
        if used_rows > 0 && used_rows + card.len() > list_rows {
            break;
        }
        used_rows += card.len();
        lines.extend(card);
        if used_rows < list_rows && budget >= 8 {
            lines.push(styled_line(Vec::new(), w));
            used_rows += 1;
        }
        if used_rows >= list_rows {
            break;
        }
    }
}

fn build_bundle_card(
    screen: &DaemonScreen,
    b: &BundleView,
    selected: bool,
    w: usize,
) -> Vec<Line<'static>> {
    let tui_n = screen
        .tui_counts_by_bundle
        .get(&b.name)
        .copied()
        .unwrap_or(0);
    let (tone, badge) = if !b.pending.is_empty() {
        (Tone::Warn, "待审批")
    } else if b.enabled {
        (Tone::Ok, "已启用")
    } else {
        (Tone::Muted, "已停用")
    };
    let src_short = bundle_source_short(&b.source, b.essential);

    if !selected {
        let meta = if w >= 68 {
            format!(
                "v{} · {} 模块 · {} 视图 · {src_short}",
                b.version,
                b.modules.len(),
                tui_n
            )
        } else {
            format!("v{}", b.version)
        };
        return vec![row_lr(
            vec![
                rail_span(false),
                Span::styled(
                    fit_ellipsis(&b.name, 20),
                    Style::new().fg(PRIMARY_FG).bg(BG),
                ),
                Span::styled(format!("  {meta}"), Style::new().fg(MUTED_FG).bg(BG)),
            ],
            status_spans(tone, badge),
            w,
        )];
    }

    let mut out = Vec::new();
    let head_meta = format!("  v{} · {src_short}", b.version);
    out.push(row_lr(
        vec![
            rail_span(true),
            Span::styled(b.name.clone(), Style::new().fg(PRIMARY_FG).bg(BG).bold()),
            Span::styled(head_meta, Style::new().fg(MUTED_FG).bg(BG)),
        ],
        status_spans(tone, badge),
        w,
    ));

    let mods_joined = if b.modules.is_empty() {
        "无模块".to_string()
    } else {
        b.modules.join(", ")
    };
    let mut detail_info = format!("模块：{mods_joined} · {tui_n} 视图");
    if let BundleSource::Remote { sha256, .. } = &b.source
        && sha256.len() >= 8
    {
        detail_info.push_str(&format!(" · #{}", &sha256[..8]));
    }
    for chunk in wrap_chunks(&detail_info, w.saturating_sub(2).max(1))
        .into_iter()
        .take(2)
    {
        out.push(styled_line(
            vec![
                rail_span(true),
                Span::styled(chunk, Style::new().fg(MUTED_FG).bg(BG)),
            ],
            w,
        ));
    }

    if !b.pending.is_empty() {
        let perms: Vec<&str> = b.pending.iter().map(|p| permission_name(*p)).collect();
        out.push(styled_line(
            vec![
                rail_span(true),
                Span::styled(
                    format!("待审：{}", perms.join(" · ")),
                    Style::new().fg(TOOL_WARN_FG).bg(BG),
                ),
            ],
            w,
        ));
    }
    if let Some(err) = &b.last_error {
        for chunk in wrap_chunks(&format!("! {err}"), w.saturating_sub(2).max(1))
            .into_iter()
            .take(2)
        {
            out.push(styled_line(
                vec![
                    rail_span(true),
                    Span::styled(chunk, Style::new().fg(ERROR_FG).bg(BG)),
                ],
                w,
            ));
        }
    }

    let mut acts = Vec::new();
    if !b.pending.is_empty() {
        acts.push("[p] 审批启用");
    } else if b.enabled {
        acts.push("[Space] 停用");
    } else {
        acts.push("[Space] 启用");
    }
    if matches!(b.source, BundleSource::Remote { .. }) {
        acts.push("[u] 升级");
    }
    acts.push("[x] 卸载");
    acts.push("[v] 档案");
    out.push(styled_line(
        vec![
            rail_span(true),
            Span::styled(acts.join("   "), Style::new().fg(RIDE_ORANGE).bg(BG)),
        ],
        w,
    ));
    out
}

fn bundle_source_short(source: &BundleSource, essential: bool) -> String {
    match source {
        BundleSource::Binary if essential => "内置".to_string(),
        BundleSource::Binary => "本地".to_string(),
        BundleSource::Remote { spec, tag, .. } => match tag {
            Some(t) => format!("{spec}@{t}"),
            None => spec.clone(),
        },
    }
}
