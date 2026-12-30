//! Page 3: Dedicated Module Detail view (`CentralSubView::Module`) aligned with
//! Tauri's `ModuleDetailView.tsx`, with lifecycle actions, clickable per-permission
//! grant toggles, and mirrored provided permissions.

use ratatui::Frame;
use ratatui::layout::Rect;
use ride_kernel::module::ModuleView;
use ride_kernel::{DefaultPermission, PermissionDecision};
use unicode_width::UnicodeWidthStr;

use crate::engine::widgets::text::wrap_chunks;
use crate::engine::{Justify, Style, SurfaceTheme, SurfaceTone, TextSpan, Tone, vnode as h};

use super::central::{
    CentralScreen, ModuleDetailAction, ModuleDetailFocus, effective_grant_decision,
};
use super::central_detail_modules::module_status_badge;
use super::central_forms::describe_permission_zh;
use super::central_modals::build_modal_vnode;
use super::central_resources::module_detail_resource_rows;
use super::meta_ui::{
    append_feedback_rows, blank_row, card_dims, fit_two_tone_bands, line_row, line_row_id, lr_row,
    rail_span, status_spans, two_tone_page_vnode,
};

const MODULE_MAX_WIDTH: u16 = 90;

pub(super) fn render_module_page(
    screen: &CentralScreen,
    frame: &mut Frame,
    area: Rect,
    theme: &SurfaceTheme,
) {
    let body_h = area.height.saturating_sub(u16::from(area.height > 1));
    let (card_w, h_pad, w, _) = card_dims(area.width, body_h, MODULE_MAX_WIDTH);

    let (zone1, zone2) = if body_h >= 6 && area.width >= 18 {
        if let Some(view) = screen.detail_module() {
            build_module_sections(screen, view, area, body_h, w)
        } else {
            (Vec::new(), Vec::new())
        }
    } else {
        (Vec::new(), Vec::new())
    };
    let footer = module_footer_items(screen);
    let modal = screen
        .panel
        .as_ref()
        .map(|p| build_modal_vnode(p, screen.resource_stats.as_ref(), area));
    let tree = two_tone_page_vnode(area, card_w, h_pad, zone1, zone2, footer, modal);
    h::render_vnode_interactive(
        frame,
        area,
        theme,
        tree,
        &mut screen.hit_map.borrow_mut(),
        screen.hover_pos.get(),
    );
}

fn build_module_sections(
    screen: &CentralScreen,
    view: &ModuleView,
    area: Rect,
    body_h: u16,
    w: usize,
) -> (Vec<h::HostVNode>, Vec<h::HostVNode>) {
    let hdr_bg = SurfaceTone::Header;
    let body_bg = SurfaceTone::Elevated;

    let breadcrumb = vec![
        TextSpan::styled("← ", Tone::Accent).with_bg(hdr_bg).bold(),
        TextSpan::styled("模块列表", Tone::Secondary).with_bg(hdr_bg),
    ];
    let header_row = if area.width >= 36 {
        h::row(
            Style::row().w(w as u16).h(1).bg(hdr_bg),
            vec![h::rich_text_trunc(
                breadcrumb,
                Style::row()
                    .w(w.min(14) as u16)
                    .h(1)
                    .bg(hdr_bg)
                    .with_id("module:back"),
            )],
        )
    } else {
        line_row_id(breadcrumb, w, hdr_bg, "module:back")
    };

    let mut zone1 = vec![header_row];
    if area.height >= 16 {
        zone1.push(blank_row(w, hdr_bg));
    }

    let (tone, badge) = module_status_badge(view);
    zone1.push(lr_row(
        vec![
            TextSpan::styled(view.id.clone(), Tone::Default)
                .with_bg(hdr_bg)
                .bold(),
        ],
        status_spans(tone, badge, hdr_bg),
        w,
        hdr_bg,
    ));

    zone1.push(line_row(
        vec![TextSpan::styled(format!("v{}", view.version), Tone::Secondary).with_bg(hdr_bg)],
        w,
        hdr_bg,
    ));

    if area.height >= 18 {
        zone1.push(blank_row(w, hdr_bg));
    }

    zone1.push(build_module_actions_row(screen, view, w, hdr_bg));

    let outer_v_margin = if area.height >= 36 {
        6
    } else if area.height >= 26 {
        2
    } else {
        0
    };
    let max_body_rows = fit_two_tone_bands(
        area.height,
        body_h,
        outer_v_margin,
        screen.busy.is_some() || screen.notice.is_some(),
        &mut zone1,
    );

    let (all_rows, focused_range) = build_body_rows(screen, view, w, body_bg);
    let max_scroll = all_rows.len().saturating_sub(max_body_rows);
    let mut scroll = screen.module_detail_scroll.get();
    if screen.module_follow_focus.get() {
        screen.module_follow_focus.set(false);
        scroll = match (screen.module_focus, focused_range) {
            (ModuleDetailFocus::Actions, _) => 0,
            (_, Some((_, end))) if end > scroll + max_body_rows => {
                end.saturating_sub(max_body_rows)
            }
            (_, Some((start, _))) if start < scroll => start,
            _ => scroll,
        };
    }
    let scroll = scroll.min(max_scroll);
    screen.module_detail_scroll.set(scroll);

    let mut zone2: Vec<h::HostVNode> = all_rows
        .into_iter()
        .skip(scroll)
        .take(max_body_rows)
        .collect();
    append_feedback_rows(
        screen.busy.as_deref(),
        screen.notice.as_ref(),
        w,
        body_bg,
        &mut zone2,
    );
    (zone1, zone2)
}

