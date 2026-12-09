//! Centered `Clear` + `BorderType::Plain` modal rendering for Layer 1 [`super::DaemonScreen`].

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_kernel::DangerousPermission;
use ride_kernel::bundle::{BundleSource, BundleView, permission_name};
use ride_tui_widgets::text::wrap_chunks;
use ride_tui_widgets::theme::{BG, CODE_FG, ERROR_FG, MUTED_FG, RIDE_ORANGE, TOOL_WARN_FG};

use super::daemon_forms::Panel;
use super::kit::modal::{
    choice_line, error_lines, huh_input_lines, modal_buttons_line, render_modal_frame, warn_line,
};
use super::kit::{PRIMARY_FG, display_pad, fit_ellipsis, styled_line};

fn describe_permission_zh(perm: DangerousPermission) -> &'static str {
    match perm {
        DangerousPermission::HostFs => "读写宿主机 (/host)",
        DangerousPermission::HostExec => "执行宿主机命令",
        DangerousPermission::HostEnv => "读取环境变量",
        DangerousPermission::HostNet => "访问外部网络",
    }
}

pub(super) fn render_modal(panel: &Panel, frame: &mut Frame, area: Rect) {
    let max_w: u16 = match panel {
        Panel::Help => 72,
        Panel::BundleInspect { .. } => 74,
        _ => 66,
    };
    let modal_w = area
        .width
        .saturating_sub(4)
        .clamp(12, max_w)
        .min(area.width);
    let inner_w = modal_w.saturating_sub(4).max(1) as usize;

    let (title, body) = match panel {
        Panel::AddDaemon {
            url_editor,
            secret,
            focus_secret,
            error,
        } => (
            "添加守护进程".to_string(),
            add_daemon_body(url_editor, secret, *focus_secret, error.as_deref(), inner_w),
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
            ),
        ),
        Panel::AuthSecret { url, secret, error } => (
            "节点鉴权".to_string(),
            auth_secret_body(url, secret, error.as_deref(), inner_w),
        ),
        Panel::Install { editor, error } => (
            "安装扩展包".to_string(),
            single_input_body(
                "来源（.zip / owner/repo / URL）",
                editor,
                "~/Downloads/bundle.zip",
                error.as_deref(),
                "↵ 安装",
                inner_w,
            ),
        ),
        Panel::Approve {
            bundle,
            version,
            pending,
            checked,
            cursor,
            error,
        } => (
            format!("权限审批 · {bundle} v{version}"),
            approve_body(pending, checked, *cursor, error.as_deref(), inner_w),
        ),
        Panel::ConfirmDisable { bundle, confirm } => (
            format!("确认停用 {bundle}"),
            vec![
                warn_line("核心平台组件，停用后将中止其服务", inner_w),
                styled_line(Vec::new(), inner_w),
                modal_buttons_line(&[("停用", *confirm), ("取消", !*confirm)], inner_w),
            ],
        ),
        Panel::ConfirmRemove {
            bundle,
            essential,
            choice,
        } => (
            format!("卸载 · {bundle}"),
            remove_body(*essential, *choice, inner_w),
        ),
        Panel::BundleInspect { view, tui_count } => (
            format!("扩展包档案 · {}", view.name),
            inspect_body(view, *tui_count, inner_w),
        ),
        Panel::Settings {
            home,
            log_path,
            default_port,
        } => (
            "系统设置".to_string(),
            settings_body(home, log_path, *default_port, inner_w),
        ),
        Panel::Help => ("快捷键".to_string(), help_body(inner_w)),
    };

    render_modal_frame(frame, area, &title, max_w, body);
}

fn add_daemon_body(
    url_editor: &ride_tui_widgets::editor::Editor,
    secret: &str,
    focus_secret: bool,
    error: Option<&str>,
    w: usize,
) -> Vec<Line<'static>> {
    let mut lines = huh_input_lines(
        "地址 URL",
        &url_editor.input,
        Some(url_editor.cursor_byte()),
        !focus_secret,
        "https://host:17433",
        w,
    );
    lines.push(styled_line(Vec::new(), w));
    let masked = "•".repeat(secret.chars().count());
    lines.extend(huh_input_lines(
        "密钥 / Token（可选）",
        &masked,
        Some(masked.len()),
        focus_secret,
        "留空将复用已有凭证",
        w,
    ));
    lines.extend(error_lines(error, w));
    lines.push(styled_line(Vec::new(), w));
    lines.push(modal_buttons_line(
        &[
            ("↵ 保存连接", true),
            ("Tab 切字段", false),
            ("Esc 取消", false),
        ],
        w,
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
) -> Vec<Line<'static>> {
    let mut lines = huh_input_lines(
        label,
        &editor.input,
        Some(editor.cursor_byte()),
        true,
        placeholder,
        w,
    );
    lines.extend(error_lines(error, w));
    lines.push(styled_line(Vec::new(), w));
    lines.push(modal_buttons_line(
        &[(submit_label, true), ("Esc 取消", false)],
        w,
    ));
    lines
}

fn auth_secret_body(url: &str, secret: &str, error: Option<&str>, w: usize) -> Vec<Line<'static>> {
    let masked = "•".repeat(secret.chars().count());
    let mut lines = vec![styled_line(
        vec![Span::styled(
            fit_ellipsis(url, w),
            Style::new().fg(MUTED_FG).bg(BG),
        )],
        w,
    )];
    lines.push(styled_line(Vec::new(), w));
    lines.extend(huh_input_lines(
        "密钥 / Token",
        &masked,
        Some(masked.len()),
        true,
        "输入 Token 或 RIDE_SECRET",
        w,
    ));
    lines.extend(error_lines(error, w));
    lines.push(styled_line(Vec::new(), w));
    lines.push(modal_buttons_line(
        &[("↵ 认证", true), ("Esc 取消", false)],
        w,
    ));
    lines
}

