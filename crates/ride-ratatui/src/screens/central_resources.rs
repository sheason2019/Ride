//! Tier-1 module resource trace formatting, remote/local aggregation, and
//! Layer 3 resource monitor modal builders for [`super::CentralScreen`].

use ride_kernel::{ClusterResourceSnapshot, ModuleResourceStats, NodeResourceSnapshot};

use crate::engine::widgets::text::{fit_ellipsis, truncate_to_display_width};
use crate::engine::{Justify, Style, SurfaceTone, TextSpan, Tone, vnode as h};
use unicode_width::UnicodeWidthStr;

use super::central_list_view::format_endpoint_label;
use super::meta_ui::{blank_row, line_row, lr_row_id, modal_buttons_vnode, rail_span};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ResourceScopeFilter {
    #[default]
    All,
    Central,
    Local,
}

impl ResourceScopeFilter {
    pub fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::All),
            1 => Some(Self::Central),
            2 => Some(Self::Local),
            _ => None,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::All => Self::Central,
            Self::Central => Self::Local,
            Self::Local => Self::All,
        }
    }

    pub fn label(self, is_remote: bool) -> &'static str {
        match (self, is_remote) {
            (Self::All, _) => "全部",
            (Self::Central, true) => "远端",
            (Self::Central, false) => "Central",
            (Self::Local, true) => "本机",
            (Self::Local, false) => "Peer",
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct NodeTotals {
    pub module_count: usize,
    pub active_count: usize,
    pub process_pid: u32,
    pub process_memory_bytes: u64,
    pub process_memory_peak_bytes: u64,
    pub process_cpu_time_us: u64,
    pub wasm_memory_bytes: u64,
    pub wasm_memory_peak_bytes: u64,
    pub cpu_time_us: u64,
    pub bus_bytes: u64,
    pub disk_bytes: u64,
}

pub(super) fn summarize_node(node: Option<&NodeResourceSnapshot>) -> NodeTotals {
    let mut totals = NodeTotals::default();
    let Some(node) = node else {
        return totals;
    };
    if let Some(proc_stats) = &node.process {
        totals.process_pid = proc_stats.pid;
        totals.process_memory_bytes = proc_stats
            .memory_bytes
            .saturating_add(proc_stats.shell_memory_bytes);
        totals.process_memory_peak_bytes = proc_stats
            .memory_peak_bytes
            .saturating_add(proc_stats.shell_memory_bytes);
        totals.process_cpu_time_us = proc_stats
            .cpu_time_us
            .saturating_add(proc_stats.shell_cpu_time_us);
    }
    totals.module_count = node.modules.len();
    for m in &node.modules {
        if m.active {
            totals.active_count += 1;
        }
        totals.wasm_memory_bytes = totals.wasm_memory_bytes.saturating_add(m.wasm_memory_bytes);
        totals.wasm_memory_peak_bytes = totals
            .wasm_memory_peak_bytes
            .saturating_add(m.wasm_memory_peak_bytes);
        totals.cpu_time_us = totals.cpu_time_us.saturating_add(m.cpu_time_us);
        totals.bus_bytes = totals
            .bus_bytes
            .saturating_add(m.bus_rx_bytes)
            .saturating_add(m.bus_tx_bytes);
        totals.disk_bytes = totals
            .disk_bytes
            .saturating_add(m.sandbox_disk_bytes)
            .saturating_add(m.code_disk_bytes);
    }
    totals
}

pub(super) fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    if bytes < 1024 {
        return format!("{bytes}B");
    }
    let units = ["K", "M", "G", "T"];
    let mut val = (bytes as f64) / KIB;
    let mut idx = 0usize;
    while val >= KIB && idx + 1 < units.len() {
        val /= KIB;
        idx += 1;
    }
    if val >= 100.0 {
        format!("{val:.0}{}", units[idx])
    } else if val >= 10.0 {
        format!("{val:.1}{}", units[idx])
    } else {
        format!("{val:.2}{}", units[idx])
    }
}

pub(super) fn format_duration_us(us: u64) -> String {
    if us == 0 {
        return "0ms".to_string();
    }
    if us < 1_000 {
        return format!("{us}µs");
    }
    let ms = (us as f64) / 1_000.0;
    if ms < 1_000.0 {
        return if ms >= 100.0 {
            format!("{ms:.0}ms")
        } else {
            format!("{ms:.1}ms")
        };
    }
    let sec = ms / 1_000.0;
    if sec < 60.0 {
        return format!("{sec:.2}s");
    }
    let min = (sec / 60.0).floor() as u64;
    let rem = (sec % 60.0).round() as u64;
    format!("{min}m{rem}s")
}