fn build_module_actions_row(
    screen: &CentralScreen,
    view: &ModuleView,
    w: usize,
    hdr_bg: SurfaceTone,
) -> h::HostVNode {
    let actions = screen.module_detail_actions();
    let active_idx = if actions.is_empty() {
        0
    } else {
        screen.module_action_idx.min(actions.len() - 1)
    };
    let action_nodes = actions
        .iter()
        .enumerate()
        .map(|(idx, act)| {
            let selected = screen.module_focus == ModuleDetailFocus::Actions && idx == active_idx;
            let (label, fg, bg, bold) = match act {
                ModuleDetailAction::Toggle => {
                    let lbl = if view.enabled {
                        " Space 停用 "
                    } else {
                        " Space 启用 "
                    };
                    if selected {
                        (lbl, Tone::Inverse, SurfaceTone::Cta, true)
                    } else {
                        (lbl, Tone::Default, SurfaceTone::Chip, false)
                    }
                }
                ModuleDetailAction::Upgrade if selected => {
                    (" u 升级模块 ", Tone::Inverse, SurfaceTone::Cta, true)
                }
                ModuleDetailAction::Upgrade => {
                    (" u 升级模块 ", Tone::Accent, SurfaceTone::Chip, true)
                }
                ModuleDetailAction::Remove if selected => {
                    (" x 卸载模块 ", Tone::Error, SurfaceTone::RowFocus, true)
                }
                ModuleDetailAction::Remove => {
                    (" x 卸载模块 ", Tone::Error, SurfaceTone::Chip, false)
                }
            };
            let span = TextSpan::styled(label, fg).with_bg(bg);
            let span = if bold { span.bold() } else { span };
            h::rich_text(
                vec![span],
                Style::row()
                    .w(label.width() as u16)
                    .h(1)
                    .bg(bg)
                    .with_id(format!("module:act:{idx}")),
            )
        })
        .collect();
    h::row(
        Style::row().w(w as u16).h(1).bg(hdr_bg).gap(2),
        action_nodes,
    )
}

fn build_body_rows(
    screen: &CentralScreen,
    view: &ModuleView,
    w: usize,
    bg: SurfaceTone,
) -> (Vec<h::HostVNode>, Option<(usize, usize)>) {
    let mut rows = Vec::new();
    let mut focused_range = None;
    let text_w = w.saturating_sub(2).max(1);

    if let Some(err) = &view.last_error {
        for chunk in wrap_chunks(&format!("! {err}"), text_w) {
            rows.push(line_row(
                vec![
                    rail_span(false, bg),
                    TextSpan::styled(chunk, Tone::Error).with_bg(bg),
                ],
                w,
                bg,
            ));
        }
        rows.push(blank_row(w, bg));
    }

    if !view.warnings.is_empty() {
        for warn in &view.warnings {
            for chunk in wrap_chunks(&format!("⚠ {warn}"), text_w) {
                rows.push(line_row(
                    vec![
                        rail_span(false, bg),
                        TextSpan::styled(chunk, Tone::Warning).with_bg(bg),
                    ],
                    w,
                    bg,
                ));
            }
        }
        rows.push(blank_row(w, bg));
    }

    append_permission_rows(screen, view, w, bg, &mut rows, &mut focused_range);
    append_defined_channel_rows(screen, view, w, bg, &mut rows, &mut focused_range);
    if let Some(snap) = &screen.resource_stats {
        let res_rows = module_detail_resource_rows(snap, &view.id, w, bg);
        if !res_rows.is_empty() {
            rows.push(blank_row(w, bg));
            rows.push(line_row(
                vec![
                    TextSpan::styled("资源开销", Tone::Default)
                        .with_bg(bg)
                        .bold(),
                ],
                w,
                bg,
            ));
            rows.extend(res_rows);
        }
    }
    (rows, focused_range)
}

