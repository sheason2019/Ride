//! Borderless elevated Layer 3 modal builders for [`super::DaemonScreen`].

use ratatui::layout::Rect;
use ride_kernel::DangerousPermission;
use ride_kernel::bundle::{BundleSource, BundleView, permission_name};

use crate::engine::widgets::editor::Editor;
use crate::engine::widgets::text::{fit_ellipsis, truncate_to_display_width};
use crate::engine::{ModalProps, Style, SurfaceTone, TextSpan, Tone, vnode as h};

use super::daemon_forms::Panel;
use super::meta_ui::{
    blank_row, card_dims, choice_vnode, error_vnodes, huh_input_vnodes, line_row,
    modal_buttons_vnode, warn_vnode,
};

fn describe_permission_zh(perm: DangerousPermission) -> &'static str {
    match perm {
        DangerousPermission::HostFs => "读写宿主机 (/host)",
        DangerousPermission::HostExec => "执行宿主机命令",
        DangerousPermission::HostEnv => "读取环境变量",
        DangerousPermission::HostNet => "访问外部网络",
    }
}

pub(super) fn build_modal_vnode(panel: &Panel, area: Rect) -> h::HostVNode {
    let max_w: u16 = match panel {
        Panel::Help => 72,
        Panel::BundleInspect { .. } => 74,
        _ => 66,
    };
    let (_, _, inner_w, _) = card_dims(area.width, area.height, max_w);
    let w = inner_w.max(10);

    let (title, body) = match panel {
        Panel::AddDaemon {
            url_editor,
            secret,
            focus_secret,
            error,
        } => (
            "添加守护进程".to_string(),
            add_daemon_body(url_editor, secret, *focus_secret, error.as_deref(), w),
        ),
        Panel::ConnectUrl { editor, error } => (
            "修改节点地址".to_string(),
            single_input_body(
                "节点地址 URL",
                editor,
                "http://127.0.0.1:17433",
                error.as_deref(),
                "↵ 连接",
                w,
            ),
        ),
        Panel::AuthSecret { url, secret, error } => (
            "节点鉴权".to_string(),
            auth_secret_body(url, secret, error.as_deref(), w),
        ),
        Panel::Install { editor, error } => (
            "安装扩展包".to_string(),
            single_input_body(
                "来源（别名 / OCI 引用 / .oci.tar）",
                editor,
                "ghcr.io/org/bundle（或别名）",
                error.as_deref(),
                "↵ 安装",
                w,
            ),
        ),
        Panel::Approve {
            bundle,
            version,
            pending,
            checked,
            cursor,
            download_info,
            error,
            ..
        } => (
            format!("权限审批 · {bundle} v{version}"),
            approve_body(
                pending,
                checked,
                *cursor,
                *download_info,
                error.as_deref(),
                w,
            ),
        ),
        Panel::ConfirmDisable { bundle, confirm } => (
            format!("确认停用 {bundle}"),
            vec![
                warn_vnode("核心平台组件，停用后将中止其服务", w),
                blank_row(w, SurfaceTone::Modal),
                modal_buttons_vnode(&[("停用", *confirm), ("取消", !*confirm)], w),
            ],
        ),
        Panel::ConfirmRemove {
            bundle,
            essential,
            choice,
        } => (
            format!("卸载 · {bundle}"),
            remove_body(*essential, *choice, w),
        ),
        Panel::BundleInspect {
            view,
            tui_count,
            cursor,
        } => (
            format!("扩展包档案 · {}", view.name),
            inspect_body(view, *tui_count, *cursor, w),
        ),
        Panel::Settings {
            home,
            log_path,
            default_port,
        } => (
            "系统设置".to_string(),
            settings_body(home, log_path, *default_port, w),
        ),
        Panel::Help => ("快捷键".to_string(), help_body(w)),
    };

    h::modal(
        ModalProps {
            title,
            subtitle: None,
            width_pct: 0,
            height_pct: 0,
            dismissible: true,
        },
        Style::col().max_w(max_w),
        body,
    )
}

fn add_daemon_body(
    url_editor: &Editor,
    secret: &str,
    focus_secret: bool,
    error: Option<&str>,
    w: usize,
) -> Vec<h::HostVNode> {
    let mut rows = huh_input_vnodes(
        "地址 URL",
        &url_editor.input,
        Some(url_editor.cursor_byte()),
        !focus_secret,
        "https://host:17433",
        w,
    );
    rows.push(blank_row(w, SurfaceTone::Modal));
    let masked = "•".repeat(secret.chars().count());
    rows.extend(huh_input_vnodes(
        "密钥 / Token（可选）",
        &masked,
        Some(masked.len()),
        focus_secret,
        "留空将复用已有凭证",
        w,
    ));
    rows.extend(error_vnodes(error, w));
    rows.push(blank_row(w, SurfaceTone::Modal));
    rows.push(modal_buttons_vnode(
        &[
            ("↵ 保存连接", true),
            ("Tab 切字段", false),
            ("Esc 取消", false),
        ],
        w,
    ));
    rows
}

