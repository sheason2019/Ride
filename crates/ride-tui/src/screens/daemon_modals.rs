//! Borderless elevated Layer 3 modal rendering for [`super::DaemonScreen`].

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ride_kernel::DangerousPermission;
use ride_kernel::bundle::{BundleSource, BundleView, permission_name};

use super::daemon_forms::Panel;
use super::kit::modal::{
    choice_line, error_lines, huh_input_lines, modal_buttons_line, modal_inner_width,
    render_modal_frame, warn_line,
};
use super::kit::{SurfaceTheme, display_pad, fit_ellipsis, styled_line_bg};

fn describe_permission_zh(perm: DangerousPermission) -> &'static str {
    match perm {
        DangerousPermission::HostFs => "读写宿主机 (/host)",
        DangerousPermission::HostExec => "执行宿主机命令",
        DangerousPermission::HostEnv => "读取环境变量",
        DangerousPermission::HostNet => "访问外部网络",
    }
}

pub(super) fn render_modal(panel: &Panel, frame: &mut Frame, area: Rect, theme: &SurfaceTheme) {
    let max_w: u16 = match panel {
        Panel::Help => 72,
        Panel::BundleInspect { .. } => 74,
        _ => 66,
    };
    let inner_w = modal_inner_width(area, max_w);

    let (title, body) = match panel {
        Panel::AddDaemon {
            url_editor,
            secret,
            focus_secret,
            error,
        } => (
            "添加守护进程".to_string(),
            add_daemon_body(
                url_editor,
                secret,
                *focus_secret,
                error.as_deref(),
                inner_w,
                theme,
            ),
        ),
        Panel::ConnectUrl { editor, error } => (
            "修改节点地址".to_string(),
            single_input_body(
                "节点地址 URL",
                editor,
                "http://127.0.0.1:17433",
                error.as_deref(),
                "↵ 连接",
                inner_w,
                theme,
            ),
        ),
        Panel::AuthSecret { url, secret, error } => (
            "节点鉴权".to_string(),
            auth_secret_body(url, secret, error.as_deref(), inner_w, theme),
        ),
        Panel::Install { editor, error } => (
            "安装扩展包".to_string(),
            single_input_body(
                "来源（别名 / OCI 引用 / .oci.tar）",
                editor,
                "ghcr.io/org/bundle（或别名）",
                error.as_deref(),
                "↵ 安装",
                inner_w,
                theme,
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
                inner_w,
                theme,
            ),
        ),
        Panel::ConfirmDisable { bundle, confirm } => (
            format!("确认停用 {bundle}"),
            vec![
                warn_line("核心平台组件，停用后将中止其服务", inner_w, theme),
                styled_line_bg(Vec::new(), inner_w, theme.modal_bg),
                modal_buttons_line(&[("停用", *confirm), ("取消", !*confirm)], inner_w, theme),
            ],
        ),
        Panel::ConfirmRemove {
            bundle,
            essential,
            choice,
        } => (
            format!("卸载 · {bundle}"),
            remove_body(*essential, *choice, inner_w, theme),
        ),
        Panel::BundleInspect {
            view,
            tui_count,
            cursor,
        } => (
            format!("扩展包档案 · {}", view.name),
            inspect_body(view, *tui_count, *cursor, inner_w, theme),
        ),
        Panel::Settings {
            home,
            log_path,
            default_port,
        } => (
            "系统设置".to_string(),
            settings_body(home, log_path, *default_port, inner_w, theme),
        ),
        Panel::Help => ("快捷键".to_string(), help_body(inner_w, theme)),
    };

    render_modal_frame(frame, area, &title, max_w, body, theme);
}

fn add_daemon_body(
    url_editor: &ride_tui_widgets::editor::Editor,
    secret: &str,
    focus_secret: bool,
    error: Option<&str>,
    w: usize,
    theme: &SurfaceTheme,
) -> Vec<Line<'static>> {
    let mut lines = huh_input_lines(
        "地址 URL",
        &url_editor.input,
        Some(url_editor.cursor_byte()),
        !focus_secret,
        "https://host:17433",
        w,
        theme,
    );
    lines.push(styled_line_bg(Vec::new(), w, theme.modal_bg));
    let masked = "•".repeat(secret.chars().count());
    lines.extend(huh_input_lines(
        "密钥 / Token（可选）",
        &masked,
        Some(masked.len()),
        focus_secret,
        "留空将复用已有凭证",
        w,
        theme,
    ));
    lines.extend(error_lines(error, w, theme));
    lines.push(styled_line_bg(Vec::new(), w, theme.modal_bg));
    lines.push(modal_buttons_line(
        &[
            ("↵ 保存连接", true),
            ("Tab 切字段", false),
            ("Esc 取消", false),
        ],
        w,
        theme,
    ));
    lines
}