pub(super) fn format_uptime_ms(ms: u64) -> String {
    let total_sec = ms / 1_000;
    if total_sec < 60 {
        return format!("{total_sec}s");
    }
    let min = total_sec / 60;
    let sec = total_sec % 60;
    if min < 60 {
        return format!("{min}m{sec}s");
    }
    format!("{}h{}m", min / 60, min % 60)
}

/// One-line resource overview shown inside Zone 1 of Central Detail.
pub(super) fn format_node_resource_line(snapshot: &ClusterResourceSnapshot) -> String {
    let c = summarize_node(snapshot.central.as_ref());
    let l = summarize_node(Some(&snapshot.local));
    let fmt_side = |label: &str, t: NodeTotals| {
        if t.process_memory_bytes > 0 {
            format!(
                "{label} 总计 {} (模块 {}) · CPU {}",
                format_bytes(t.process_memory_bytes),
                format_bytes(t.wasm_memory_bytes),
                format_duration_us(t.process_cpu_time_us),
            )
        } else {
            format!(
                "{label} {} · CPU {}",
                format_bytes(t.wasm_memory_bytes),
                format_duration_us(t.cpu_time_us),
            )
        }
    };
    if snapshot.is_remote {
        let remote_part = if snapshot.central.is_some() {
            fmt_side("远端", c)
        } else {
            "远端 暂不可用".to_string()
        };
        let local_part = fmt_side("本机", l);
        format!("{remote_part}  │  {local_part}")
    } else if l.process_memory_bytes > 0 || c.process_memory_bytes > 0 {
        let same_pid = c.process_pid > 0 && c.process_pid == l.process_pid;
        let total_proc_mem = if same_pid {
            l.process_memory_bytes.max(c.process_memory_bytes)
        } else {
            l.process_memory_bytes
                .saturating_add(c.process_memory_bytes)
        };
        let total_wasm = c.wasm_memory_bytes.saturating_add(l.wasm_memory_bytes);
        format!(
            "本机总计 {} (模块 {} · 宿主/Shell {})",
            format_bytes(total_proc_mem),
            format_bytes(total_wasm),
            format_bytes(total_proc_mem.saturating_sub(total_wasm)),
        )
    } else {
        let total_mem = c.wasm_memory_bytes.saturating_add(l.wasm_memory_bytes);
        let total_cpu = c.cpu_time_us.saturating_add(l.cpu_time_us);
        format!(
            "本机资源 {} · CPU {} (Central {} · Peer {})",
            format_bytes(total_mem),
            format_duration_us(total_cpu),
            format_bytes(c.wasm_memory_bytes),
            format_bytes(l.wasm_memory_bytes),
        )
    }
}

/// Compact per-module resource summary line shown inside the expanded Zone 2 card.
pub(super) fn format_module_inline_resource(
    snapshot: &ClusterResourceSnapshot,
    module_id: &str,
) -> Option<String> {
    let c = snapshot
        .central
        .as_ref()
        .and_then(|n| n.modules.iter().find(|m| m.id == module_id));
    let l = snapshot.local.modules.iter().find(|m| m.id == module_id);
    if c.is_none() && l.is_none() {
        return None;
    }
    let fmt_one = |label: &str, m: &ModuleResourceStats| {
        format!(
            "{label} {} / {}",
            format_bytes(m.wasm_memory_bytes),
            format_duration_us(m.cpu_time_us)
        )
    };
    let (c_label, l_label) = if snapshot.is_remote {
        ("远端", "本机")
    } else {
        ("Central", "Peer")
    };
    let mut parts = Vec::new();
    if let Some(m) = c {
        parts.push(fmt_one(c_label, m));
    }
    if let Some(m) = l {
        parts.push(fmt_one(l_label, m));
    }
    Some(parts.join("  ·  "))
}

