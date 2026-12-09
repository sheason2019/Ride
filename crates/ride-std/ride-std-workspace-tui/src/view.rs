//! `TuiView` implementation for `ride-std-workspace-tui` (`/workspace`).

use std::cell::Cell;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ride_tui_sdk::host_api;
use ride_tui_sdk::types::{KeyEvent, LogLevel, RouteMode, TuiEvent};
use ride_tui_sdk::view::{RenderContext, TuiView};
use ride_tui_widgets::editor::Editor;
use ride_tui_widgets::glass_list::{GlassList, GlassRow};
use ride_tui_widgets::text::{blank_line_bg, clip_display_width};
use ride_tui_widgets::theme::WidgetTheme;
use serde_json::{Value, json};
use unicode_width::UnicodeWidthStr;

use crate::model::{
    CHAT_ROUTE, CLIENT_BUNDLE, CLIENT_MODULE, DISPATCH_MODULE, MachineEntry, MachinesReply,
    TOPIC_ACTIVE_AGENT, TOPIC_PENDING_MODEL, WorkspaceAgent, WorkspaceSnapshot, translate_state,
};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum PanelMode {
    #[default]
    Browse,
    Creating,
    DeleteConfirm {
        id: String,
        name: String,
        confirm_yes: bool,
    },
}

#[derive(Default)]
pub struct WorkspaceView {
    mode: RouteMode,
    theme: WidgetTheme,
    stream_sub: Option<u64>,
    agents: Vec<WorkspaceAgent>,
    machines: Vec<MachineEntry>,
    active_agent_id: Option<String>,
    pending_model: Option<String>,
    selected: usize,
    top: Cell<usize>,
    panel: PanelMode,
    name_editor: Editor,
}

impl TuiView for WorkspaceView {
    fn handle_event(&mut self, event: TuiEvent) -> Result<bool, String> {
        match event {
            TuiEvent::Mount { mode, theme, .. } => {
                self.mode = mode;
                self.theme = WidgetTheme::from_palette(&theme);
                if self.stream_sub.is_none()
                    && let Ok(id) = host_api::stream_open(
                        CLIENT_BUNDLE,
                        CLIENT_MODULE,
                        "ride-std::client::stream",
                        None,
                    )
                {
                    self.stream_sub = Some(id);
                }
                self.refresh();
                Ok(true)
            }
            TuiEvent::Activate(_) => {
                self.refresh();
                Ok(true)
            }
            TuiEvent::ThemeChanged(theme) => {
                self.theme = WidgetTheme::from_palette(&theme);
                Ok(true)
            }
            TuiEvent::TopicChanged {
                topic,
                payload_json,
            } => {
                if topic == TOPIC_ACTIVE_AGENT {
                    self.active_agent_id = parse_opt_string(&payload_json);
                    return Ok(true);
                }
                if topic == TOPIC_PENDING_MODEL {
                    self.pending_model = parse_opt_string(&payload_json);
                    return Ok(true);
                }
                Ok(false)
            }
            TuiEvent::StreamData {
                sub_id,
                payload_json,
            } => {
                if Some(sub_id) == self.stream_sub {
                    return Ok(self.apply_stream(&payload_json));
                }
                Ok(false)
            }
            TuiEvent::Key(key) => Ok(self.on_key(&key)),
            TuiEvent::Paste(text) => {
                if self.panel == PanelMode::Creating && !text.is_empty() {
                    self.name_editor.insert(&text);
                    return Ok(true);
                }
                Ok(false)
            }
            TuiEvent::Resize(_) => Ok(true),
            TuiEvent::Deactivate | TuiEvent::Mouse(_) | TuiEvent::Tick(_) => Ok(false),
        }
    }

    fn render(&mut self, frame: &mut Frame, ctx: &mut RenderContext) -> Result<(), String> {
        ctx.capturing_text_input = self.panel == PanelMode::Creating;
        let area = frame.area();
        if area.width < 20 || area.height < 6 {
            return Ok(());
        }
        let bg = self.surface_bg();
        let sub_h = match &self.panel {
            PanelMode::Browse => 0,
            PanelMode::Creating | PanelMode::DeleteConfirm { .. } => 2,
        };
        let chunks = Layout::vertical([
            Constraint::Min(4),
            Constraint::Length(sub_h),
            Constraint::Length(1),
        ])
        .split(area);

        let buf = frame.buffer_mut();
        self.render_sessions_list(buf, chunks[0]);
        let cursor = match &self.panel {
            PanelMode::Browse => None,
            PanelMode::Creating => Some(self.render_create_bar(buf, chunks[1])),
            PanelMode::DeleteConfirm {
                name, confirm_yes, ..
            } => {
                self.render_delete_confirm(buf, chunks[1], name, *confirm_yes);
                None
            }
        };
        self.render_machines_summary(buf, chunks[2], bg);
        if let Some(pos) = cursor {
            frame.set_cursor_position(pos);
        }
        Ok(())
    }
}

