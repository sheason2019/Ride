//! Rendering helpers for Layer 1 inline sub-panels ([`super::daemon_forms::Panel`]).

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ride_kernel::DangerousPermission;
use ride_kernel::bundle::permission_name;
use ride_tui_widgets::editor::Editor;
use ride_tui_widgets::text::{clip_display_width, truncate_to_display_width};
use ride_tui_widgets::theme::{BG, ERROR_FG, MUTED_FG, RIDE_ORANGE, TOOL_WARN_FG};
use unicode_width::UnicodeWidthStr;

use super::daemon_forms::Panel;

const PRIMARY_FG: Color = Color::Reset;

fn describe_permission_zh(perm: DangerousPermission) -> &'static str {
    match perm {
        DangerousPermission::HostFs => "读写宿主机文件系统（/host 真实根目录）",
        DangerousPermission::HostExec => "运行宿主机进程（bash、stdio）",
        DangerousPermission::HostEnv => "读取宿主机环境变量",
        DangerousPermission::HostNet => "访问网络",
    }
}

pub fn render_panel(panel: &Panel, width: usize) -> Vec<Line<'static>> {
    let w = width.max(1);
    let accent = Style::new().fg(RIDE_ORANGE).bg(BG).bold();
    let warn = Style::new().fg(TOOL_WARN_FG).bg(BG);
    let err_style = Style::new().fg(ERROR_FG).bg(BG);
    let text = Style::new().fg(PRIMARY_FG).bg(BG);
    let muted = Style::new().fg(MUTED_FG).bg(BG);

    let rule = |title: &str| {
        let head = clip_display_width(&format!("─ {title} "), w);
        let fill = "─".repeat(w.saturating_sub(head.width()));
        Line::from(Span::styled(format!("{head}{fill}"), accent))
    };

    match panel {
        Panel::AddDaemon {
            url_editor,
            secret,
            focus_secret,
            error,
        } => render_add_daemon_panel(
            &rule("添加远程 Daemon"),
            url_editor,
            secret,
            *focus_secret,
            error.as_deref(),
            w,
        ),
        Panel::ConnectUrl { editor, error } => {
            let mut val = editor.input.clone();
            val.insert(editor.cursor_byte(), '▏');
            render_text_panel(
                &rule("Daemon 接口 URL"),
                error.as_deref(),
                &format!(" URL：{val}"),
                " Enter 连接 · Ctrl+U 清空 · Esc 取消",
                w,
            )
        }
        Panel::AuthSecret { url, secret, error } => {
            let masked = "•".repeat(secret.chars().count());
            render_text_panel(
                &rule(&format!("认证：{url}")),
                error.as_deref(),
                &format!(" 密钥/Token：{masked}▏"),
                " Enter 认证 · Ctrl+U 清空 · Esc 取消",
                w,
            )
        }
        Panel::Settings {
            home,
            log_path,
            default_port,
        } => vec![
            rule("设置"),
            Line::from(Span::styled(
                truncate_to_display_width(&format!(" Ride 目录：{home}"), w),
                text,
            )),
            Line::from(Span::styled(
                truncate_to_display_width(&format!(" TUI 日志：{log_path}"), w),
                text,
            )),
            Line::from(Span::styled(
                truncate_to_display_width(
                    &format!(" 本机端口：{default_port}（与 GUI 共享 gui-daemons）"),
                    w,
                ),
                muted,
            )),
            Line::from(Span::styled(
                truncate_to_display_width(" Esc / Enter 关闭", w),
                muted,
            )),
        ],
        Panel::Install { editor, error } => {
            let mut val = editor.input.clone();
            val.insert(editor.cursor_byte(), '▏');
            render_text_panel(
                &rule("安装 Bundle"),
                error.as_deref(),
                &format!(" 来源：{val}"),
                " Enter 安装（.zip 路径、owner/repo 或 URL）· Esc 取消",
                w,
            )
        }
        Panel::Approve {
            bundle,
            version,
            pending,
            checked,
            cursor,
            error,
        } => render_approve_panel(
            &rule(&format!("审批 {bundle} v{version}")),
            pending,
            checked,
            *cursor,
            error.as_deref(),
            w,
        ),
        Panel::ConfirmDisable { bundle, confirm } => {
            let mut out = vec![rule(&format!("确认停用 {bundle}？"))];
            out.push(Line::from(Span::styled(
                truncate_to_display_width(" 这是核心平台 Bundle，停用后其服务将停止。", w),
                warn,
            )));
            let label = if *confirm {
                " [取消]  > 停用 <"
            } else {
                " > 取消 <  [停用]"
            };
            out.push(Line::from(Span::styled(
                truncate_to_display_width(label, w),
                text,
            )));
            out
        }
        Panel::ConfirmRemove {
            bundle,
            essential,
            choice,
        } => {
            let mut out = vec![rule(&format!("卸载 {bundle}"))];
            if *essential {
                out.push(Line::from(Span::styled(
                    truncate_to_display_width(" 核心 Bundle：卸载后将停止核心能力。", w),
                    err_style,
                )));
            }
            for (idx, label) in ["取消", "卸载（保留数据）", "卸载并清除数据"]
                .iter()
                .enumerate()
            {
                let prefix = if idx == *choice { "› " } else { "  " };
                let style = if idx == *choice { accent } else { muted };
                out.push(Line::from(Span::styled(
                    truncate_to_display_width(&format!("{prefix}{label}"), w),
                    style,
                )));
            }
            out
        }
    }
}