fn append_permission_rows(
    screen: &CentralScreen,
    view: &ModuleView,
    w: usize,
    bg: SurfaceTone,
    rows: &mut Vec<h::HostVNode>,
    focused_range: &mut Option<(usize, usize)>,
) {
    let text_w = w.saturating_sub(2).max(1);
    let perm_title = if view.required_permissions.is_empty() {
        "使用的权限 · 无需额外权限".to_string()
    } else {
        format!("使用的权限 ({})", view.required_permissions.len())
    };
    let section_start = rows.len();
    rows.push(line_row(
        vec![
            TextSpan::styled(perm_title, Tone::Default)
                .with_bg(bg)
                .bold(),
        ],
        w,
        bg,
    ));
    for (idx, grant) in view.required_permissions.iter().enumerate() {
        let focused_choice = match screen.module_focus {
            ModuleDetailFocus::Permission { idx: i, choice } if i == idx => Some(choice),
            _ => None,
        };
        let selected = focused_choice.is_some();
        let row_bg = if selected { SurfaceTone::RowFocus } else { bg };
        let desc_tone = if selected {
            Tone::Secondary
        } else {
            Tone::Muted
        };
        let start = if idx == 0 { section_start } else { rows.len() };
        let effective = effective_grant_decision(grant);
        let pills = build_permission_pills(idx, effective, focused_choice, selected);
        let pills_w = pills.len() * 6 + pills.len().saturating_sub(1);
        let desc = if !grant.description.is_empty() {
            grant.description.clone()
        } else {
            describe_permission_zh(&grant.permission)
        };
        let left_w = w.saturating_sub(pills_w + 1);
        let title_span = TextSpan::styled(grant.permission.clone(), Tone::Default).with_bg(row_bg);
        let title_span = if selected {
            title_span.bold()
        } else {
            title_span
        };
        let line1_left = vec![rail_span(selected, row_bg), title_span];
        rows.push(h::row(
            Style::row()
                .w(w as u16)
                .h(1)
                .bg(row_bg)
                .justify(Justify::SpaceBetween),
            vec![
                h::rich_text_trunc(line1_left, Style::row().w(left_w as u16).h(1).bg(row_bg)),
                h::row(Style::row().w(pills_w as u16).h(1).bg(row_bg).gap(1), pills),
            ],
        ));
        for chunk in wrap_chunks(&desc, text_w) {
            rows.push(line_row(
                vec![
                    rail_span(selected, row_bg),
                    TextSpan::styled(chunk, desc_tone).with_bg(row_bg),
                ],
                w,
                row_bg,
            ));
        }
        if !grant.reason.is_empty() && grant.reason != desc {
            for chunk in wrap_chunks(&grant.reason, text_w) {
                rows.push(line_row(
                    vec![
                        rail_span(selected, row_bg),
                        TextSpan::styled(chunk, Tone::Muted).with_bg(row_bg),
                    ],
                    w,
                    row_bg,
                ));
            }
        }
        if selected {
            *focused_range = Some((start, rows.len()));
        }
    }
}

fn build_permission_pills(
    idx: usize,
    effective: PermissionDecision,
    focused_choice: Option<usize>,
    row_selected: bool,
) -> Vec<h::HostVNode> {
    let deny_bg = if row_selected {
        SurfaceTone::Header
    } else {
        SurfaceTone::RowFocus
    };
    let pill_defs: &[(&str, &str, PermissionDecision, SurfaceTone, Tone)] = &[
        (
            "allow",
            " 允许 ",
            PermissionDecision::Allow,
            SurfaceTone::Cta,
            Tone::Inverse,
        ),
        (
            "ask",
            " 询问 ",
            PermissionDecision::Ask,
            SurfaceTone::Cta,
            Tone::Inverse,
        ),
        (
            "deny",
            " 拒绝 ",
            PermissionDecision::Deny,
            deny_bg,
            Tone::Error,
        ),
    ];
    pill_defs
        .iter()
        .enumerate()
        .map(|(pill_idx, &(key, lbl, dec, act_bg, act_fg))| {
            let active = effective == dec;
            let targeted = focused_choice == Some(pill_idx);
            let (p_fg, p_bg, bold) = match (active, targeted) {
                (true, _) => (act_fg, act_bg, true),
                (false, true) => (Tone::Accent, SurfaceTone::Header, true),
                (false, false) => (Tone::Muted, SurfaceTone::Chip, false),
            };
            let mut span = TextSpan::styled(lbl, p_fg).with_bg(p_bg);
            if bold {
                span = span.bold();
            }
            if targeted {
                span = span.underline();
            }
            h::rich_text(
                vec![span],
                Style::row()
                    .w(lbl.width() as u16)
                    .h(1)
                    .bg(p_bg)
                    .with_id(format!("module:grant:{idx}:{key}")),
            )
        })
        .collect()
}

