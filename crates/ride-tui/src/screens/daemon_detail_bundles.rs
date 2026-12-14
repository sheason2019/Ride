//! Zone 2 bundle list & expanded bundle card rendering for Page 2.

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_kernel::bundle::{BundleSource, BundleView, permission_name};
use ride_tui_widgets::text::{scroll_top, wrap_chunks};

use super::daemon::{DaemonScreen, DetailZone};
use super::kit::{
    SurfaceTheme, Tone, fit_ellipsis, rail_span, row_lr_bg, status_spans, styled_line_bg,
};

pub(super) fn append_zone2_bundles(
    screen: &DaemonScreen,
    matches_active: bool,
    budget: usize,
    w: usize,
    theme: &SurfaceTheme,
    lines: &mut Vec<Line<'static>>,
) {
    if budget == 0 {
        return;
    }
    let filtered = screen.filtered_bundles();
    let zone2_focused = screen.detail_zone == DetailZone::Bundles;
    let body_bg = theme.card_bg;

    let title = if screen.filter_query.input.trim().is_empty() {
        format!("扩展包 ({})", screen.bundles.len())
    } else {
        format!("扩展包 ({}/{})", filtered.len(), screen.bundles.len())
    };
    let right_hdr = if screen.filter_active {
        let mut q = screen.filter_query.input.clone();
        q.insert(screen.filter_query.cursor_byte(), '▏');
        vec![
            Span::styled("/ ", Style::new().fg(theme.accent).bg(body_bg).bold()),
            Span::styled(q, Style::new().fg(theme.fg_primary).bg(body_bg)),
        ]
    } else {
        let mut spans = Vec::new();
        if zone2_focused && !filtered.is_empty() {
            spans.push(Span::styled(
                format!("[{}/{}]  ", screen.bundle_cursor + 1, filtered.len()),
                Style::new().fg(theme.fg_muted).bg(body_bg),
            ));
        }
        spans.push(Span::styled(
            "i ",
            Style::new().fg(theme.accent).bg(body_bg).bold(),
        ));
        spans.push(Span::styled(
            "安装  ",
            Style::new().fg(theme.fg_muted).bg(body_bg),
        ));
        spans.push(Span::styled(
            "/ ",
            Style::new().fg(theme.accent).bg(body_bg).bold(),
        ));
        spans.push(Span::styled(
            "过滤",
            Style::new().fg(theme.fg_muted).bg(body_bg),
        ));
        spans
    };
    lines.push(row_lr_bg(
        vec![Span::styled(
            title,
            Style::new()
                .fg(if zone2_focused {
                    theme.accent
                } else {
                    theme.fg_primary
                })
                .bg(body_bg)
                .bold(),
        )],
        right_hdr,
        w,
        body_bg,
    ));

    if !matches_active {
        lines.push(styled_line_bg(
            vec![
                rail_span(false, body_bg, theme),
                Span::styled("未连接", Style::new().fg(theme.fg_muted).bg(body_bg)),
            ],
            w,
            body_bg,
        ));
        return;
    }
    if filtered.is_empty() {
        let empty_msg = if screen.bundles.is_empty() {
            "暂无扩展包"
        } else {
            "无匹配项"
        };
        lines.push(styled_line_bg(
            vec![
                rail_span(false, body_bg, theme),
                Span::styled(empty_msg, Style::new().fg(theme.fg_muted).bg(body_bg)),
            ],
            w,
            body_bg,
        ));
        return;
    }

    let list_rows = budget.saturating_sub(2).max(1);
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
        let card = build_bundle_card(screen, b, selected, w, theme);
        if used_rows > 0 && used_rows + card.len() > list_rows {
            break;
        }
        used_rows += card.len();
        lines.extend(card);
        if used_rows < list_rows && budget >= 8 {
            lines.push(styled_line_bg(Vec::new(), w, body_bg));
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
    theme: &SurfaceTheme,
) -> Vec<Line<'static>> {
    let tui_n = screen
        .tui_counts_by_bundle
        .get(&b.name)
        .copied()
        .unwrap_or(0);
    let (tone, badge) = if !b.pending_modules.is_empty() && b.enabled {
        (Tone::Warn, "部分待审")
    } else if !b.pending_modules.is_empty() {
        (Tone::Warn, "待审批")
    } else if b.last_error.is_some() {
        (Tone::Err, "运行异常")
    } else if b.enabled {
        (Tone::Ok, "已启用")
    } else {
        (Tone::Muted, "已停用")
    };
    let src_short = bundle_source_short(&b.source);

    if !selected {
        let row_bg = theme.card_bg;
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
        return vec![row_lr_bg(
            vec![
                rail_span(false, row_bg, theme),
                Span::styled(
                    fit_ellipsis(&b.name, 20),
                    Style::new().fg(theme.fg_primary).bg(row_bg),
                ),
                Span::styled(
                    format!("  {meta}"),
                    Style::new().fg(theme.fg_muted).bg(row_bg),
                ),
            ],
            status_spans(tone, badge, row_bg, theme),
            w,
            row_bg,
        )];
    }

    let row_bg = theme.row_focus_bg;
    let mut out = Vec::new();
    let head_meta = format!("  v{} · {src_short}", b.version);
    out.push(row_lr_bg(
        vec![
            rail_span(true, row_bg, theme),
            Span::styled(
                b.name.clone(),
                Style::new().fg(theme.fg_primary).bg(row_bg).bold(),
            ),
            Span::styled(head_meta, Style::new().fg(theme.fg_secondary).bg(row_bg)),
        ],
        status_spans(tone, badge, row_bg, theme),
        w,
        row_bg,
    ));

    let mods_joined = if b.modules.is_empty() {
        "无模块".to_string()
    } else {
        b.modules.join(", ")
    };
    let mut detail_info = format!("模块：{mods_joined} · {tui_n} 视图");
    if let BundleSource::Oci { digest, .. } = &b.source {
        let short = digest
            .strip_prefix("sha256:")
            .unwrap_or(digest)
            .get(..8)
            .unwrap_or(digest);
        detail_info.push_str(&format!(" · #{short}"));
    }
    for chunk in wrap_chunks(&detail_info, w.saturating_sub(2).max(1))
        .into_iter()
        .take(2)
    {
        out.push(styled_line_bg(
            vec![
                rail_span(true, row_bg, theme),
                Span::styled(chunk, Style::new().fg(theme.fg_secondary).bg(row_bg)),
            ],
            w,
            row_bg,
        ));
    }

    if !b.pending_modules.is_empty() {
        let perms: Vec<String> = b
            .pending_modules
            .iter()
            .flat_map(|(module, list)| {
                list.iter()
                    .map(move |p| format!("{module}:{}", permission_name(*p)))
            })
            .collect();
        out.push(styled_line_bg(
            vec![
                rail_span(true, row_bg, theme),
                Span::styled(
                    format!("待审：{}", perms.join(" · ")),
                    Style::new().fg(theme.status_warn).bg(row_bg),
                ),
            ],
            w,
            row_bg,
        ));
    }
    if let Some(err) = &b.last_error {
        for chunk in wrap_chunks(&format!("! {err}"), w.saturating_sub(2).max(1))
            .into_iter()
            .take(2)
        {
            out.push(styled_line_bg(
                vec![
                    rail_span(true, row_bg, theme),
                    Span::styled(chunk, Style::new().fg(theme.status_err).bg(row_bg)),
                ],
                w,
                row_bg,
            ));
        }
    }

    let acts = bundle_action_labels(b);
    out.push(styled_line_bg(
        vec![
            rail_span(true, row_bg, theme),
            Span::styled(
                acts.join("   "),
                Style::new().fg(theme.accent).bg(row_bg).bold(),
            ),
        ],
        w,
        row_bg,
    ));
    out
}

fn bundle_action_labels(b: &BundleView) -> Vec<&'static str> {
    let mut acts = Vec::new();
    if !b.pending_modules.is_empty() {
        acts.push("[p] 审批启用");
    }
    if b.enabled {
        acts.push("[Space] 停用");
    } else if b.pending_modules.is_empty() {
        acts.push("[Space] 启用");
    }
    if matches!(
        &b.source,
        BundleSource::Oci { reference, .. } if !reference.is_empty()
    ) {
        acts.push("[u] 升级");
    }
    if matches!(
        b.source,
        BundleSource::Oci {
            last_good_digest: Some(_),
            ..
        }
    ) {
        acts.push("[b] 回滚");
    }
    acts.push("[x] 卸载");
    acts.push("[v] 档案");
    acts
}

fn bundle_source_short(source: &BundleSource) -> String {
    match source {
        BundleSource::Binary => "本地".to_string(),
        BundleSource::Oci { reference, .. } if reference.is_empty() => "本地 OCI".to_string(),
        BundleSource::Oci { reference, .. } => reference.clone(),
    }
}