fn render_add_daemon_panel(
    header: &Line<'static>,
    url_editor: &Editor,
    secret: &str,
    focus_secret: bool,
    error: Option<&str>,
    w: usize,
) -> Vec<Line<'static>> {
    let mut url_val = url_editor.input.clone();
    if !focus_secret {
        url_val.insert(url_editor.cursor_byte(), '▏');
    }
    let masked = "•".repeat(secret.chars().count());
    let sec_val = if focus_secret {
        format!("{masked}▏")
    } else {
        masked
    };
    let active = Style::new().fg(PRIMARY_FG).bg(BG);
    let muted = Style::new().fg(MUTED_FG).bg(BG);
    let mut out = vec![header.clone()];
    if let Some(msg) = error {
        out.push(Line::from(Span::styled(
            truncate_to_display_width(&format!(" {msg}"), w),
            Style::new().fg(ERROR_FG).bg(BG),
        )));
    }
    out.push(Line::from(Span::styled(
        truncate_to_display_width(
            &format!("{}URL： {url_val}", if !focus_secret { "› " } else { "  " }),
            w,
        ),
        if !focus_secret { active } else { muted },
    )));
    out.push(Line::from(Span::styled(
        truncate_to_display_width(
            &format!(
                "{}密钥：{sec_val}（可选）",
                if focus_secret { "› " } else { "  " }
            ),
            w,
        ),
        if focus_secret { active } else { muted },
    )));
    out.push(Line::from(Span::styled(
        truncate_to_display_width(" Tab 切换输入框 · Enter 添加并查看 · Esc 取消", w),
        muted,
    )));
    out
}

fn render_text_panel(
    header: &Line<'static>,
    error: Option<&str>,
    field: &str,
    hint: &str,
    w: usize,
) -> Vec<Line<'static>> {
    let mut out = vec![header.clone()];
    if let Some(msg) = error {
        out.push(Line::from(Span::styled(
            truncate_to_display_width(&format!(" {msg}"), w),
            Style::new().fg(ERROR_FG).bg(BG),
        )));
    }
    out.push(Line::from(Span::styled(
        truncate_to_display_width(field, w),
        Style::new().fg(PRIMARY_FG).bg(BG),
    )));
    out.push(Line::from(Span::styled(
        truncate_to_display_width(hint, w),
        Style::new().fg(MUTED_FG).bg(BG),
    )));
    out
}

fn render_approve_panel(
    header: &Line<'static>,
    pending: &[DangerousPermission],
    checked: &[bool],
    cursor: usize,
    error: Option<&str>,
    w: usize,
) -> Vec<Line<'static>> {
    let accent = Style::new().fg(RIDE_ORANGE).bg(BG).bold();
    let warn = Style::new().fg(TOOL_WARN_FG).bg(BG);
    let text = Style::new().fg(PRIMARY_FG).bg(BG);
    let muted = Style::new().fg(MUTED_FG).bg(BG);
    let mut out = vec![header.clone()];
    for (i, perm) in pending.iter().enumerate() {
        let mark = if i == cursor { "› " } else { "  " };
        let box_str = if checked[i] { "[x]" } else { "[ ]" };
        let perm_col = format!("{box_str} {} ", permission_name(*perm));
        let desc_budget = w.saturating_sub(mark.width() + perm_col.width());
        let desc = clip_display_width(describe_permission_zh(*perm), desc_budget);
        out.push(Line::from(vec![
            Span::styled(mark, accent),
            Span::styled(perm_col, if i == cursor { text } else { warn }),
            Span::styled(desc, muted),
        ]));
    }
    if let Some(msg) = error {
        out.push(Line::from(Span::styled(
            truncate_to_display_width(&format!(" {msg}"), w),
            Style::new().fg(ERROR_FG).bg(BG),
        )));
    }
    out.push(Line::from(Span::styled(
        truncate_to_display_width(" Space 勾选 · Enter 审批并启用 · Esc 取消", w),
        muted,
    )));
    out
}
