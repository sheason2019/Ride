//! Borderless elevated Layer 3 modal builders for [`super::CentralScreen`].

use ratatui::layout::Rect;
use ride_kernel::ClusterResourceSnapshot;

use crate::engine::widgets::editor::Editor;
use crate::engine::widgets::text::{fit_ellipsis, truncate_to_display_width};
use crate::engine::{ModalProps, Style, SurfaceTone, TextSpan, Tone, vnode as h};

use super::central_forms::{Panel, PendingApprovalItem};
use super::central_resources::build_resource_monitor_body;
use super::meta_ui::{
    ModalInputSpec, blank_row, card_dims, choice_vnodes, error_vnodes, huh_input_vnodes, line_row,
    modal_buttons_vnode, warn_vnode,
};

pub(super) fn build_modal_vnode(
    panel: &Panel,
    resource_stats: Option<&ClusterResourceSnapshot>,
    area: Rect,
) -> h::HostVNode {
    let max_w: u16 = if matches!(panel, Panel::ResourceMonitor { .. }) {
        86
    } else {
        66
    };
    let (_, _, inner_w, _) = card_dims(area.width, area.height, max_w);
    let w = inner_w.max(10);

    let (title, body) = match panel {
        Panel::AddCentral {
            url_editor,
            secret_editor,
            focus_secret,
            error,
        } => (
            "添加 Central".to_string(),
            add_central_body(
                url_editor,
                secret_editor,
                *focus_secret,
                error.as_deref(),
                w,
            ),
        ),
        Panel::AuthSecret {
            url,
            secret_editor,
            error,
        } => (
            "节点鉴权".to_string(),
            auth_secret_body(url, secret_editor, error.as_deref(), w),
        ),
        Panel::Install { editor, error } => (
            "安装模块".to_string(),
            single_input_body(
                "来源（OCI 引用 / OCI 目录 / .oci.tar）",
                editor,
                "ghcr.io/org/module",
                error.as_deref(),
                "↵ 安装",
                w,
            ),
        ),
        Panel::Approve {
            module,
            version,
            pending,
            checked,
            cursor,
            download_info,
            error,
            ..
        } => (
            format!("权限审批 · {module} v{version}"),
            approve_body(
                pending,
                checked,
                *cursor,
                *download_info,
                error.as_deref(),
                w,
            ),
        ),
        Panel::ConfirmDisable { module, confirm } => (
            format!("确认停用 {module}"),
            vec![
                warn_vnode("核心平台组件，停用后将中止其服务", w),
                blank_row(w, SurfaceTone::Modal),
                modal_buttons_vnode(
                    &[
                        ("modal:btn:confirm", "停用", *confirm),
                        ("modal:btn:cancel", "取消", !*confirm),
                    ],
                    w,
                ),
            ],
        ),
        Panel::ConfirmRemove {
            module,
            essential,
            choice,
        } => (
            format!("卸载 · {module}"),
            remove_body(*essential, *choice, w),
        ),
        Panel::ResourceMonitor { scope, cursor } => (
            match resource_stats {
                Some(snap) if snap.is_remote => "资源监视 · 远端 / 本机".to_string(),
                _ => "资源监视 · 本机".to_string(),
            },
            build_resource_monitor_body(resource_stats, *scope, *cursor, w),
        ),
        Panel::Settings {
            home,
            log_path,
            default_port,
        } => (
            "系统设置".to_string(),
            settings_body(home, log_path, *default_port, w),
        ),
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

fn add_central_body(
    url_editor: &Editor,
    secret_editor: &Editor,
    focus_secret: bool,
    error: Option<&str>,
    w: usize,
) -> Vec<h::HostVNode> {
    let mut rows = huh_input_vnodes(
        ModalInputSpec {
            label: "地址 URL",
            editor: url_editor,
            placeholder: "https://ride.example.com",
            input_id: "modal:input:url",
            focused: !focus_secret,
            password: false,
            has_error: error.is_some() && !focus_secret,
        },
        w,
    );
    rows.push(blank_row(w, SurfaceTone::Modal));
    rows.extend(huh_input_vnodes(
        ModalInputSpec {
            label: "密钥 / Token（可选）",
            editor: secret_editor,
            placeholder: "留空将复用已有凭证",
            input_id: "modal:input:secret",
            focused: focus_secret,
            password: true,
            has_error: error.is_some() && focus_secret,
        },
        w,
    ));
    rows.extend(error_vnodes(error, w));
    rows.push(blank_row(w, SurfaceTone::Modal));
    rows.push(modal_buttons_vnode(
        &[
            ("modal:btn:submit", "↵ 保存连接", true),
            ("modal:btn:tab", "Tab 切字段", false),
            ("modal:btn:cancel", "Esc 取消", false),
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
        ModalInputSpec {
            label,
            editor,
            placeholder,
            input_id: "modal:input:main",
            focused: true,
            password: false,
            has_error: error.is_some(),
        },
        w,
    );
    rows.extend(error_vnodes(error, w));
    rows.push(blank_row(w, SurfaceTone::Modal));
    rows.push(modal_buttons_vnode(
        &[
            ("modal:btn:submit", submit_label, true),
            ("modal:btn:cancel", "Esc 取消", false),
        ],
        w,
    ));
    rows
}

fn auth_secret_body(
    url: &str,
    secret_editor: &Editor,
    error: Option<&str>,
    w: usize,
) -> Vec<h::HostVNode> {
    let mut rows = vec![line_row(
        vec![TextSpan::styled(fit_ellipsis(url, w), Tone::Muted).with_bg(SurfaceTone::Modal)],
        w,
        SurfaceTone::Modal,
    )];
    rows.push(blank_row(w, SurfaceTone::Modal));
    rows.extend(huh_input_vnodes(
        ModalInputSpec {
            label: "密钥 / Token",
            editor: secret_editor,
            placeholder: "输入 Token 或 RIDE_SECRET",
            input_id: "modal:input:main",
            focused: true,
            password: true,
            has_error: error.is_some(),
        },
        w,
    ));
    rows.extend(error_vnodes(error, w));
    rows.push(blank_row(w, SurfaceTone::Modal));
    rows.push(modal_buttons_vnode(
        &[
            ("modal:btn:submit", "↵ 认证", true),
            ("modal:btn:cancel", "Esc 取消", false),
        ],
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
        rows.extend(choice_vnodes(
            idx == choice,
            "",
            label,
            None,
            tone,
            w,
            &format!("modal:remove:{idx}"),
        ));
    }
    rows.push(blank_row(w, SurfaceTone::Modal));
    rows.push(modal_buttons_vnode(
        &[
            ("modal:btn:submit", "↵ 确认", true),
            ("modal:btn:cancel", "Esc 取消", false),
        ],
        w,
    ));
    rows
}

fn approve_body(
    pending: &[PendingApprovalItem],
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
    for (i, item) in pending.iter().enumerate() {
        let marker = if checked[i] { "[✓]" } else { "[ ]" };
        let tone = if checked[i] {
            Tone::Accent
        } else {
            Tone::Warning
        };
        rows.extend(choice_vnodes(
            i == cursor,
            marker,
            &item.label,
            Some(&item.hint),
            tone,
            w,
            &format!("modal:approve:{i}"),
        ));
    }
    rows.extend(error_vnodes(error, w));
    rows.push(blank_row(w, SurfaceTone::Modal));
    rows.push(modal_buttons_vnode(
        &[
            ("modal:btn:submit", "↵ 批准所选", true),
            ("modal:btn:toggle", "Space 切换", false),
            ("modal:btn:all", "a 全选", false),
        ],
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
        modal_buttons_vnode(&[("modal:btn:close", "Esc / ↵ 关闭", false)], w),
    ]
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