/// Detailed Tier-1 resource rows embedded in Page 3 (`CentralSubView::Module`).
pub(super) fn module_detail_resource_rows(
    snapshot: &ClusterResourceSnapshot,
    module_id: &str,
    w: usize,
    bg: SurfaceTone,
) -> Vec<h::HostVNode> {
    let c = snapshot
        .central
        .as_ref()
        .and_then(|n| n.modules.iter().find(|m| m.id == module_id));
    let l = snapshot.local.modules.iter().find(|m| m.id == module_id);
    let mut rows = Vec::new();
    let (c_label, l_label) = if snapshot.is_remote {
        ("远端资源", "本机资源")
    } else {
        ("Central", "Peer")
    };
    for (label, stats) in [(c_label, c), (l_label, l)] {
        let Some(m) = stats else { continue };
        let summary = format!(
            "{label} · 内存 {}/{} · CPU {} · 总线 {} · 磁盘 {}",
            format_bytes(m.wasm_memory_bytes),
            format_bytes(m.wasm_memory_peak_bytes),
            format_duration_us(m.cpu_time_us),
            format_bytes(m.bus_rx_bytes.saturating_add(m.bus_tx_bytes)),
            format_bytes(m.sandbox_disk_bytes.saturating_add(m.code_disk_bytes)),
        );
        rows.push(line_row(
            vec![
                rail_span(false, bg),
                TextSpan::styled(fit_ellipsis(&summary, w.saturating_sub(2)), Tone::Default)
                    .with_bg(bg),
            ],
            w,
            bg,
        ));
        let detail = format!(
            "SQLite {}q/{} · HTTP {}/{} · 进程 {}/{} · 峰值Poll {}",
            m.sqlite_queries,
            format_bytes(m.sqlite_cache_bytes),
            m.http_in_requests,
            m.http_out_requests,
            m.process_active,
            m.process_spawns,
            format_duration_us(m.max_poll_us),
        );
        rows.push(line_row(
            vec![
                rail_span(false, bg),
                TextSpan::styled(fit_ellipsis(&detail, w.saturating_sub(2)), Tone::Muted)
                    .with_bg(bg),
            ],
            w,
            bg,
        ));
    }
    rows
}

struct MonitorEntry<'a> {
    module_id: &'a str,
    tag: &'static str,
    is_central: bool,
    stats: &'a ModuleResourceStats,
}

fn collect_monitor_entries(
    snapshot: &ClusterResourceSnapshot,
    scope: ResourceScopeFilter,
) -> Vec<MonitorEntry<'_>> {
    let (c_tag, l_tag) = if snapshot.is_remote {
        ("远端", "本机")
    } else {
        ("Central", "Peer")
    };
    let mut entries = Vec::new();
    if matches!(
        scope,
        ResourceScopeFilter::All | ResourceScopeFilter::Central
    ) && let Some(central) = &snapshot.central
    {
        for m in &central.modules {
            entries.push(MonitorEntry {
                module_id: &m.id,
                tag: c_tag,
                is_central: true,
                stats: m,
            });
        }
    }
    if matches!(scope, ResourceScopeFilter::All | ResourceScopeFilter::Local) {
        for m in &snapshot.local.modules {
            entries.push(MonitorEntry {
                module_id: &m.id,
                tag: l_tag,
                is_central: false,
                stats: m,
            });
        }
    }
    entries.sort_by(|a, b| {
        b.stats
            .wasm_memory_bytes
            .cmp(&a.stats.wasm_memory_bytes)
            .then_with(|| b.stats.cpu_time_us.cmp(&a.stats.cpu_time_us))
            .then_with(|| a.module_id.cmp(b.module_id))
            .then_with(|| b.is_central.cmp(&a.is_central))
    });
    entries
}

pub(super) fn monitor_entry_count(
    snapshot: Option<&ClusterResourceSnapshot>,
    scope: ResourceScopeFilter,
) -> usize {
    snapshot.map_or(0, |s| collect_monitor_entries(s, scope).len())
}

/// Renders the Layer 3 `Panel::ResourceMonitor` modal body.
pub(super) fn build_resource_monitor_body(
    snapshot: Option<&ClusterResourceSnapshot>,
    scope: ResourceScopeFilter,
    cursor: usize,
    w: usize,
) -> Vec<h::HostVNode> {
    let bg = SurfaceTone::Modal;
    let Some(snap) = snapshot else {
        return vec![
            line_row(
                vec![TextSpan::styled("正在采集模块资源开销…", Tone::Muted).with_bg(bg)],
                w,
                bg,
            ),
            blank_row(w, bg),
            modal_buttons_vnode(
                &[
                    ("modal:btn:refresh", "r 刷新", true),
                    ("modal:btn:close", "Esc 关闭", false),
                ],
                w,
            ),
        ];
    };

    let mut rows = Vec::new();
    push_monitor_summary_rows(&mut rows, snap, w);
    rows.push(blank_row(w, bg));

    let entries = collect_monitor_entries(snap, scope);
    rows.push(build_scope_filter_row(
        snap.is_remote,
        scope,
        entries.len(),
        w,
    ));
    push_monitor_entries_rows(&mut rows, &entries, cursor, w);

    rows.push(blank_row(w, bg));
    rows.push(modal_buttons_vnode(
        &[
            ("modal:btn:tab", "Tab 切换节点", true),
            ("modal:btn:refresh", "r 刷新", false),
            ("modal:btn:close", "Esc 关闭", false),
        ],
        w,
    ));
    rows
}