fn single_input_body(
    label: &str,
    editor: &Editor,
    placeholder: &str,
    error: Option<&str>,
    submit_label: &str,
    w: usize,
) -> Vec<h::HostVNode> {
    let mut rows = huh_input_vnodes(
        label,
        &editor.input,
        Some(editor.cursor_byte()),
        true,
        placeholder,
        w,
    );
    rows.extend(error_vnodes(error, w));
    rows.push(blank_row(w, SurfaceTone::Modal));
    rows.push(modal_buttons_vnode(
        &[(submit_label, true), ("Esc 取消", false)],
        w,
    ));
    rows
}

fn auth_secret_body(url: &str, secret: &str, error: Option<&str>, w: usize) -> Vec<h::HostVNode> {
    let masked = "•".repeat(secret.chars().count());
    let mut rows = vec![line_row(
        vec![TextSpan::styled(fit_ellipsis(url, w), Tone::Muted).with_bg(SurfaceTone::Modal)],
        w,
        SurfaceTone::Modal,
    )];
    rows.push(blank_row(w, SurfaceTone::Modal));
    rows.extend(huh_input_vnodes(
        "密钥 / Token",
        &masked,
        Some(masked.len()),
        true,
        "输入 Token 或 RIDE_SECRET",
        w,
    ));
    rows.extend(error_vnodes(error, w));
    rows.push(blank_row(w, SurfaceTone::Modal));
    rows.push(modal_buttons_vnode(
        &[("↵ 认证", true), ("Esc 取消", false)],
        w,
    ));
    rows
}

fn remove_body(essential: bool, choice: usize, w: usize) -> Vec<h::HostVNode> {
    let mut rows = Vec::new();
    if essential {
        rows.extend(error_vnodes(Some("核心组件，卸载将中断系统能力"), w));
        rows.push(blank_row(w, SurfaceTone::Modal));
    }
    for (idx, label) in ["取消", "仅卸载（保留数据）", "卸载并清除全部数据"]
        .iter()
        .enumerate()
    {
        let tone = if idx == 2 { Tone::Error } else { Tone::Accent };
        rows.push(choice_vnode(idx == choice, "", label, None, tone, w));
    }
    rows.push(blank_row(w, SurfaceTone::Modal));
    rows.push(modal_buttons_vnode(
        &[("↵ 确认", true), ("Esc 取消", false)],
        w,
    ));
    rows
}

fn approve_body(
    pending: &[(String, DangerousPermission)],
    checked: &[bool],
    cursor: usize,
    download_info: Option<(u64, u64)>,
    error: Option<&str>,
    w: usize,
) -> Vec<h::HostVNode> {
    let mut rows = Vec::new();
    if let Some((missing, total)) = download_info {
        let info = format!(
            "待下载 {} KB / 共 {} KB（已命中缓存层自动跳过）",
            missing.div_ceil(1024),
            total.div_ceil(1024)
        );
        rows.push(line_row(
            vec![TextSpan::styled(fit_ellipsis(&info, w), Tone::Muted).with_bg(SurfaceTone::Modal)],
            w,
            SurfaceTone::Modal,
        ));
        rows.push(blank_row(w, SurfaceTone::Modal));
    }
    for (i, (module, perm)) in pending.iter().enumerate() {
        let marker = if checked[i] { "[✓]" } else { "[ ]" };
        let tone = if checked[i] {
            Tone::Accent
        } else {
            Tone::Warning
        };
        let label = format!("{module} · {}", permission_name(*perm));
        rows.push(choice_vnode(
            i == cursor,
            marker,
            &label,
            Some(describe_permission_zh(*perm)),
            tone,
            w,
        ));
    }
    rows.extend(error_vnodes(error, w));
    rows.push(blank_row(w, SurfaceTone::Modal));
    rows.push(modal_buttons_vnode(
        &[
            ("↵ 批准所选", true),
            ("Space 切换", false),
            ("a 全选", false),
        ],
        w,
    ));
    rows
}

fn format_perm_list(perms: &[DangerousPermission]) -> String {
    perms
        .iter()
        .map(|p| permission_name(*p))
        .collect::<Vec<_>>()
        .join(",")
}