fn single_input_body(
    label: &str,
    editor: &ride_tui_widgets::editor::Editor,
    placeholder: &str,
    error: Option<&str>,
    submit_label: &str,
    w: usize,
    theme: &SurfaceTheme,
) -> Vec<Line<'static>> {
    let mut lines = huh_input_lines(
        label,
        &editor.input,
        Some(editor.cursor_byte()),
        true,
        placeholder,
        w,
        theme,
    );
    lines.extend(error_lines(error, w, theme));
    lines.push(styled_line_bg(Vec::new(), w, theme.modal_bg));
    lines.push(modal_buttons_line(
        &[(submit_label, true), ("Esc 取消", false)],
        w,
        theme,
    ));
    lines
}

fn auth_secret_body(
    url: &str,
    secret: &str,
    error: Option<&str>,
    w: usize,
    theme: &SurfaceTheme,
) -> Vec<Line<'static>> {
    let masked = "•".repeat(secret.chars().count());
    let mut lines = vec![styled_line_bg(
        vec![Span::styled(
            fit_ellipsis(url, w),
            Style::new().fg(theme.fg_muted).bg(theme.modal_bg),
        )],
        w,
        theme.modal_bg,
    )];
    lines.push(styled_line_bg(Vec::new(), w, theme.modal_bg));
    lines.extend(huh_input_lines(
        "密钥 / Token",
        &masked,
        Some(masked.len()),
        true,
        "输入 Token 或 RIDE_SECRET",
        w,
        theme,
    ));
    lines.extend(error_lines(error, w, theme));
    lines.push(styled_line_bg(Vec::new(), w, theme.modal_bg));
    lines.push(modal_buttons_line(
        &[("↵ 认证", true), ("Esc 取消", false)],
        w,
        theme,
    ));
    lines
}

fn remove_body(
    essential: bool,
    choice: usize,
    w: usize,
    theme: &SurfaceTheme,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if essential {
        lines.extend(error_lines(Some("核心组件，卸载将中断系统能力"), w, theme));
        lines.push(styled_line_bg(Vec::new(), w, theme.modal_bg));
    }
    for (idx, label) in ["取消", "仅卸载（保留数据）", "卸载并清除全部数据"]
        .iter()
        .enumerate()
    {
        let accent = if idx == 2 {
            theme.status_err
        } else {
            theme.accent
        };
        lines.push(choice_line(
            idx == choice,
            "",
            label,
            None,
            accent,
            w,
            theme,
        ));
    }
    lines.push(styled_line_bg(Vec::new(), w, theme.modal_bg));
    lines.push(modal_buttons_line(
        &[("↵ 确认", true), ("Esc 取消", false)],
        w,
        theme,
    ));
    lines
}

fn approve_body(
    pending: &[(String, DangerousPermission)],
    checked: &[bool],
    cursor: usize,
    download_info: Option<(u64, u64)>,
    error: Option<&str>,
    w: usize,
    theme: &SurfaceTheme,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some((missing, total)) = download_info {
        let info = format!(
            "待下载 {} KB / 共 {} KB（已命中缓存层自动跳过）",
            missing.div_ceil(1024),
            total.div_ceil(1024)
        );
        lines.push(styled_line_bg(
            vec![Span::styled(
                fit_ellipsis(&info, w),
                Style::new().fg(theme.fg_muted).bg(theme.modal_bg),
            )],
            w,
            theme.modal_bg,
        ));
        lines.push(styled_line_bg(Vec::new(), w, theme.modal_bg));
    }
    for (i, (module, perm)) in pending.iter().enumerate() {
        let marker = if checked[i] { "[✓]" } else { "[ ]" };
        let color = if checked[i] {
            theme.accent
        } else {
            theme.status_warn
        };
        let label = format!("{module} · {}", permission_name(*perm));
        lines.push(choice_line(
            i == cursor,
            marker,
            &label,
            Some(describe_permission_zh(*perm)),
            color,
            w,
            theme,
        ));
    }
    lines.extend(error_lines(error, w, theme));
    lines.push(styled_line_bg(Vec::new(), w, theme.modal_bg));
    lines.push(modal_buttons_line(
        &[
            ("↵ 批准所选", true),
            ("Space 切换", false),
            ("a 全选", false),
        ],
        w,
        theme,
    ));
    lines
}

