//! Zone 2 bundle list & expanded bundle card declarative nodes for Page 2.

use ride_kernel::bundle::{BundleSource, BundleView, permission_name};

use crate::engine::widgets::text::{fit_ellipsis, scroll_top, wrap_chunks};
use crate::engine::{SurfaceTone, TextSpan, Tone, vnode as h};

use super::daemon::{DaemonScreen, DetailZone};
use super::meta_ui::{BadgeTone, blank_row, line_row, lr_row, rail_span, status_spans};

pub(super) fn append_zone2_bundles(
    screen: &DaemonScreen,
    matches_active: bool,
    budget: usize,
    w: usize,
    out: &mut Vec<h::HostVNode>,
) {
    if budget == 0 {
        return;
    }
    let filtered = screen.filtered_bundles();
    let zone2_focused = screen.detail_zone == DetailZone::Bundles;
    let body_bg = SurfaceTone::Elevated;

    let title = if screen.filter_query.input.trim().is_empty() {
        format!("扩展包 ({})", screen.bundles.len())
    } else {
        format!("扩展包 ({}/{})", filtered.len(), screen.bundles.len())
    };
    let right_hdr = if screen.filter_active {
        let mut q = screen.filter_query.input.clone();
        q.insert(screen.filter_query.cursor_byte(), '▏');
        vec![
            TextSpan::styled("/ ", Tone::Accent).with_bg(body_bg).bold(),
            TextSpan::styled(q, Tone::Default).with_bg(body_bg),
        ]
    } else {
        let mut spans = Vec::new();
        if zone2_focused && !filtered.is_empty() {
            spans.push(
                TextSpan::styled(
                    format!("[{}/{}]  ", screen.bundle_cursor + 1, filtered.len()),
                    Tone::Muted,
                )
                .with_bg(body_bg),
            );
        }
        spans.push(TextSpan::styled("i ", Tone::Accent).with_bg(body_bg).bold());
        spans.push(TextSpan::styled("安装  ", Tone::Muted).with_bg(body_bg));
        spans.push(TextSpan::styled("/ ", Tone::Accent).with_bg(body_bg).bold());
        spans.push(TextSpan::styled("过滤", Tone::Muted).with_bg(body_bg));
        spans
    };
    let title_tone = if zone2_focused {
        Tone::Accent
    } else {
        Tone::Default
    };
    out.push(lr_row(
        vec![TextSpan::styled(title, title_tone).with_bg(body_bg).bold()],
        right_hdr,
        w,
        body_bg,
    ));

    if !matches_active {
        out.push(line_row(
            vec![
                rail_span(false, body_bg),
                TextSpan::styled("未连接", Tone::Muted).with_bg(body_bg),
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
        out.push(line_row(
            vec![
                rail_span(false, body_bg),
                TextSpan::styled(empty_msg, Tone::Muted).with_bg(body_bg),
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
        let card = build_bundle_card(screen, b, selected, w);
        if used_rows > 0 && used_rows + card.len() > list_rows {
            break;
        }
        used_rows += card.len();
        out.extend(card);
        if used_rows < list_rows && budget >= 8 {
            out.push(blank_row(w, body_bg));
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
) -> Vec<h::HostVNode> {
    let tui_n = screen
        .tui_counts_by_bundle
        .get(&b.name)
        .copied()
        .unwrap_or(0);
    let (tone, badge) = if !b.pending_modules.is_empty() && b.enabled {
        (BadgeTone::Warn, "部分待审")
    } else if !b.pending_modules.is_empty() {
        (BadgeTone::Warn, "待审批")
    } else if b.last_error.is_some() {
        (BadgeTone::Err, "运行异常")
    } else if b.enabled {
        (BadgeTone::Ok, "已启用")
    } else {
        (BadgeTone::Muted, "已停用")
    };
    let src_short = bundle_source_short(&b.source);

    if !selected {
        let row_bg = SurfaceTone::Elevated;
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
        return vec![lr_row(
            vec![
                rail_span(false, row_bg),
                TextSpan::styled(fit_ellipsis(&b.name, 20), Tone::Default).with_bg(row_bg),
                TextSpan::styled(format!("  {meta}"), Tone::Muted).with_bg(row_bg),
            ],
            status_spans(tone, badge, row_bg),
            w,
            row_bg,
        )];
    }

    let row_bg = SurfaceTone::RowFocus;
    let mut out = Vec::new();
    let head_meta = format!("  v{} · {src_short}", b.version);
    out.push(lr_row(
        vec![
            rail_span(true, row_bg),
            TextSpan::styled(b.name.clone(), Tone::Default)
                .with_bg(row_bg)
                .bold(),
            TextSpan::styled(head_meta, Tone::Secondary).with_bg(row_bg),
        ],
        status_spans(tone, badge, row_bg),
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
        out.push(line_row(
            vec![
                rail_span(true, row_bg),
                TextSpan::styled(chunk, Tone::Secondary).with_bg(row_bg),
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
        out.push(line_row(
            vec![
                rail_span(true, row_bg),
                TextSpan::styled(format!("待审：{}", perms.join(" · ")), Tone::Warning)
                    .with_bg(row_bg),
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
            out.push(line_row(
                vec![
                    rail_span(true, row_bg),
                    TextSpan::styled(chunk, Tone::Error).with_bg(row_bg),
                ],
                w,
                row_bg,
            ));
        }
    }

    let acts = bundle_action_labels(b);
    out.push(line_row(
        vec![
            rail_span(true, row_bg),
            TextSpan::styled(acts.join("   "), Tone::Accent)
                .with_bg(row_bg)
                .bold(),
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