fn push_monitor_summary_rows(
    rows: &mut Vec<h::HostVNode>,
    snap: &ClusterResourceSnapshot,
    w: usize,
) {
    let c = summarize_node(snap.central.as_ref());
    let l = summarize_node(Some(&snap.local));
    let fmt_proc_and_mod = |t: NodeTotals| {
        if t.process_memory_bytes > 0 {
            let host_shell = t.process_memory_bytes.saturating_sub(t.wasm_memory_bytes);
            format!(
                "总计 {} (宿主/Shell {} · 模块 {}) · CPU {} · 磁盘 {}",
                format_bytes(t.process_memory_bytes),
                format_bytes(host_shell),
                format_bytes(t.wasm_memory_bytes),
                format_duration_us(t.process_cpu_time_us),
                format_bytes(t.disk_bytes),
            )
        } else {
            format!(
                "模块 {}/{} · CPU {} · 总线 {} · 磁盘 {} ({} 模块)",
                format_bytes(t.wasm_memory_bytes),
                format_bytes(t.wasm_memory_peak_bytes),
                format_duration_us(t.cpu_time_us),
                format_bytes(t.bus_bytes),
                format_bytes(t.disk_bytes),
                t.module_count,
            )
        }
    };
    if snap.is_remote {
        let host = format_endpoint_label(&snap.central_url);
        let remote_val = if snap.central.is_some() {
            format!("{host} · {}", fmt_proc_and_mod(c))
        } else {
            format!(
                "{host} · 暂不可用：{}",
                snap.central_error.as_deref().unwrap_or("未连接")
            )
        };
        let remote_tone = if snap.central.is_some() {
            Tone::Accent
        } else {
            Tone::Warning
        };
        rows.push(kv_modal_row("远端 Central", &remote_val, remote_tone, w));
        rows.push(kv_modal_row(
            "本机 Peer",
            &fmt_proc_and_mod(l),
            Tone::Success,
            w,
        ));
    } else if snap.central.is_some()
        && c.process_pid > 0
        && c.process_pid == l.process_pid
        && (l.process_memory_bytes > 0 || c.process_memory_bytes > 0)
    {
        let shared_mem = l.process_memory_bytes.max(c.process_memory_bytes);
        let shared_cpu = l.process_cpu_time_us.max(c.process_cpu_time_us);
        let total_wasm = l.wasm_memory_bytes.saturating_add(c.wasm_memory_bytes);
        let host_shell = shared_mem.saturating_sub(total_wasm);
        let total_disk = l.disk_bytes.saturating_add(c.disk_bytes);
        let summary = format!(
            "总计 {} (宿主/Shell {} · 模块 {}) · CPU {} · 磁盘 {}",
            format_bytes(shared_mem),
            format_bytes(host_shell),
            format_bytes(total_wasm),
            format_duration_us(shared_cpu),
            format_bytes(total_disk),
        );
        rows.push(kv_modal_row("本机进程", &summary, Tone::Success, w));
        let mod_breakdown = format!(
            "Peer {} ({} 模块) · Central {} ({} 模块)",
            format_bytes(l.wasm_memory_bytes),
            l.module_count,
            format_bytes(c.wasm_memory_bytes),
            c.module_count,
        );
        rows.push(kv_modal_row("模块分布", &mod_breakdown, Tone::Accent, w));
    } else {
        rows.push(kv_modal_row(
            "本机 Peer",
            &fmt_proc_and_mod(l),
            Tone::Success,
            w,
        ));
        if snap.central.is_some() {
            rows.push(kv_modal_row(
                "本机 Central",
                &fmt_proc_and_mod(c),
                Tone::Accent,
                w,
            ));
        }
    }
}

