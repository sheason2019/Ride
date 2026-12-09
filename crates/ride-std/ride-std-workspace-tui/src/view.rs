//! `TuiView` implementation for `ride-std-workspace-tui` (`/workspace`).

use std::cell::Cell;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_tui_sdk::host_api;
use ride_tui_sdk::types::{KeyEvent, LogLevel, RouteMode, TuiEvent};
use ride_tui_sdk::view::{RenderContext, TuiView};
use ride_tui_widgets::editor::Editor;
use ride_tui_widgets::framed_list::{FramedList, Item, Row};
use ride_tui_widgets::theme::{BG, BORDER_FG, MUTED_FG, RIDE_ORANGE, TEXT_FG, TOOL_WARN_FG};
use serde_json::{Value, json};
use unicode_width::UnicodeWidthStr;

use crate::model::{
    CHAT_ROUTE, CLIENT_BUNDLE, CLIENT_MODULE, DISPATCH_MODULE, MachineEntry, MachinesReply,
    TOPIC_ACTIVE_AGENT, WorkspaceAgent, WorkspaceSnapshot,
};

#[derive(Default)]
pub struct WorkspaceView {
    mode: RouteMode,
    stream_sub: Option<u64>,
    agents: Vec<WorkspaceAgent>,
    machines: Vec<MachineEntry>,
    active_agent_id: Option<String>,
    selected: usize,
    top: Cell<usize>,
    creating: bool,
    name_editor: Editor,
}