impl WorkspaceView {
    fn surface_bg(&self) -> Color {
        if self.mode == RouteMode::Modal {
            self.theme.surface_elevated
        } else {
            self.theme.bg
        }
    }

    fn top_level_agents(&self) -> Vec<&WorkspaceAgent> {
        self.agents
            .iter()
            .filter(|a| a.parent_id.is_none())
            .collect()
    }

    fn row_count(&self) -> usize {
        self.top_level_agents().len() + 1
    }

    fn refresh(&mut self) {
        if let Ok(snap) = host_api::rpc_call_json::<_, WorkspaceSnapshot>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
            "kernel::module_rpc",
            &json!({ "op": "snapshot" }),
        ) {
            self.agents = snap.agents;
            self.active_agent_id = snap.selected;
        }
        if let Ok(Some(topic_id)) = host_api::topic_get_json::<Option<String>>(TOPIC_ACTIVE_AGENT) {
            self.active_agent_id = topic_id.filter(|s| !s.is_empty());
        }
        if let Ok(Some(pending)) = host_api::topic_get_json::<Option<String>>(TOPIC_PENDING_MODEL) {
            self.pending_model = pending.filter(|s| !s.is_empty());
        }
        if let Ok((status, body)) =
            host_api::ext_http(CLIENT_BUNDLE, DISPATCH_MODULE, "GET", "/machines", &[], &[])
            && (200..300).contains(&status)
            && let Ok(reply) = serde_json::from_slice::<MachinesReply>(&body)
        {
            self.machines = reply.machines;
        }
        self.clamp_selection();
    }

    fn apply_stream(&mut self, payload_json: &str) -> bool {
        let Ok(val) = serde_json::from_str::<Value>(payload_json) else {
            return false;
        };
        if val.get("type").and_then(Value::as_str) == Some("agents")
            && let Some(data) = val.get("data")
            && let Ok(agents) = serde_json::from_value::<Vec<WorkspaceAgent>>(data.clone())
        {
            self.agents = agents;
            self.clamp_selection();
            return true;
        }
        false
    }

    fn clamp_selection(&mut self) {
        let count = self.row_count();
        if self.selected >= count {
            self.selected = count.saturating_sub(1);
        }
    }

    fn on_key(&mut self, key: &KeyEvent) -> bool {
        match self.panel.clone() {
            PanelMode::Creating => self.on_create_key(key),
            PanelMode::DeleteConfirm {
                id,
                name,
                confirm_yes,
            } => self.on_delete_confirm_key(key, &id, &name, confirm_yes),
            PanelMode::Browse => self.on_browse_key(key),
        }
    }

    fn on_browse_key(&mut self, key: &KeyEvent) -> bool {
        let count = self.row_count();
        match key.code.as_str() {
            "Up" | "k" => {
                self.selected = self.selected.saturating_sub(1);
                true
            }
            "Down" | "j" => {
                if self.selected + 1 < count {
                    self.selected += 1;
                }
                true
            }
            "Enter" => {
                self.activate_selected();
                true
            }
            "Right" => self.return_to_chat(),
            "Esc" => {
                if self.mode == RouteMode::Modal {
                    false
                } else {
                    let _ = host_api::navigate(CHAT_ROUTE, None);
                    true
                }
            }
            "n" => {
                self.panel = PanelMode::Creating;
                self.name_editor.clear();
                true
            }
            "d" | "Delete" => {
                self.prompt_delete_selected();
                true
            }
            "r" => {
                self.refresh();
                host_api::toast(LogLevel::Info, "工作区已刷新");
                true
            }
            _ => false,
        }
    }

    fn return_to_chat(&self) -> bool {
        match self.mode {
            RouteMode::Modal => {
                let _ = host_api::close_modal();
                true
            }
            RouteMode::Page | RouteMode::SplitPane => {
                let _ = host_api::navigate(CHAT_ROUTE, None);
                true
            }
        }
    }

    fn on_create_key(&mut self, key: &KeyEvent) -> bool {
        match key.code.as_str() {
            "Esc" => {
                self.panel = PanelMode::Browse;
                self.name_editor.clear();
                true
            }
            "Enter" => {
                let name = self.name_editor.input.trim().to_string();
                self.panel = PanelMode::Browse;
                self.name_editor.clear();
                self.create_and_open_agent(&name);
                true
            }
            "Backspace" if key.has_ctrl() || key.has_alt() => {
                self.name_editor.delete_word_left();
                true
            }
            "Backspace" if key.has_super() => {
                self.name_editor.delete_to_line_start();
                true
            }
            "Backspace" => {
                self.name_editor.backspace();
                true
            }
            "w" if key.has_ctrl() => {
                self.name_editor.delete_word_left();
                true
            }
            "u" if key.has_ctrl() => {
                self.name_editor.delete_to_line_start();
                true
            }
            "a" if key.has_ctrl() => {
                self.name_editor.move_line_start();
                true
            }
            "e" if key.has_ctrl() => {
                self.name_editor.move_line_end();
                true
            }
            "Home" => {
                self.name_editor.move_line_start();
                true
            }
            "End" => {
                self.name_editor.move_line_end();
                true
            }
            "Left" => {
                self.name_editor.move_left();
                true
            }
            "Right" => {
                self.name_editor.move_right();
                true
            }
            ch if !key.has_ctrl() && !key.has_alt() && ch.chars().count() == 1 => {
                self.name_editor.insert(ch);
                true
            }
            _ => false,
        }
    }

    fn on_delete_confirm_key(
        &mut self,
        key: &KeyEvent,
        id: &str,
        name: &str,
        confirm_yes: bool,
    ) -> bool {
        match key.code.as_str() {
            "Esc" | "n" | "N" => {
                self.panel = PanelMode::Browse;
                true
            }
            "y" | "Y" => {
                self.panel = PanelMode::Browse;
                self.execute_delete(id, name);
                true
            }
            "Left" | "Right" | "Up" | "Down" | "Tab" | "h" | "l" => {
                self.panel = PanelMode::DeleteConfirm {
                    id: id.to_string(),
                    name: name.to_string(),
                    confirm_yes: !confirm_yes,
                };
                true
            }
            "Enter" => {
                self.panel = PanelMode::Browse;
                if confirm_yes {
                    self.execute_delete(id, name);
                }
                true
            }
            _ => true,
        }
    }

    fn create_and_open_agent(&mut self, name: &str) {
        let model = self.pending_model.clone();
        match host_api::rpc_call_json::<_, WorkspaceAgent>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
            "kernel::module_rpc",
            &json!({ "op": "create_agent", "name": name, "model": model, "effort": null }),
        ) {
            Ok(agent) => {
                if self.pending_model.take().is_some() {
                    let _ = host_api::topic_set_json(TOPIC_PENDING_MODEL, &Value::Null);
                }
                let id = agent.id.clone();
                let label = if agent.name.is_empty() {
                    id.clone()
                } else {
                    agent.name
                };
                self.publish_and_finish(Some(id), &format!("已创建会话：{label}"));
            }
            Err(err) => host_api::toast(LogLevel::Error, &err),
        }
    }

    fn activate_selected(&mut self) {
        let top = self.top_level_agents();
        if self.selected >= top.len() {
            self.publish_and_finish(None, "已准备好开始新对话");
            return;
        }
        let agent = top[self.selected].clone();
        let label = if agent.name.is_empty() {
            agent.id.clone()
        } else {
            agent.name.clone()
        };
        self.publish_and_finish(Some(agent.id), &format!("当前会话：{label}"));
    }

    fn publish_and_finish(&mut self, agent_id: Option<String>, message: &str) {
        match &agent_id {
            Some(id) => {
                let _ = host_api::rpc_call_json::<_, Value>(
                    CLIENT_BUNDLE,
                    CLIENT_MODULE,
                    "kernel::module_rpc",
                    &json!({ "op": "select", "agent_id": id }),
                );
                let _ = host_api::topic_set_json(TOPIC_ACTIVE_AGENT, id);
            }
            None => {
                let _ = host_api::rpc_call_json::<_, Value>(
                    CLIENT_BUNDLE,
                    CLIENT_MODULE,
                    "kernel::module_rpc",
                    &json!({ "op": "unselect" }),
                );
                let _ = host_api::topic_set_json(TOPIC_ACTIVE_AGENT, &Value::Null);
            }
        }
        self.active_agent_id = agent_id;
        host_api::toast(LogLevel::Info, message);
        let _ = self.return_to_chat();
    }

    fn prompt_delete_selected(&mut self) {
        let top = self.top_level_agents();
        let Some(agent) = top.get(self.selected) else {
            return;
        };
        let label = if agent.name.is_empty() {
            agent.id.clone()
        } else {
            agent.name.clone()
        };
        self.panel = PanelMode::DeleteConfirm {
            id: agent.id.clone(),
            name: label,
            confirm_yes: false,
        };
    }

    fn execute_delete(&mut self, id: &str, name: &str) {
        if let Err(err) = host_api::rpc_call_json::<_, Value>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
            "kernel::module_rpc",
            &json!({ "op": "delete_agent", "id": id }),
        ) {
            host_api::toast(LogLevel::Error, &err);
            return;
        }
        if self.active_agent_id.as_deref() == Some(id) {
            self.active_agent_id = None;
            let _ = host_api::topic_set_json(TOPIC_ACTIVE_AGENT, &Value::Null);
        }
        host_api::toast(LogLevel::Info, &format!("已删除 {name}"));
        self.refresh();
    }

    fn render_sessions_list(&self, buf: &mut Buffer, area: Rect) {
        let bg = self.surface_bg();
        let top_agents = self.top_level_agents();
        let sub_count = self.agents.len().saturating_sub(top_agents.len());
        let mut rows: Vec<GlassRow> = Vec::with_capacity(top_agents.len() + 1);

        for agent in &top_agents {
            let is_active = self.active_agent_id.as_deref() == Some(agent.id.as_str());
            let name = if agent.name.is_empty() {
                &agent.id
            } else {
                &agent.name
            };
            let state_zh = translate_state(&agent.state_label);
            let right_text = if agent.time_label.is_empty() {
                state_zh.to_string()
            } else {
                format!("{state_zh} · {}", agent.time_label)
            };
            let name_fg = if agent.state_label == "failed" {
                self.theme.error
            } else if is_active {
                self.theme.accent
            } else {
                self.theme.fg
            };
            let right_fg = if agent.state_label == "failed" {
                self.theme.error
            } else if agent.state_label == "answering" || agent.state_label == "compacting" {
                self.theme.accent
            } else {
                self.theme.muted
            };

            let mut primary = vec![Span::styled(
                name.to_string(),
                Style::new().fg(name_fg).bg(bg),
            )];
            if is_active {
                primary.push(Span::styled(
                    " ●",
                    Style::new().fg(self.theme.accent).bg(bg),
                ));
            }
            if let Some(model) = agent.model.as_deref().filter(|m| !m.is_empty()) {
                primary.push(Span::styled(
                    format!("  {model}"),
                    Style::new().fg(self.theme.muted).bg(bg),
                ));
            }
            let mut row = GlassRow::new(primary).right(vec![Span::styled(
                right_text,
                Style::new().fg(right_fg).bg(bg),
            )]);
            if let Some(desc) = agent
                .description
                .as_deref()
                .filter(|d| !d.trim().is_empty())
            {
                row = row.description(desc.trim().to_string());
            }
            rows.push(row);
        }

        let new_desc = match &self.pending_model {
            Some(m) => format!("当前待选模型：{m}"),
            None => "以空草稿启动全新对话".to_string(),
        };
        rows.push(
            GlassRow::new(vec![Span::styled(
                "+ 新建对话",
                Style::new().fg(self.theme.accent).bg(bg),
            )])
            .right(vec![Span::styled(
                "新会话",
                Style::new().fg(self.theme.muted).bg(bg),
            )])
            .description(new_desc),
        );

        let title_right_text = if sub_count > 0 {
            format!("{} 个会话 · {sub_count} 个子任务", top_agents.len())
        } else {
            format!("{} 个会话", top_agents.len())
        };
        let keybar: &[(&str, &str)] = match self.panel {
            PanelMode::Browse => &[
                ("↵", "打开"),
                ("n", "新建"),
                ("d", "删除"),
                ("Esc/→", "返回"),
            ],
            PanelMode::Creating => &[("↵", "创建"), ("Esc", "取消")],
            PanelMode::DeleteConfirm { .. } => &[("←/→", "选择"), ("y", "确认"), ("n/Esc", "取消")],
        };

        let list = GlassList {
            title: Some("工作区 · 会话"),
            title_right: vec![Span::styled(
                title_right_text,
                Style::new().fg(self.theme.muted).bg(bg),
            )],
            rows: &rows,
            selected: self.selected,
            top: &self.top,
            empty: "暂无会话，按 n 新建。",
            keybar,
            theme: self.theme,
            surface_bg: bg,
        };
        list.render(buf, area);
    }

    fn render_create_bar(&self, buf: &mut Buffer, area: Rect) -> (u16, u16) {
        let bg = self.surface_bg();
        let w = area.width as usize;
        buf.set_stringn(
            area.x,
            area.y,
            "─".repeat(w),
            w,
            Style::new().fg(self.theme.border).bg(bg),
        );
        let prompt = "  新会话名称（留空自动命名）：";
        let line = Line::from(vec![
            Span::styled(prompt, Style::new().fg(self.theme.accent).bg(bg).bold()),
            Span::styled(
                self.name_editor.input.clone(),
                Style::new().fg(self.theme.fg).bg(bg),
            ),
        ]);
        let y = area.y + 1;
        buf.set_line(area.x, y, &blank_line_bg(w, bg), area.width);
        buf.set_line(area.x, y, &line, area.width);
        let pre = prompt.width() as u16;
        let off = self.name_editor.input[..self.name_editor.cursor_byte()].width() as u16;
        (
            (area.x + pre + off).min(area.x + area.width.saturating_sub(1)),
            y,
        )
    }

    fn render_delete_confirm(&self, buf: &mut Buffer, area: Rect, name: &str, confirm_yes: bool) {
        let bg = self.surface_bg();
        let w = area.width as usize;
        buf.set_stringn(
            area.x,
            area.y,
            "─".repeat(w),
            w,
            Style::new().fg(self.theme.border).bg(bg),
        );
        let cancel_st = if !confirm_yes {
            Style::new()
                .fg(self.theme.cta_fg)
                .bg(self.theme.cta_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(self.theme.muted).bg(bg)
        };
        let yes_st = if confirm_yes {
            Style::new()
                .fg(self.theme.cta_fg)
                .bg(self.theme.error)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(self.theme.error).bg(bg)
        };
        let line = Line::from(vec![
            Span::styled(
                format!("  确认删除会话「{name}」？ "),
                Style::new().fg(self.theme.warning).bg(bg).bold(),
            ),
            Span::styled(" 取消 ", cancel_st),
            Span::styled("  ", Style::new().bg(bg)),
            Span::styled(" 确认删除 ", yes_st),
        ]);
        buf.set_line(area.x, area.y + 1, &blank_line_bg(w, bg), area.width);
        buf.set_line(area.x, area.y + 1, &line, area.width);
    }

    fn render_machines_summary(&self, buf: &mut Buffer, area: Rect, bg: Color) {
        if area.height == 0 {
            return;
        }
        let w = area.width as usize;
        buf.set_line(area.x, area.y, &blank_line_bg(w, bg), area.width);
        let summary = if self.machines.is_empty() {
            "  执行节点：暂无远程节点".to_string()
        } else {
            let online = self
                .machines
                .iter()
                .filter(|m| m.online.unwrap_or(true))
                .count();
            let names: Vec<&str> = self
                .machines
                .iter()
                .filter_map(machine_display_label)
                .take(3)
                .collect();
            let suffix = if self.machines.len() > 3 { "…" } else { "" };
            if names.is_empty() {
                format!("  执行节点：{}/{} 在线", online, self.machines.len())
            } else {
                format!(
                    "  执行节点：{}/{} 在线（{}{suffix}）",
                    online,
                    self.machines.len(),
                    names.join(" · ")
                )
            }
        };
        let clipped = clip_display_width(&summary, w);
        buf.set_stringn(
            area.x,
            area.y,
            clipped,
            w,
            Style::new().fg(self.theme.muted).bg(bg),
        );
    }
}