fn append_defined_channel_rows(
    screen: &CentralScreen,
    view: &ModuleView,
    w: usize,
    bg: SurfaceTone,
    rows: &mut Vec<h::HostVNode>,
    focused_range: &mut Option<(usize, usize)>,
) {
    if view.defined_permissions.is_empty() {
        return;
    }
    let text_w = w.saturating_sub(2).max(1);
    rows.push(blank_row(w, bg));
    let section_start = rows.len();
    rows.push(line_row(
        vec![
            TextSpan::styled(
                format!("提供的权限 ({})", view.defined_permissions.len()),
                Tone::Default,
            )
            .with_bg(bg)
            .bold(),
        ],
        w,
        bg,
    ));
    for (idx, def) in view.defined_permissions.iter().enumerate() {
        let selected = screen.module_focus == ModuleDetailFocus::Channel(idx);
        let row_bg = if selected { SurfaceTone::RowFocus } else { bg };
        let desc_tone = if selected {
            Tone::Secondary
        } else {
            Tone::Muted
        };
        let start = if idx == 0 { section_start } else { rows.len() };
        let (policy_lbl, policy_tone) = default_perm_badge(def.default_permission);
        let badge_w = policy_lbl.width();
        if 2 + def.id.width() + 2 + badge_w <= w {
            let title_span = TextSpan::styled(def.id.clone(), Tone::Default).with_bg(row_bg);
            let title_span = if selected {
                title_span.bold()
            } else {
                title_span
            };
            rows.push(lr_row(
                vec![rail_span(selected, row_bg), title_span],
                vec![TextSpan::styled(policy_lbl, policy_tone).with_bg(row_bg)],
                w,
                row_bg,
            ));
        } else {
            let first_w = text_w.saturating_sub(badge_w + 2).max(1);
            let id_chunks = wrap_chunks(&def.id, first_w);
            for (ci, chunk) in id_chunks.into_iter().enumerate() {
                let title_span = TextSpan::styled(chunk, Tone::Default).with_bg(row_bg);
                let title_span = if selected {
                    title_span.bold()
                } else {
                    title_span
                };
                if ci == 0 {
                    rows.push(lr_row(
                        vec![rail_span(selected, row_bg), title_span],
                        vec![TextSpan::styled(policy_lbl, policy_tone).with_bg(row_bg)],
                        w,
                        row_bg,
                    ));
                } else {
                    rows.push(line_row(
                        vec![rail_span(selected, row_bg), title_span],
                        w,
                        row_bg,
                    ));
                }
            }
        }
        let desc = if !def.description.is_empty() {
            def.description.clone()
        } else {
            policy_lbl.to_string()
        };
        for chunk in wrap_chunks(&desc, text_w) {
            rows.push(line_row(
                vec![
                    rail_span(selected, row_bg),
                    TextSpan::styled(chunk, desc_tone).with_bg(row_bg),
                ],
                w,
                row_bg,
            ));
        }
        if !def.allow_list.is_empty() {
            let whitelist = format!("白名单: {}", def.allow_list.join(", "));
            for chunk in wrap_chunks(&whitelist, text_w) {
                rows.push(line_row(
                    vec![
                        rail_span(selected, row_bg),
                        TextSpan::styled(chunk, Tone::Muted).with_bg(row_bg),
                    ],
                    w,
                    row_bg,
                ));
            }
        }
        if selected {
            *focused_range = Some((start, rows.len()));
        }
    }
}

fn default_perm_badge(perm: DefaultPermission) -> (&'static str, Tone) {
    match perm {
        DefaultPermission::Allow => ("默认允许", Tone::Success),
        DefaultPermission::Approve => ("默认询问", Tone::Warning),
        DefaultPermission::Reject => ("默认拒绝", Tone::Error),
    }
}

fn module_footer_items(screen: &CentralScreen) -> &'static [(&'static str, &'static str)] {
    match screen.module_focus {
        ModuleDetailFocus::Permission { .. } => &[
            ("↑↓", "选择"),
            ("←→", "切换权限"),
            ("↵", "应用"),
            ("PgUp/Dn", "滚动"),
            ("Esc", "返回"),
        ],
        ModuleDetailFocus::Channel(_) => &[("↑↓", "选择"), ("PgUp/Dn", "滚动"), ("Esc", "返回")],
        ModuleDetailFocus::Actions => &[
            ("←→", "动作"),
            ("↵", "执行"),
            ("Space", "启停"),
            ("u", "升级"),
            ("↑↓", "列表"),
            ("Esc", "返回"),
        ],
    }
}

#[cfg(test)]
#[path = "central_module_tests.rs"]
mod tests;