fn inspect_body(view: &BundleView, tui_count: usize, cursor: usize, w: usize) -> Vec<h::HostVNode> {
    let status = if !view.pending_modules.is_empty() && view.enabled {
        "部分待审"
    } else if !view.pending_modules.is_empty() {
        "待审批"
    } else if view.enabled {
        "已启用"
    } else {
        "已停用"
    };
    let source = match &view.source {
        BundleSource::Binary => "本地安装".to_string(),
        BundleSource::Oci {
            reference, digest, ..
        } => {
            let hex = digest.strip_prefix("sha256:").unwrap_or(digest);
            let hash = hex.get(..12).unwrap_or(hex);
            let label = if reference.is_empty() {
                "本地归档"
            } else {
                reference.as_str()
            };
            format!("OCI {label} · #{hash}")
        }
    };

    let mut rows = Vec::new();
    for (k, v, tone) in [
        ("版本", view.version.as_str(), Tone::Default),
        (
            "状态",
            status,
            if !view.pending_modules.is_empty() || !view.enabled {
                Tone::Warning
            } else {
                Tone::Success
            },
        ),
        ("来源", source.as_str(), Tone::Default),
        ("视图", &format!("{tui_count} 个 TUI 视图"), Tone::Default),
        (
            "安装",
            if view.installed_at.is_empty() {
                "-"
            } else {
                view.installed_at.as_str()
            },
            Tone::Muted,
        ),
    ] {
        rows.push(kv_row(k, v, tone, w));
    }
    if !view.module_views.is_empty() {
        rows.push(blank_row(w, SurfaceTone::Modal));
        for (i, mod_view) in view.module_views.iter().enumerate() {
            let (badge, tone) = if !mod_view.pending.is_empty() {
                ("[待审]", Tone::Warning)
            } else if mod_view.enabled {
                ("[启用]", Tone::Success)
            } else {
                ("[停用]", Tone::Muted)
            };
            let mut note_parts = Vec::new();
            if !mod_view.approved.is_empty() {
                note_parts.push(format!("已批:{}", format_perm_list(&mod_view.approved)));
            }
            if !mod_view.pending.is_empty() {
                note_parts.push(format!("待审:{}", format_perm_list(&mod_view.pending)));
            }
            let note = if note_parts.is_empty() {
                None
            } else {
                Some(note_parts.join(" "))
            };
            rows.push(choice_vnode(
                i == cursor,
                badge,
                &mod_view.name,
                note.as_deref(),
                tone,
                w,
            ));
        }
    }
    if let Some(err) = &view.last_error {
        rows.extend(error_vnodes(Some(err), w));
    }
    rows.push(blank_row(w, SurfaceTone::Modal));
    rows.push(modal_buttons_vnode(
        &[("Space/↵ 启停或审批", true), ("Esc 关闭", false)],
        w,
    ));
    rows
}

fn settings_body(home: &str, log_path: &str, port: u16, w: usize) -> Vec<h::HostVNode> {
    vec![
        kv_row("Ride 目录", home, Tone::Default, w),
        kv_row("TUI 日志", log_path, Tone::Default, w),
        kv_row("默认端口", &port.to_string(), Tone::Muted, w),
        blank_row(w, SurfaceTone::Modal),
        modal_buttons_vnode(&[("Esc / ↵ 关闭", false)], w),
    ]
}

fn help_body(w: usize) -> Vec<h::HostVNode> {
    let entries = [
        ("↑↓ / j k", "移动焦点"),
        ("←→ / Tab", "切换动作 / 焦点区"),
        ("↵", "打开详情 / 进入工作区"),
        ("w", "一键进入工作区"),
        ("a / e / t / x", "添加 / 地址 / 鉴权 / 遗忘"),
        ("i / Space / p", "安装 / 启停 / 权限审批"),
        ("u / v / /", "升级 / 档案 / 过滤"),
        ("r / s / q", "刷新探测 / 设置 / 退出"),
    ];
    let mut rows: Vec<h::HostVNode> = entries
        .iter()
        .map(|(k, desc)| {
            line_row(
                vec![
                    TextSpan::styled(truncate_to_display_width(k, 16), Tone::Accent)
                        .with_bg(SurfaceTone::Modal)
                        .bold(),
                    TextSpan::styled(*desc, Tone::Default).with_bg(SurfaceTone::Modal),
                ],
                w,
                SurfaceTone::Modal,
            )
        })
        .collect();
    rows.push(blank_row(w, SurfaceTone::Modal));
    rows.push(modal_buttons_vnode(&[("Esc / ? 关闭", false)], w));
    rows
}

fn kv_row(key: &str, value: &str, val_tone: Tone, w: usize) -> h::HostVNode {
    line_row(
        vec![
            TextSpan::styled(truncate_to_display_width(key, 10), Tone::Muted)
                .with_bg(SurfaceTone::Modal),
            TextSpan::styled(fit_ellipsis(value, w.saturating_sub(10)), val_tone)
                .with_bg(SurfaceTone::Modal),
        ],
        w,
        SurfaceTone::Modal,
    )
}