fn build_scope_filter_row(
    is_remote: bool,
    scope: ResourceScopeFilter,
    count: usize,
    w: usize,
) -> h::HostVNode {
    let bg = SurfaceTone::Modal;
    let chips: Vec<h::HostVNode> = [
        ResourceScopeFilter::All,
        ResourceScopeFilter::Central,
        ResourceScopeFilter::Local,
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, candidate)| {
        let label = format!(" {} ", candidate.label(is_remote));
        let (fg, chip_bg, bold) = if candidate == scope {
            (Tone::Inverse, SurfaceTone::Cta, true)
        } else {
            (Tone::Muted, SurfaceTone::Chip, false)
        };
        let span = TextSpan::styled(label.clone(), fg).with_bg(chip_bg);
        let span = if bold { span.bold() } else { span };
        h::rich_text(
            vec![span],
            Style::row()
                .w(label.width() as u16)
                .h(1)
                .bg(chip_bg)
                .with_id(format!("modal:res:scope:{idx}")),
        )
    })
    .collect();
    let count_text = format!("{count} 个实例");
    let count_w = count_text.width() as u16;
    let left = h::row(Style::row().h(1).bg(bg).gap(1), chips);
    let right = h::rich_text(
        vec![TextSpan::styled(count_text, Tone::Muted).with_bg(bg)],
        Style::row().w(count_w).h(1).bg(bg),
    );
    h::row(
        Style::row()
            .w(w as u16)
            .h(1)
            .bg(bg)
            .justify(Justify::SpaceBetween),
        vec![left, right],
    )
}

