//! Pure WIT `ride:ratatui@0.1.2` modal view controller for `ride-std-chat` (`/agents`).

use serde_json::{Value, json};

use crate::model::{
    AgentInfo, CLIENT_STREAM, CLIENT_TARGET, ClientSnapshot, ClientStreamEvent, DISPATCH_TARGET,
    MachineEntry, MachinesReply, TOPIC_ACTIVE_AGENT, translate_agent_status,
};
use crate::pending_model;
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::host;
use crate::ride::ratatui::types::{
    Dimension, InputProps, Justify, KeyEvent, ListItem, LogLevel, SurfaceTone, TextAlign, TextWrap,
    Tone, UiEvent,
};
use crate::ui::{
    col, modal_list_frame, pad, parse_opt_string, row, rpc_json, text, topic_set_json,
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
pub struct AgentsModalState {
    stream_sub: Option<u64>,
    agents: Vec<AgentInfo>,
    machines: Vec<MachineEntry>,
    active_agent_id: Option<String>,
    pending_model: Option<String>,
    selected: usize,
    panel: PanelMode,
    create_name: String,
}

enum KeyEffect {
    Unhandled,
    Redraw,
    FocusList,
    OpenCreate,
    CloseModal,
    ActivateSelected,
    Refresh,
    Delete { id: String, name: String },
}

struct MountedDom {
    title_right: Node,
    list: Node,
    subpanel: Node,
    create_input: Option<Node>,
    rendered_panel: Option<PanelMode>,
    machines_text: Node,
    keybar: Node,
    div_top: Node,
}

impl MountedDom {
    fn mount(surface: &Surface) -> Self {
        let (root, _title_left, title_right, list) = modal_list_frame(
            surface,
            "会话列表",
            "sessions-list",
            "暂无会话，按 n 新建。",
        );

        let mut div_s = col();
        div_s.fg = Tone::Muted;
        let div_top = surface.create_divider(None, false, &div_s);
        let div_bot = surface.create_divider(None, false, &div_s);

        let subpanel = surface.create_box(&col());

        let mut ftr_s = row();
        ftr_s.justify_content = Justify::SpaceBetween;
        ftr_s.height = Dimension::Cells(1);
        ftr_s.padding = pad(2, 0);
        ftr_s.bg = SurfaceTone::Elevated;
        let footer = surface.create_box(&ftr_s);

        let machines_text = surface.create_text("", TextWrap::Truncate, TextAlign::Left, &{
            let mut s = col();
            s.fg = Tone::Muted;
            s
        });
        let keybar = text(surface, "", Tone::Muted);
        footer.append_child(&machines_text);
        footer.append_child(&keybar);

        root.append_child(&subpanel);
        root.append_child(&div_bot);
        root.append_child(&footer);
        surface.set_root(&root);

        Self {
            title_right,
            list,
            subpanel,
            create_input: None,
            rendered_panel: None,
            machines_text,
            keybar,
            div_top,
        }
    }

    fn sync(&mut self, surface: &Surface, state: &AgentsModalState) {
        self.title_right
            .set_text(&state.title_right(), TextWrap::Wrap, TextAlign::Left);
        let items = state.build_list_items();
        self.list.set_list(
            &items,
            Some(state.selected as u32),
            Some("暂无会话，按 n 新建。"),
        );

        self.sync_subpanel(surface, state);
        self.machines_text.set_text(
            &state.machines_summary_text(),
            TextWrap::Truncate,
            TextAlign::Left,
        );
        let keybar = match state.panel {
            PanelMode::Browse => "↵ 打开   n 新建   d 删除   Esc/→ 返回",
            PanelMode::Creating => "↵ 创建   Esc 取消",
            PanelMode::DeleteConfirm { .. } => "←/→ 选择   y 确认   n/Esc 取消",
        };
        self.keybar
            .set_text(keybar, TextWrap::Wrap, TextAlign::Left);
    }

    fn sync_subpanel(&mut self, surface: &Surface, state: &AgentsModalState) {
        if self.rendered_panel.as_ref() == Some(&state.panel) {
            return;
        }
        self.rendered_panel = Some(state.panel.clone());
        self.subpanel.clear_children();
        self.create_input = None;

        match &state.panel {
            PanelMode::Browse => {}
            PanelMode::Creating => {
                self.subpanel.append_child(&self.div_top);
                let mut row_s = row();
                row_s.height = Dimension::Cells(1);
                row_s.padding = pad(2, 0);
                row_s.bg = SurfaceTone::Elevated;
                let line = surface.create_box(&row_s);

                let mut lbl_s = col();
                lbl_s.fg = Tone::Accent;
                lbl_s.bold = true;
                let lbl = surface.create_text(
                    "新会话名称（留空自动命名）：",
                    TextWrap::Wrap,
                    TextAlign::Left,
                    &lbl_s,
                );

                let mut in_s = col();
                in_s.flex_grow = 1.0;
                in_s.height = Dimension::Cells(1);
                in_s.bg = SurfaceTone::Input;
                in_s.id = Some("create-name".into());
                let input = surface.create_input(
                    &InputProps {
                        value: state.create_name.clone(),
                        placeholder: String::new(),
                        multiline: false,
                        max_lines: 1,
                        submit_on_enter: true,
                        password: false,
                        intercept_keys: Vec::new(),
                    },
                    &in_s,
                );
                line.append_child(&lbl);
                line.append_child(&input);
                self.subpanel.append_child(&line);
                self.create_input = Some(input);
            }
            PanelMode::DeleteConfirm {
                name, confirm_yes, ..
            } => {
                self.subpanel.append_child(&self.div_top);
                let mut row_s = row();
                row_s.height = Dimension::Cells(1);
                row_s.gap = 1;
                row_s.padding = pad(2, 0);
                row_s.bg = SurfaceTone::Elevated;
                let line = surface.create_box(&row_s);

                let mut ask_s = col();
                ask_s.fg = Tone::Warning;
                ask_s.bold = true;
                line.append_child(&surface.create_text(
                    &format!("确认删除会话「{name}」？"),
                    TextWrap::Wrap,
                    TextAlign::Left,
                    &ask_s,
                ));

                let mut cancel_s = col();
                cancel_s.bold = true;
                (cancel_s.bg, cancel_s.fg) = if !confirm_yes {
                    (SurfaceTone::Cta, Tone::Inverse)
                } else {
                    (SurfaceTone::Elevated, Tone::Muted)
                };
                line.append_child(&surface.create_text(
                    " 取消 ",
                    TextWrap::Wrap,
                    TextAlign::Left,
                    &cancel_s,
                ));

                let mut yes_s = col();
                yes_s.bold = true;
                (yes_s.bg, yes_s.fg) = if *confirm_yes {
                    (SurfaceTone::Cta, Tone::Inverse)
                } else {
                    (SurfaceTone::Elevated, Tone::Error)
                };
                line.append_child(&surface.create_text(
                    " 确认删除 ",
                    TextWrap::Wrap,
                    TextAlign::Left,
                    &yes_s,
                ));
                self.subpanel.append_child(&line);
            }
        }
    }
}

pub async fn run_surface(surface: Surface) {
    let mut state = AgentsModalState::default();
    let mut dom: Option<MountedDom> = None;
    let mut events = surface.events().await;
    while let Some(ev) = events.next().await {
        let mut focus_list = false;
        let mut focus_input = false;
        let handled = match ev {
            UiEvent::Mount(_) => {
                if state.stream_sub.is_none()
                    && let Ok(id) = surface.stream_open(CLIENT_TARGET, CLIENT_STREAM, None)
                {
                    state.stream_sub = Some(id);
                }
                state.refresh();
                focus_list = true;
                true
            }
            UiEvent::Activate(_) => {
                state.refresh();
                focus_list = true;
                true
            }
            UiEvent::TopicChanged((topic, payload_json)) => {
                if topic == TOPIC_ACTIVE_AGENT {
                    state.active_agent_id = parse_opt_string(&payload_json);
                    true
                } else {
                    false
                }
            }
            UiEvent::StreamData((sub_id, payload_json)) => {
                Some(sub_id) == state.stream_sub && state.apply_stream(&payload_json)
            }
            UiEvent::Select((id, index)) => {
                if id == "sessions-list" && (index as usize) < state.row_count() {
                    state.selected = index as usize;
                    true
                } else {
                    false
                }
            }
            UiEvent::ActivateItem((id, index)) => {
                if id == "sessions-list" && (index as usize) < state.row_count() {
                    state.selected = index as usize;
                    state.activate_selected(&surface);
                    true
                } else {
                    false
                }
            }
            UiEvent::Change((id, value)) => {
                if id == "create-name" && state.panel == PanelMode::Creating {
                    state.create_name = value;
                    surface.commit();
                    surface.ack(true);
                    continue;
                }
                false
            }
            UiEvent::Submit((id, value)) => {
                if id == "create-name" && state.panel == PanelMode::Creating {
                    state.panel = PanelMode::Browse;
                    state.create_name.clear();
                    focus_list = true;
                    state.create_and_open_agent(value.trim(), &surface);
                    true
                } else {
                    false
                }
            }
            UiEvent::Key(key) => {
                let (h, eff) = state.on_key(&key);
                match eff {
                    KeyEffect::Unhandled | KeyEffect::Redraw => {}
                    KeyEffect::FocusList => focus_list = true,
                    KeyEffect::OpenCreate => focus_input = true,
                    KeyEffect::CloseModal => {
                        let _ = surface.close_modal();
                    }
                    KeyEffect::ActivateSelected => state.activate_selected(&surface),
                    KeyEffect::Refresh => {
                        state.refresh();
                        surface.toast(LogLevel::Info, "会话列表已刷新");
                    }
                    KeyEffect::Delete { id, name } => state.execute_delete(&id, &name, &surface),
                }
                if matches!(state.panel, PanelMode::DeleteConfirm { .. }) && h {
                    surface.blur();
                }
                h
            }
            UiEvent::Resize(_) => true,
            _ => false,
        };
        if handled {
            let mounted = dom.get_or_insert_with(|| MountedDom::mount(&surface));
            mounted.sync(&surface, &state);
            if focus_input && let Some(inp) = mounted.create_input.as_ref() {
                surface.focus(inp);
            } else if focus_list {
                surface.focus(&mounted.list);
            }
        }
        surface.commit();
        surface.ack(handled);
    }
}

impl AgentsModalState {
    fn top_level_agents(&self) -> Vec<&AgentInfo> {
        self.agents
            .iter()
            .filter(|a| a.parent_id.is_none())
            .collect()
    }

    fn row_count(&self) -> usize {
        self.top_level_agents().len() + 1
    }

    fn title_right(&self) -> String {
        let top_len = self.top_level_agents().len();
        let sub_count = self.agents.len().saturating_sub(top_len);
        if sub_count > 0 {
            format!("{top_len} 个会话 · {sub_count} 个子任务")
        } else {
            format!("{top_len} 个会话")
        }
    }

    fn build_list_items(&self) -> Vec<ListItem> {
        let top_agents = self.top_level_agents();
        let mut items = Vec::with_capacity(top_agents.len() + 1);
        for agent in &top_agents {
            let is_active = self.active_agent_id.as_deref() == Some(agent.id.as_str());
            let name = if agent.name.is_empty() {
                &agent.id
            } else {
                &agent.name
            };
            let state_zh = translate_agent_status(&agent.state_label);
            let time = agent.time_label.as_deref().unwrap_or("");
            let badge = if time.is_empty() {
                state_zh.to_string()
            } else {
                format!("{state_zh} · {time}")
            };
            let mut label = name.to_string();
            if is_active {
                label.push_str(" ●");
            }
            if let Some(model) = agent.model.as_deref().filter(|m| !m.is_empty()) {
                label.push_str(&format!("  {model}"));
            }
            let badge_tone = if agent.state_label == "failed" {
                Tone::Error
            } else if agent.state_label == "answering" || agent.state_label == "compacting" {
                Tone::Accent
            } else {
                Tone::Muted
            };
            items.push(ListItem {
                id: agent.id.clone(),
                label,
                subtitle: agent
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .map(str::to_string),
                badge: Some(badge),
                badge_tone,
                disabled: false,
            });
        }
        let new_desc = match &self.pending_model {
            Some(m) => format!("当前待选模型：{m}"),
            None => "以空草稿启动全新对话".to_string(),
        };
        items.push(ListItem {
            id: "__new__".to_string(),
            label: "+ 新建对话".to_string(),
            subtitle: Some(new_desc),
            badge: Some("新会话".to_string()),
            badge_tone: Tone::Muted,
            disabled: false,
        });
        items
    }

    fn refresh(&mut self) {
        if let Ok(snap) = rpc_json::<_, ClientSnapshot>(CLIENT_TARGET, &json!({ "op": "snapshot" }))
        {
            self.agents = snap.agents;
            self.active_agent_id = snap.selected;
        }
        if let Ok(Some(raw)) = host::topic_get(TOPIC_ACTIVE_AGENT) {
            self.active_agent_id = parse_opt_string(&raw);
        }
        self.pending_model = pending_model::get();
        if let Ok((status, body)) = host::ext_http(DISPATCH_TARGET, "GET", "/machines", &[], &[])
            && (200..300).contains(&status)
            && let Ok(reply) = serde_json::from_slice::<MachinesReply>(&body)
        {
            self.machines = reply.machines;
        }
        self.clamp_selection();
    }

    fn apply_stream(&mut self, payload_json: &str) -> bool {
        if let Ok(ClientStreamEvent::Agents { data }) = serde_json::from_str(payload_json) {
            self.agents = data;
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

    fn on_key(&mut self, key: &KeyEvent) -> (bool, KeyEffect) {
        match self.panel.clone() {
            PanelMode::Creating => {
                if key.code == "Esc" {
                    self.panel = PanelMode::Browse;
                    self.create_name.clear();
                    return (true, KeyEffect::FocusList);
                }
                (false, KeyEffect::Unhandled)
            }
            PanelMode::DeleteConfirm {
                id,
                name,
                confirm_yes,
            } => self.on_delete_confirm_key(key, &id, &name, confirm_yes),
            PanelMode::Browse => self.on_browse_key(key),
        }
    }

    fn on_browse_key(&mut self, key: &KeyEvent) -> (bool, KeyEffect) {
        let count = self.row_count();
        match key.code.as_str() {
            "Up" | "k" => {
                self.selected = self.selected.saturating_sub(1);
                (true, KeyEffect::Redraw)
            }
            "Down" | "j" => {
                if self.selected + 1 < count {
                    self.selected += 1;
                }
                (true, KeyEffect::Redraw)
            }
            "Enter" => (true, KeyEffect::ActivateSelected),
            "Right" => (true, KeyEffect::CloseModal),
            "n" => {
                self.panel = PanelMode::Creating;
                self.create_name.clear();
                (true, KeyEffect::OpenCreate)
            }
            "d" | "Delete" => {
                let top = self.top_level_agents();
                if let Some(agent) = top.get(self.selected) {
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
                (true, KeyEffect::Redraw)
            }
            "r" => (true, KeyEffect::Refresh),
            _ => (false, KeyEffect::Unhandled),
        }
    }

    fn on_delete_confirm_key(
        &mut self,
        key: &KeyEvent,
        id: &str,
        name: &str,
        confirm_yes: bool,
    ) -> (bool, KeyEffect) {
        match key.code.as_str() {
            "Esc" | "n" | "N" => {
                self.panel = PanelMode::Browse;
                (true, KeyEffect::FocusList)
            }
            "y" | "Y" => {
                self.panel = PanelMode::Browse;
                (
                    true,
                    KeyEffect::Delete {
                        id: id.to_string(),
                        name: name.to_string(),
                    },
                )
            }
            "Left" | "Right" | "Up" | "Down" | "Tab" | "h" | "l" => {
                self.panel = PanelMode::DeleteConfirm {
                    id: id.to_string(),
                    name: name.to_string(),
                    confirm_yes: !confirm_yes,
                };
                (true, KeyEffect::Redraw)
            }
            "Enter" => {
                self.panel = PanelMode::Browse;
                if confirm_yes {
                    (
                        true,
                        KeyEffect::Delete {
                            id: id.to_string(),
                            name: name.to_string(),
                        },
                    )
                } else {
                    (true, KeyEffect::FocusList)
                }
            }
            _ => (true, KeyEffect::Redraw),
        }
    }

    fn create_and_open_agent(&mut self, name: &str, surface: &Surface) {
        let model = self.pending_model.clone();
        match rpc_json::<_, AgentInfo>(
            CLIENT_TARGET,
            &json!({ "op": "create_agent", "name": name, "model": model, "effort": null }),
        ) {
            Ok(agent) => {
                if self.pending_model.take().is_some() {
                    pending_model::set(None);
                }
                let id = agent.id.clone();
                let label = if agent.name.is_empty() {
                    id.clone()
                } else {
                    agent.name
                };
                self.publish_and_finish(Some(id), &format!("已创建会话：{label}"), surface);
            }
            Err(err) => surface.toast(LogLevel::Error, &err),
        }
    }

    fn activate_selected(&mut self, surface: &Surface) {
        let top = self.top_level_agents();
        if self.selected >= top.len() {
            self.publish_and_finish(None, "已准备好开始新对话", surface);
            return;
        }
        let agent = top[self.selected].clone();
        let label = if agent.name.is_empty() {
            agent.id.clone()
        } else {
            agent.name
        };
        self.publish_and_finish(Some(agent.id), &format!("当前会话：{label}"), surface);
    }

    fn publish_and_finish(&mut self, agent_id: Option<String>, message: &str, surface: &Surface) {
        match &agent_id {
            Some(id) => {
                let _ =
                    rpc_json::<_, Value>(CLIENT_TARGET, &json!({ "op": "select", "agent_id": id }));
                let _ = topic_set_json(surface, TOPIC_ACTIVE_AGENT, id);
            }
            None => {
                let _ = rpc_json::<_, Value>(CLIENT_TARGET, &json!({ "op": "unselect" }));
                let _ = topic_set_json(surface, TOPIC_ACTIVE_AGENT, &Value::Null);
            }
        }
        self.active_agent_id = agent_id;
        surface.toast(LogLevel::Info, message);
        let _ = surface.close_modal();
    }

    fn execute_delete(&mut self, id: &str, name: &str, surface: &Surface) {
        let removed = match rpc_json::<_, Vec<String>>(
            CLIENT_TARGET,
            &json!({ "op": "delete_agent", "id": id }),
        ) {
            Ok(removed) => removed,
            Err(err) => {
                surface.toast(LogLevel::Error, &err);
                return;
            }
        };
        if self
            .active_agent_id
            .as_deref()
            .is_some_and(|active| active == id || removed.iter().any(|r| r == active))
        {
            self.active_agent_id = None;
            let _ = topic_set_json(surface, TOPIC_ACTIVE_AGENT, &Value::Null);
        }
        surface.toast(LogLevel::Info, &format!("已删除 {name}"));
        self.refresh();
    }

    fn machines_summary_text(&self) -> String {
        if self.machines.is_empty() {
            return "执行节点：暂无远程节点".to_string();
        }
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
            format!("执行节点：{}/{} 在线", online, self.machines.len())
        } else {
            format!(
                "执行节点：{}/{} 在线（{}{suffix}）",
                online,
                self.machines.len(),
                names.join(" · ")
            )
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_state() -> AgentsModalState {
        AgentsModalState {
            agents: vec![
                AgentInfo {
                    id: "root-1".into(),
                    name: "主会话".into(),
                    description: Some("代码审计与重构".into()),
                    model: Some("gpt-5".into()),
                    parent_id: None,
                    state_label: "idle".into(),
                    time_label: Some("2m".into()),
                    ..Default::default()
                },
                AgentInfo {
                    id: "sub-1".into(),
                    name: "子任务".into(),
                    parent_id: Some("root-1".into()),
                    state_label: "answering".into(),
                    time_label: Some("1s".into()),
                    ..Default::default()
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
        }
    }

    #[test]
    fn lists_only_top_level_sessions_with_description_trailing_new_and_compact_nodes() {
        let mut s = sample_state();
        s.agents.push(AgentInfo {
            id: "root-2".into(),
            name: "次会话".into(),
            description: Some("次级描述".into()),
            state_label: "idle".into(),
            time_label: Some("5m".into()),
            ..Default::default()
        });
        let items = s.build_list_items();
        assert_eq!(items.len(), 3);
        assert!(items[0].label.contains("主会话 ●"), "{:?}", items[0]);
        assert_eq!(items[0].subtitle.as_deref(), Some("代码审计与重构"));
        assert_eq!(items[0].badge.as_deref(), Some("空闲 · 2m"));
        assert_eq!(items[1].label, "次会话");
        assert_eq!(items[2].label, "+ 新建对话");
        assert_eq!(s.title_right(), "2 个会话 · 1 个子任务");
        assert!(
            s.machines_summary_text()
                .contains("执行节点：2/2 在线（local · mq7f3a@a1b2）")
        );

        s.machines = vec![MachineEntry::default(), MachineEntry::default()];
        let blank_summary = s.machines_summary_text();
        assert!(
            blank_summary.contains("执行节点：2/2 在线"),
            "{blank_summary}"
        );
        assert!(!blank_summary.contains('（'), "{blank_summary}");
    }

    fn key(code: &str) -> KeyEvent {
        KeyEvent {
            code: code.into(),
            modifiers: 0,
        }
    }

    #[test]
    fn creating_and_delete_confirm_esc_cancel_only_subform() {
        let mut s = sample_state();

        assert!(s.on_key(&key("n")).0);
        assert_eq!(s.panel, PanelMode::Creating);
        assert!(s.on_key(&key("Esc")).0);
        assert_eq!(s.panel, PanelMode::Browse);

        assert!(s.on_key(&key("d")).0);
        assert_eq!(
            s.panel,
            PanelMode::DeleteConfirm {
                id: "root-1".into(),
                name: "主会话".into(),
                confirm_yes: false,
            }
        );
        assert!(s.on_key(&key("Esc")).0);
        assert_eq!(s.panel, PanelMode::Browse);

        assert!(!s.on_key(&key("Esc")).0);
    }
}