fn remove_body(essential: bool, choice: usize, w: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if essential {
        lines.extend(error_lines(Some("核心组件，卸载将中断系统能力"), w));
        lines.push(styled_line(Vec::new(), w));
    }
    for (idx, label) in ["取消", "仅卸载（保留数据）", "卸载并清除全部数据"]
        .iter()
        .enumerate()
    {
        let accent = if idx == 2 { ERROR_FG } else { RIDE_ORANGE };
        lines.push(choice_line(idx == choice, "", label, None, accent, w));
    }
    lines.push(styled_line(Vec::new(), w));
    lines.push(modal_buttons_line(
        &[("↵ 确认", true), ("Esc 取消", false)],
        w,
    ));
    lines
}

fn approve_body(
    pending: &[DangerousPermission],
    checked: &[bool],
    cursor: usize,
    error: Option<&str>,
    w: usize,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (i, perm) in pending.iter().enumerate() {
        let marker = if checked[i] { "[✓]" } else { "[ ]" };
        let color = if checked[i] {
            RIDE_ORANGE
        } else {
            TOOL_WARN_FG
        };
        lines.push(choice_line(
            i == cursor,
            marker,
            permission_name(*perm),
            Some(describe_permission_zh(*perm)),
            color,
            w,
        ));
    }
    lines.extend(error_lines(error, w));
    lines.push(styled_line(Vec::new(), w));
    lines.push(modal_buttons_line(
        &[
            ("↵ 批准启用", true),
            ("Space 切换", false),
            ("a 全选", false),
        ],
        w,
    ));
    lines
}

fn inspect_body(view: &BundleView, tui_count: usize, w: usize) -> Vec<Line<'static>> {
    let status = if !view.pending.is_empty() {
        "待审批"
    } else if view.enabled {
        "已启用"
    } else {
        "已停用"
    };
    let source = match &view.source {
        BundleSource::Binary if view.essential => "内置核心".to_string(),
        BundleSource::Binary => "本地安装".to_string(),
        BundleSource::Remote {
            spec, tag, sha256, ..
        } => {
            let ver = tag.as_deref().unwrap_or("-");
            let hash = if sha256.len() >= 12 {
                &sha256[..12]
            } else {
                sha256
            };
            format!("{spec} ({ver}) · #{hash}")
        }
    };
    let mods = if view.modules.is_empty() {
        "-".to_string()
    } else {
        view.modules.join(", ")
    };
    let approved: Vec<&str> = view.approved.iter().map(|p| permission_name(*p)).collect();
    let pending: Vec<&str> = view.pending.iter().map(|p| permission_name(*p)).collect();

    let mut lines = Vec::new();
    for (k, v, color) in [
        ("版本", view.version.as_str(), PRIMARY_FG),
        (
            "状态",
            status,
            if view.enabled { CODE_FG } else { TOOL_WARN_FG },
        ),
        ("来源", source.as_str(), PRIMARY_FG),
        ("视图", &format!("{tui_count} 个 TUI 视图"), PRIMARY_FG),
        (
            "安装",
            if view.installed_at.is_empty() {
                "-"
            } else {
                view.installed_at.as_str()
            },
            MUTED_FG,
        ),
    ] {
        lines.push(kv_line(k, v, color, w));
    }
    for chunk in wrap_chunks(&format!("模块  {mods}"), w) {
        lines.push(styled_line(
            vec![Span::styled(chunk, Style::new().fg(PRIMARY_FG).bg(BG))],
            w,
        ));
    }
    if !approved.is_empty() {
        lines.push(kv_line("已批", &approved.join(", "), CODE_FG, w));
    }
    if !pending.is_empty() {
        lines.push(kv_line("待审", &pending.join(", "), TOOL_WARN_FG, w));
    }
    if let Some(err) = &view.last_error {
        lines.extend(error_lines(Some(err), w));
    }
    lines.push(styled_line(Vec::new(), w));
    lines.push(modal_buttons_line(&[("Esc / ↵ 关闭", false)], w));
    lines
}

fn settings_body(home: &str, log_path: &str, port: u16, w: usize) -> Vec<Line<'static>> {
    vec![
        kv_line("Ride 目录", home, PRIMARY_FG, w),
        kv_line("TUI 日志", log_path, PRIMARY_FG, w),
        kv_line("默认端口", &port.to_string(), MUTED_FG, w),
        styled_line(Vec::new(), w),
        modal_buttons_line(&[("Esc / ↵ 关闭", false)], w),
    ]
}

fn help_body(w: usize) -> Vec<Line<'static>> {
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
            styled_line(
                vec![
                    Span::styled(
                        display_pad(k, 16),
                        Style::new().fg(RIDE_ORANGE).bg(BG).bold(),
                    ),
                    Span::styled(*desc, Style::new().fg(PRIMARY_FG).bg(BG)),
                ],
                w,
            )
        })
        .collect();
    lines.push(styled_line(Vec::new(), w));
    lines.push(modal_buttons_line(&[("Esc / ? 关闭", false)], w));
    lines
}

fn kv_line(key: &str, value: &str, val_color: ratatui::style::Color, w: usize) -> Line<'static> {
    styled_line(
        vec![
            Span::styled(display_pad(key, 10), Style::new().fg(MUTED_FG).bg(BG)),
            Span::styled(
                fit_ellipsis(value, w.saturating_sub(10)),
                Style::new().fg(val_color).bg(BG),
            ),
        ],
        w,
    )
}