fn push_monitor_entries_rows(
    rows: &mut Vec<h::HostVNode>,
    entries: &[MonitorEntry<'_>],
    cursor: usize,
    w: usize,
) {
    let bg = SurfaceTone::Modal;
    if entries.is_empty() {
        rows.push(line_row(
            vec![TextSpan::styled("当前视图下无运行中的模块实例", Tone::Muted).with_bg(bg)],
            w,
            bg,
        ));
        return;
    }

    let clamped_cursor = cursor.min(entries.len().saturating_sub(1));
    let max_visible = 7usize;
    let top = clamped_cursor.saturating_add(1).saturating_sub(max_visible);
    for (idx, entry) in entries.iter().enumerate().skip(top).take(max_visible) {
        let selected = idx == clamped_cursor;
        let row_bg = if selected { SurfaceTone::RowFocus } else { bg };
        let tag_tone = if entry.is_central {
            Tone::Accent
        } else {
            Tone::Success
        };
        let metrics = format!(
            "{} / {}  CPU {}  盘 {}",
            format_bytes(entry.stats.wasm_memory_bytes),
            format_bytes(entry.stats.wasm_memory_peak_bytes),
            format_duration_us(entry.stats.cpu_time_us),
            format_bytes(
                entry
                    .stats
                    .sandbox_disk_bytes
                    .saturating_add(entry.stats.code_disk_bytes)
            ),
        );
        let left_budget = w.saturating_sub(metrics.len() + 10).max(12);
        let left = vec![
            TextSpan::styled(if selected { "▸ " } else { "  " }, Tone::Accent)
                .with_bg(row_bg)
                .bold(),
            TextSpan::styled(format!("[{}] ", entry.tag), tag_tone).with_bg(row_bg),
            TextSpan::styled(
                fit_ellipsis(entry.module_id, left_budget),
                if selected {
                    Tone::Default
                } else {
                    Tone::Secondary
                },
            )
            .with_bg(row_bg),
        ];
        let right = vec![TextSpan::styled(metrics, Tone::Muted).with_bg(row_bg)];
        rows.push(
            lr_row_id(left, right, w, row_bg, format!("modal:res:row:{idx}")).hover_surface(),
        );
    }

    if let Some(sel) = entries.get(clamped_cursor) {
        let m = sel.stats;
        rows.push(blank_row(w, bg));
        let line1 = format!(
            "总线 ↓{}({}) ↑{}({}) · 订阅/在途 {}/{} · HTTP ↓{} ↑{}",
            m.bus_rx_msgs,
            format_bytes(m.bus_rx_bytes),
            m.bus_tx_msgs,
            format_bytes(m.bus_tx_bytes),
            m.active_subscriptions,
            m.active_deliveries,
            m.http_in_requests,
            m.http_out_requests,
        );
        let line2 = format!(
            "SQLite {}连 {}次({}) 缓存{} · 进程 {}/{}({}) · 调度 {}次 峰值{} · 运行 {}",
            m.sqlite_open_conns,
            m.sqlite_queries,
            format_duration_us(m.sqlite_time_us),
            format_bytes(m.sqlite_cache_bytes),
            m.process_active,
            m.process_spawns,
            format_bytes(m.process_stdio_bytes),
            m.poll_count,
            format_duration_us(m.max_poll_us),
            format_uptime_ms(m.uptime_ms),
        );
        rows.push(line_row(
            vec![TextSpan::styled(fit_ellipsis(&line1, w), Tone::Secondary).with_bg(bg)],
            w,
            bg,
        ));
        rows.push(line_row(
            vec![TextSpan::styled(fit_ellipsis(&line2, w), Tone::Muted).with_bg(bg)],
            w,
            bg,
        ));
    }
}

fn kv_modal_row(key: &str, value: &str, val_tone: Tone, w: usize) -> h::HostVNode {
    line_row(
        vec![
            TextSpan::styled(truncate_to_display_width(key, 12), Tone::Muted)
                .with_bg(SurfaceTone::Modal),
            TextSpan::styled(fit_ellipsis(value, w.saturating_sub(12)), val_tone)
                .with_bg(SurfaceTone::Modal),
        ],
        w,
        SurfaceTone::Modal,
    )
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyCode;
    use ride_kernel::{ConnectionState, ModuleSyncState};

    use super::super::central_tests::{
        assert_cjk_invariants, assert_no_box_borders, buf_to_text, ch, key, render_with_theme,
        sample_modules,
    };
    use super::super::{CentralAction, CentralScreen};
    use crate::engine::SurfaceTheme;

    #[test]
    fn resource_monitor_separates_remote_central_and_local_peer_usage() {
        let mut screen = CentralScreen::default();
        let theme = SurfaceTheme::dark(None);
        screen.set_connection(
            "https://remote.example:17433",
            false,
            ConnectionState::Connected { module_count: 2 },
            ModuleSyncState::Ready { module_count: 2 },
            1,
        );
        screen.set_modules(sample_modules());
        screen.open_from_workspace();
        screen.set_resource_stats(ride_kernel::ClusterResourceSnapshot {
            is_remote: true,
            central_url: "https://remote.example:17433".to_string(),
            captured_at_ms: 1_000,
            central: Some(ride_kernel::NodeResourceSnapshot {
                role: ride_kernel::NodeRole::Central,
                captured_at_ms: 1_000,
                process: Some(ride_kernel::ProcessResourceStats {
                    pid: 1001,
                    memory_bytes: 64 * 1024 * 1024,
                    memory_peak_bytes: 80 * 1024 * 1024,
                    cpu_time_us: 120_000,
                    thread_count: 8,
                    ..Default::default()
                }),
                modules: vec![ride_kernel::ModuleResourceStats {
                    id: "ghcr.io/acme/tool-runner".to_string(),
                    active: true,
                    uptime_ms: 12_000,
                    wasm_memory_bytes: 4 * 1024 * 1024,
                    wasm_memory_peak_bytes: 8 * 1024 * 1024,
                    cpu_time_us: 15_000,
                    bus_rx_msgs: 3,
                    bus_rx_bytes: 2048,
                    bus_tx_msgs: 3,
                    bus_tx_bytes: 1024,
                    sandbox_disk_bytes: 1024 * 1024,
                    ..Default::default()
                }],
            }),
            central_error: None,
            local: ride_kernel::NodeResourceSnapshot {
                role: ride_kernel::NodeRole::Peer,
                captured_at_ms: 1_000,
                process: Some(ride_kernel::ProcessResourceStats {
                    pid: 2002,
                    memory_bytes: 48 * 1024 * 1024,
                    memory_peak_bytes: 56 * 1024 * 1024,
                    cpu_time_us: 40_000,
                    thread_count: 6,
                    ..Default::default()
                }),
                modules: vec![ride_kernel::ModuleResourceStats {
                    id: "local/中文扩展包".to_string(),
                    active: true,
                    uptime_ms: 8_000,
                    wasm_memory_bytes: 2 * 1024 * 1024,
                    wasm_memory_peak_bytes: 3 * 1024 * 1024,
                    cpu_time_us: 4_000,
                    ..Default::default()
                }],
            },
        });

        let detail_buf = render_with_theme(&screen, 120, 32, &theme);
        assert_cjk_invariants(&detail_buf);
        let detail_text = buf_to_text(&detail_buf);
        assert!(
            detail_text.contains("远端 总计 64.0M (模块 4.00M)"),
            "{detail_text}"
        );
        assert!(
            detail_text.contains("本机 总计 48.0M (模块 2.00M)"),
            "{detail_text}"
        );

        assert_eq!(
            screen.handle_key(ch('m'), true),
            CentralAction::RefreshResourceStats
        );
        let modal_buf = render_with_theme(&screen, 110, 36, &theme);
        assert_no_box_borders(&buf_to_text(&modal_buf), "resource monitor modal");
        assert_cjk_invariants(&modal_buf);
        let modal_text = buf_to_text(&modal_buf);
        assert!(
            modal_text.contains("资源监视 · 远端 / 本机"),
            "{modal_text}"
        );
        assert!(modal_text.contains("[远端]"), "{modal_text}");
        assert!(modal_text.contains("[本机]"), "{modal_text}");

        assert_eq!(
            screen.handle_key(key(KeyCode::Tab), true),
            CentralAction::None
        );
        let remote_only = buf_to_text(&render_with_theme(&screen, 110, 36, &theme));
        assert!(
            remote_only.contains("ghcr.io/acme/tool-runner"),
            "{remote_only}"
        );
        assert!(!remote_only.contains("local/中文扩展包"), "{remote_only}");

        assert_eq!(
            screen.handle_key(ch('r'), true),
            CentralAction::RefreshResourceStats
        );
        assert_eq!(
            screen.handle_key(key(KeyCode::Esc), true),
            CentralAction::None
        );
    }

    #[test]
    fn resource_monitor_modal_deduplicates_embedded_central_same_pid() {
        let mut screen = CentralScreen::default();
        let theme = SurfaceTheme::dark(None);
        screen.set_connection(
            "http://127.0.0.1:17433",
            true,
            ConnectionState::Connected { module_count: 2 },
            ModuleSyncState::Ready { module_count: 2 },
            1,
        );
        screen.set_modules(sample_modules());
        screen.open_from_workspace();
        let shared_proc = ride_kernel::ProcessResourceStats {
            pid: 4242,
            memory_bytes: 100 * 1024 * 1024,
            memory_peak_bytes: 120 * 1024 * 1024,
            cpu_time_us: 80_000,
            thread_count: 10,
            ..Default::default()
        };
        screen.set_resource_stats(ride_kernel::ClusterResourceSnapshot {
            is_remote: false,
            central_url: "http://127.0.0.1:17433".to_string(),
            captured_at_ms: 2_000,
            central: Some(ride_kernel::NodeResourceSnapshot {
                role: ride_kernel::NodeRole::Central,
                captured_at_ms: 2_000,
                process: Some(shared_proc.clone()),
                modules: vec![ride_kernel::ModuleResourceStats {
                    id: "ghcr.io/acme/central-mod".to_string(),
                    active: true,
                    wasm_memory_bytes: 8 * 1024 * 1024,
                    ..Default::default()
                }],
            }),
            central_error: None,
            local: ride_kernel::NodeResourceSnapshot {
                role: ride_kernel::NodeRole::Peer,
                captured_at_ms: 2_000,
                process: Some(shared_proc),
                modules: vec![ride_kernel::ModuleResourceStats {
                    id: "ghcr.io/acme/peer-mod".to_string(),
                    active: true,
                    wasm_memory_bytes: 12 * 1024 * 1024,
                    ..Default::default()
                }],
            },
        });

        assert_eq!(
            screen.handle_key(ch('m'), true),
            CentralAction::RefreshResourceStats
        );
        let modal_buf = render_with_theme(&screen, 120, 36, &theme);
        assert_cjk_invariants(&modal_buf);
        let modal_text = buf_to_text(&modal_buf);
        assert!(
            modal_text.contains("总计 100M (宿主/Shell 80.0M · 模块 20.0M)"),
            "expected deduplicated same-PID summary, got:\n{modal_text}"
        );
        assert!(
            modal_text.contains("Peer 12.0M (1 模块) · Central 8.00M (1 模块)"),
            "expected per-role module breakdown, got:\n{modal_text}"
        );
        assert!(
            !modal_text.contains("本机 Central"),
            "must not duplicate shared process RSS under a second Central row:\n{modal_text}"
        );
    }
}