fn machine_display_label(m: &MachineEntry) -> Option<&str> {
    let from_name = m.name.trim();
    if !from_name.is_empty() {
        return Some(from_name);
    }
    let from_host = m.host.trim();
    if !from_host.is_empty() {
        return Some(from_host);
    }
    let from_machine = m.machine.trim();
    if !from_machine.is_empty() {
        return Some(
            from_machine
                .split_once(':')
                .map_or(from_machine, |(uid, _)| uid),
        );
    }
    let from_id = m.id.trim();
    (!from_id.is_empty()).then_some(from_id)
}

fn parse_opt_string(payload_json: &str) -> Option<String> {
    serde_json::from_str::<Option<String>>(payload_json)
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_tui_sdk::types::ThemePalette;

    fn sample_view(light_mode: bool) -> WorkspaceView {
        let mut v = WorkspaceView {
            mode: RouteMode::Page,
            agents: vec![
                WorkspaceAgent {
                    id: "root-1".into(),
                    name: "主会话".into(),
                    description: Some("代码审计与重构".into()),
                    model: Some("gpt-5".into()),
                    parent_id: None,
                    state_label: "idle".into(),
                    time_label: "2m".into(),
                    context_label: None,
                },
                WorkspaceAgent {
                    id: "sub-1".into(),
                    name: "子任务".into(),
                    description: None,
                    model: None,
                    parent_id: Some("root-1".into()),
                    state_label: "answering".into(),
                    time_label: "1s".into(),
                    context_label: None,
                },
            ],
            machines: vec![
                MachineEntry {
                    id: "m1".into(),
                    name: "local".into(),
                    online: Some(true),
                    ..Default::default()
                },
                MachineEntry {
                    machine: "mq7f3a@a1b2:/home/user/work".into(),
                    ..Default::default()
                },
            ],
            active_agent_id: Some("root-1".into()),
            ..Default::default()
        };
        if light_mode {
            v.theme = WidgetTheme::from_palette(&ThemePalette {
                is_light: true,
                bg: 0x00F6F6F6,
                fg: 0x001E2028,
                ..Default::default()
            });
        }
        v
    }

    #[test]
    fn lists_only_top_level_sessions_with_description_trailing_new_and_compact_nodes() {
        let mut v = sample_view(true);
        v.agents.push(WorkspaceAgent {
            id: "root-2".into(),
            name: "次会话".into(),
            description: Some("次级描述".into()),
            model: None,
            parent_id: None,
            state_label: "idle".into(),
            time_label: "5m".into(),
            context_label: None,
        });
        let area = Rect::new(0, 0, 72, 12);
        let mut buf = Buffer::empty(area);
        let chunks = Layout::vertical([Constraint::Min(4), Constraint::Length(1)]).split(area);
        v.render_sessions_list(&mut buf, chunks[0]);
        v.render_machines_summary(&mut buf, chunks[1], v.surface_bg());

        let text = ride_tui_widgets::text::buffer_plain_text(&buf, area);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[1].starts_with("┃ 主会话"), "{text}");
        assert!(lines[2].starts_with("  代码审计与重构"), "{text}");
        assert!(lines[3].starts_with("  次会话"), "{text}");
        assert!(lines[4].starts_with("  次级描述"), "{text}");
        assert!(lines[5].starts_with("  + 新建对话"), "{text}");
        assert!(lines[6].starts_with("  以空草稿启动全新对话"), "{text}");
        assert!(text.contains("空闲 · 2m"), "{text}");
        assert!(text.contains("2 个会话 · 1 个子任务"), "{text}");
        assert!(
            text.contains("执行节点：2/2 在线（local · mq7f3a@a1b2）"),
            "{text}"
        );
        assert!(!text.contains('╭') && !text.contains('│'));
        assert!(!text.contains("( · )") && !text.contains("（ · ）"));
        assert_eq!(buf[(0, 0)].style().bg, Some(v.theme.bg));

        // Blank machine entries never produce `( · )` / `（ · ）`.
        v.machines = vec![MachineEntry::default(), MachineEntry::default()];
        v.render_machines_summary(&mut buf, chunks[1], v.surface_bg());
        let blank_text = ride_tui_widgets::text::buffer_plain_text(&buf, chunks[1]);
        assert!(blank_text.contains("执行节点：2/2 在线"), "{blank_text}");
        assert!(!blank_text.contains("（"), "{blank_text}");
    }

    fn key(code: &str) -> KeyEvent {
        KeyEvent {
            code: code.into(),
            modifiers: 0,
        }
    }

    #[test]
    fn creating_and_delete_confirm_esc_cancel_only_subform() {
        let mut v = sample_view(false);
        v.mode = RouteMode::Modal;

        assert!(v.on_key(&key("n")));
        assert_eq!(v.panel, PanelMode::Creating);
        assert!(v.on_key(&key("Esc")));
        assert_eq!(v.panel, PanelMode::Browse);

        assert!(v.on_key(&key("d")));
        assert_eq!(
            v.panel,
            PanelMode::DeleteConfirm {
                id: "root-1".into(),
                name: "主会话".into(),
                confirm_yes: false,
            }
        );
        assert!(v.on_key(&key("Esc")));
        assert_eq!(v.panel, PanelMode::Browse);

        // Browse-mode Esc in Modal yields false so host closes modal.
        assert!(!v.on_key(&key("Esc")));
    }
}