fn format_perm_list(perms: &[DangerousPermission]) -> String {
    perms
        .iter()
        .map(|p| permission_name(*p))
        .collect::<Vec<_>>()
        .join(",")
}

fn inspect_body(
    view: &BundleView,
    tui_count: usize,
    cursor: usize,
    w: usize,
    theme: &SurfaceTheme,
) -> Vec<Line<'static>> {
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

    let mut lines = Vec::new();
    for (k, v, color) in [
        ("版本", view.version.as_str(), theme.fg_primary),
        (
            "状态",
            status,
            if !view.pending_modules.is_empty() {
                theme.status_warn
            } else if view.enabled {
                theme.status_ok
            } else {
                theme.status_warn
            },
        ),
        ("来源", source.as_str(), theme.fg_primary),
        (
            "视图",
            &format!("{tui_count} 个 TUI 视图"),
            theme.fg_primary,
        ),
        (
            "安装",
            if view.installed_at.is_empty() {
                "-"
            } else {
                view.installed_at.as_str()
            },
            theme.fg_muted,
        ),
    ] {
        lines.push(kv_line(k, v, color, w, theme));
    }
    if !view.module_views.is_empty() {
        lines.push(styled_line_bg(Vec::new(), w, theme.modal_bg));
        for (i, mod_view) in view.module_views.iter().enumerate() {
            let (badge, color) = if !mod_view.pending.is_empty() {
                ("[待审]", theme.status_warn)
            } else if mod_view.enabled {
                ("[启用]", theme.status_ok)
            } else {
                ("[停用]", theme.fg_muted)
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
            lines.push(choice_line(
                i == cursor,
                badge,
                &mod_view.name,
                note.as_deref(),
                color,
                w,
                theme,
            ));
        }
    }
    if let Some(err) = &view.last_error {
        lines.extend(error_lines(Some(err), w, theme));
    }
    lines.push(styled_line_bg(Vec::new(), w, theme.modal_bg));
    lines.push(modal_buttons_line(
        &[("Space/↵ 启停或审批", true), ("Esc 关闭", false)],
        w,
        theme,
    ));
    lines
}

fn settings_body(
    home: &str,
    log_path: &str,
    port: u16,
    w: usize,
    theme: &SurfaceTheme,
) -> Vec<Line<'static>> {
    vec![
        kv_line("Ride 目录", home, theme.fg_primary, w, theme),
        kv_line("TUI 日志", log_path, theme.fg_primary, w, theme),
        kv_line("默认端口", &port.to_string(), theme.fg_muted, w, theme),
        styled_line_bg(Vec::new(), w, theme.modal_bg),
        modal_buttons_line(&[("Esc / ↵ 关闭", false)], w, theme),
    ]
}

fn help_body(w: usize, theme: &SurfaceTheme) -> Vec<Line<'static>> {
    let rows = [
        ("↑↓ / j k", "移动焦点"),
        ("←→ / Tab", "切换动作 / 焦点区"),
        ("↵", "打开详情 / 进入工作区"),
        ("w", "一键进入工作区"),
        ("a / e / t / x", "添加 / 地址 / 鉴权 / 遗忘"),
        ("i / Space / p", "安装 / 启停 / 权限审批"),
        ("u / v / /", "升级 / 档案 / 过滤"),
        ("r / s / q", "刷新探测 / 设置 / 退出"),
    ];
    let mut lines: Vec<Line<'static>> = rows
        .iter()
        .map(|(k, desc)| {
            styled_line_bg(
                vec![
                    Span::styled(
                        display_pad(k, 16),
                        Style::new().fg(theme.accent).bg(theme.modal_bg).bold(),
                    ),
                    Span::styled(*desc, Style::new().fg(theme.fg_primary).bg(theme.modal_bg)),
                ],
                w,
                theme.modal_bg,
            )
        })
        .collect();
    lines.push(styled_line_bg(Vec::new(), w, theme.modal_bg));
    lines.push(modal_buttons_line(&[("Esc / ? 关闭", false)], w, theme));
    lines
}

fn kv_line(
    key: &str,
    value: &str,
    val_color: Color,
    w: usize,
    theme: &SurfaceTheme,
) -> Line<'static> {
    styled_line_bg(
        vec![
            Span::styled(
                display_pad(key, 10),
                Style::new().fg(theme.fg_muted).bg(theme.modal_bg),
            ),
            Span::styled(
                fit_ellipsis(value, w.saturating_sub(10)),
                Style::new().fg(val_color).bg(theme.modal_bg),
            ),
        ],
        w,
        theme.modal_bg,
    )
}