impl TuiView for WorkspaceView {
    fn handle_event(&mut self, event: TuiEvent) -> Result<bool, String> {
        match event {
            TuiEvent::Mount { mode, .. } => {
                self.mode = mode;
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
            TuiEvent::TopicChanged {
                topic,
                payload_json,
            } => {
                if topic == TOPIC_ACTIVE_AGENT {
                    self.active_agent_id = serde_json::from_str::<Option<String>>(&payload_json)
                        .ok()
                        .flatten()
                        .filter(|s| !s.is_empty());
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
                if self.creating && !text.is_empty() {
                    self.name_editor.insert(&text);
                    return Ok(true);
                }
                Ok(false)
            }
            TuiEvent::Resize(_) | TuiEvent::ThemeChanged(_) => Ok(true),
            TuiEvent::Deactivate | TuiEvent::Mouse(_) | TuiEvent::Tick(_) => Ok(false),
        }
    }

    fn render(&mut self, frame: &mut Frame, ctx: &mut RenderContext) -> Result<(), String> {
        ctx.capturing_text_input = self.creating;
        let area = frame.area();
        if area.width < 20 || area.height < 8 {
            return Ok(());
        }

        let machine_rows = (self.machines.len() as u16).clamp(1, 5) + 2;
        let create_rows = if self.creating { 3 } else { 0 };
        let chunks = Layout::vertical([
            Constraint::Min(5),
            Constraint::Length(create_rows),
            Constraint::Length(machine_rows),
        ])
        .split(area);

        self.render_agents_list(frame.buffer_mut(), chunks[0]);
        if self.creating {
            let cx = self.render_create_box(frame.buffer_mut(), chunks[1]);
            frame.set_cursor_position((cx, chunks[1].y + 1));
        }
        self.render_machines(frame.buffer_mut(), chunks[2]);
        Ok(())
    }
}

impl WorkspaceView {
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
        let count = self.agents.len() + 1;
        if self.selected >= count {
            self.selected = count.saturating_sub(1);
        }
    }

    fn on_key(&mut self, key: &KeyEvent) -> bool {
        if self.creating {
            return self.on_create_key(key);
        }
        let count = self.agents.len() + 1;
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
            "n" => {
                self.creating = true;
                self.name_editor.clear();
                true
            }
            "d" | "Delete" => {
                self.delete_selected();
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

    fn on_create_key(&mut self, key: &KeyEvent) -> bool {
        match key.code.as_str() {
            "Esc" => {
                self.creating = false;
                self.name_editor.clear();
                true
            }
            "Enter" => {
                let name = self.name_editor.input.trim().to_string();
                self.creating = false;
                self.name_editor.clear();
                self.create_and_open_agent(&name);
                true
            }
            "Backspace" => {
                self.name_editor.backspace();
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

    fn create_and_open_agent(&mut self, name: &str) {
        match host_api::rpc_call_json::<_, WorkspaceAgent>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
            "kernel::module_rpc",
            &json!({ "op": "create_agent", "name": name, "model": null, "effort": null }),
        ) {
            Ok(agent) => {
                let id = agent.id.clone();
                let label = if agent.name.is_empty() {
                    id.clone()
                } else {
                    agent.name
                };
                self.publish_and_finish(Some(id), &format!("已创建 Agent：{label}"));
            }
            Err(err) => host_api::toast(LogLevel::Error, &err),
        }
    }

    fn activate_selected(&mut self) {
        if self.selected == 0 {
            self.publish_and_finish(None, "已准备好开始新对话");
            return;
        }
        if let Some(agent) = self.agents.get(self.selected - 1).cloned() {
            let label = if agent.name.is_empty() {
                agent.id.clone()
            } else {
                agent.name.clone()
            };
            self.publish_and_finish(Some(agent.id), &format!("当前 Agent：{label}"));
        }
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
        match self.mode {
            RouteMode::Modal => {
                let _ = host_api::close_modal();
            }
            RouteMode::Page | RouteMode::SplitPane => {
                let _ = host_api::navigate(CHAT_ROUTE, None);
            }
        }
    }

    fn delete_selected(&mut self) {
        if self.selected == 0 {
            return;
        }
        let Some(agent) = self.agents.get(self.selected - 1).cloned() else {
            return;
        };
        if let Err(err) = host_api::rpc_call_json::<_, Value>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
            "kernel::module_rpc",
            &json!({ "op": "delete_agent", "id": agent.id }),
        ) {
            host_api::toast(LogLevel::Error, &err);
            return;
        }
        if self.active_agent_id.as_deref() == Some(agent.id.as_str()) {
            self.active_agent_id = None;
            let _ = host_api::topic_set_json(TOPIC_ACTIVE_AGENT, &Value::Null);
        }
        host_api::toast(LogLevel::Info, &format!("已删除 {}", agent.name));
        self.refresh();
    }

    fn render_agents_list(&self, buf: &mut ratatui::buffer::Buffer, area: Rect) {
        let mut items: Vec<Item> = Vec::with_capacity(self.agents.len() + 1);
        items.push(vec![Row::new(vec![Span::styled(
            "+ 新建对话（启动新 Agent）",
            Style::new().fg(RIDE_ORANGE).bg(BG).bold(),
        )])]);
        for agent in &self.agents {
            let is_active = self.active_agent_id.as_deref() == Some(agent.id.as_str());
            let marker = if is_active { "● " } else { "  " };
            let indent = if agent.parent_id.is_some() {
                "  ↳ "
            } else {
                ""
            };
            let name = if agent.name.is_empty() {
                &agent.id
            } else {
                &agent.name
            };
            let model = agent.model.as_deref().unwrap_or("默认");
            let right_text = match &agent.context_label {
                Some(ctx) => format!("{model} · {ctx} · {}", agent.time_label),
                None => format!("{model} · {}", agent.time_label),
            };
            let status_color = if agent.state_label.contains("fail") {
                TOOL_WARN_FG
            } else if is_active {
                RIDE_ORANGE
            } else {
                TEXT_FG
            };
            let state_zh = match agent.state_label.as_str() {
                "idle" => "空闲",
                "answering" => "回复中",
                "compacting" => "压缩中",
                "interrupted" => "已中断",
                "failed" => "失败",
                other => other,
            };
            items.push(vec![
                Row::new(vec![
                    Span::styled(
                        format!("{indent}{marker}"),
                        Style::new().fg(RIDE_ORANGE).bg(BG),
                    ),
                    Span::styled(
                        name.to_string(),
                        Style::new().fg(status_color).bg(BG).bold(),
                    ),
                    Span::styled(format!("  [{state_zh}]"), Style::new().fg(MUTED_FG).bg(BG)),
                ])
                .right(vec![Span::styled(
                    right_text,
                    Style::new().fg(MUTED_FG).bg(BG),
                )]),
            ]);
        }

        let list = FramedList {
            title: "工作区 · Agent 列表",
            items: &items,
            selected: self.selected,
            top: &self.top,
            empty: "暂无 Agent，按 n 创建一个。",
            hint: "Enter 选择 · n 新建 Agent · d 删除 · r 刷新",
        };
        for (i, line) in list
            .lines(area.width as usize, area.height as usize)
            .into_iter()
            .enumerate()
        {
            if i as u16 >= area.height {
                break;
            }
            buf.set_line(area.x, area.y + i as u16, &line, area.width);
        }
    }

    fn render_create_box(&self, buf: &mut ratatui::buffer::Buffer, area: Rect) -> u16 {
        let prompt = "  新 Agent 名称（Enter 创建，Esc 取消）：";
        let line = Line::from(vec![
            Span::styled(prompt, Style::new().fg(RIDE_ORANGE).bg(BG).bold()),
            Span::styled(
                self.name_editor.input.clone(),
                Style::new().fg(TEXT_FG).bg(BG),
            ),
        ]);
        buf.set_stringn(
            area.x,
            area.y,
            "─".repeat(area.width as usize),
            area.width as usize,
            Style::new().fg(BORDER_FG).bg(BG),
        );
        buf.set_line(area.x, area.y + 1, &line, area.width);
        buf.set_stringn(
            area.x,
            area.y + 2,
            "─".repeat(area.width as usize),
            area.width as usize,
            Style::new().fg(BORDER_FG).bg(BG),
        );
        let prefix_cols = prompt.width() as u16;
        let text_cols = self.name_editor.input[..self.name_editor.cursor_byte()].width() as u16;
        (area.x + prefix_cols + text_cols).min(area.x + area.width.saturating_sub(1))
    }

    fn render_machines(&self, buf: &mut ratatui::buffer::Buffer, area: Rect) {
        if area.height < 2 {
            return;
        }
        buf.set_stringn(
            area.x,
            area.y,
            format!("  执行节点 ({})", self.machines.len()),
            area.width as usize,
            Style::new().fg(MUTED_FG).bg(BG).bold(),
        );
        if self.machines.is_empty() {
            buf.set_stringn(
                area.x,
                area.y + 1,
                "    （暂无已接入的远程节点）",
                area.width as usize,
                Style::new().fg(MUTED_FG).bg(BG),
            );
            return;
        }
        for (i, m) in self
            .machines
            .iter()
            .take((area.height - 1) as usize)
            .enumerate()
        {
            let dot = if m.online { "●" } else { "○" };
            let color = if m.online { RIDE_ORANGE } else { MUTED_FG };
            let line = Line::from(vec![
                Span::styled(format!("    {dot} "), Style::new().fg(color).bg(BG)),
                Span::styled(m.name.clone(), Style::new().fg(TEXT_FG).bg(BG)),
                Span::styled(
                    format!("  {} ({}/{}) · {}", m.host, m.os, m.arch, m.status),
                    Style::new().fg(MUTED_FG).bg(BG),
                ),
            ]);
            buf.set_line(area.x, area.y + 1 + i as u16, &line, area.width);
        }
    }
}
