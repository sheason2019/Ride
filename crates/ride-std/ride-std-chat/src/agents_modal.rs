//! Pure WIT `ride:ratatui@0.1.2` modal view controller for `ride-std-chat` (`/agents`).

use serde_json::{Value, json};

use crate::model::{
    AgentView, ChromeSlotItem, ModelView, PeerSnapshot, PeerStreamEvent, ROUTE_CONFIG,
    chrome_slot_text, format_badges, now_utc_ms, translate_agent_status,
};
use crate::pending_model;
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{
    Dimension, InputProps, Justify, KeyEvent, ListItem, LogLevel, SurfaceTone, TextAlign, TextWrap,
    Tone, UiEvent,
};
use crate::ui::{
    SurfaceMux, SurfaceWake, col, modal_list_frame, pad, parse_state_changed_active_agent, row,
    rpc_json, state_get_active_agent, state_set_active_agent, text,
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
    agents: Vec<AgentView>,
    models: Vec<ModelView>,
    chrome_slots: Vec<ChromeSlotItem>,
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
    Configure { id: String, name: String },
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
        let footer_text = chrome_slot_text(&state.chrome_slots, "agents_footer");
        self.machines_text.set_text(
            footer_text.as_deref().unwrap_or_default(),
            TextWrap::Truncate,
            TextAlign::Left,
        );
        let keybar = match state.panel {
            PanelMode::Browse => "↵ 打开   c 配置   n 新建   d 删除   Esc/→ 返回",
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
    let mux = SurfaceMux::open(&surface, true, true).await;
    loop {
        let wake = mux.next(None).await;
        let (handled, focus_list, focus_input, is_ev) = match wake {
            SurfaceWake::Closed => break,
            SurfaceWake::PendingModel => continue,
            SurfaceWake::PeerStream(json) => (state.apply_stream(&json), false, false, false),
            SurfaceWake::StateChanged(bytes) => {
                if let Some(next) = parse_state_changed_active_agent(&bytes) {
                    state.active_agent_id = next;
                    (true, false, false, false)
                } else {
                    (false, false, false, false)
                }
            }
            SurfaceWake::Event(ev) => {
                let mut fl = false;
                let mut fi = false;
                let h = match ev {
                    UiEvent::Mount(_) | UiEvent::Activate(_) => {
                        state.refresh().await;
                        fl = true;
                        true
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
                            state.activate_selected(&surface).await;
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
                            fl = true;
                            state.create_and_open_agent(value.trim(), &surface).await;
                            true
                        } else {
                            false
                        }
                    }
                    UiEvent::Key(key) => {
                        let (h, eff) = state.on_key(&key);
                        match eff {
                            KeyEffect::Unhandled | KeyEffect::Redraw => {}
                            KeyEffect::FocusList => fl = true,
                            KeyEffect::OpenCreate => fi = true,
                            KeyEffect::CloseModal => {
                                let _ = surface.close_modal();
                            }
                            KeyEffect::ActivateSelected => {
                                state.activate_selected(&surface).await;
                            }
                            KeyEffect::Configure { id, name } => {
                                let params =
                                    json!({ "agent_id": id, "agent_name": name }).to_string();
                                let _ = surface.open_modal(ROUTE_CONFIG, Some(&params));
                            }
                            KeyEffect::Delete { id, name } => {
                                state.execute_delete(&id, &name, &surface).await;
                            }
                        }
                        if matches!(state.panel, PanelMode::DeleteConfirm { .. }) && h {
                            surface.blur();
                        }
                        h
                    }
                    UiEvent::Resize(_) => true,
                    _ => false,
                };
                (h, fl, fi, true)
            }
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
        if handled || is_ev {
            surface.commit();
        }
        if is_ev {
            surface.ack(handled);
        }
    }
}

impl AgentsModalState {
    fn row_count(&self) -> usize {
        self.agents.len() + 1
    }

    fn title_right(&self) -> String {
        let base = format!("{} 个会话", self.agents.len());
        match chrome_slot_text(&self.chrome_slots, "agents_title") {
            Some(extra) => format!("{base} · {extra}"),
            None => base,
        }
    }

    fn build_list_items(&self) -> Vec<ListItem> {
        let mut items = Vec::with_capacity(self.agents.len() + 1);
        for agent in &self.agents {
            let is_active = self.active_agent_id.as_deref() == Some(agent.id.as_str());
            let name = if agent.name.is_empty() {
                &agent.id
            } else {
                &agent.name
            };
            let state_zh = translate_agent_status(&agent.state_label);
            let now_ms = now_utc_ms();
            let badge_extra = format_badges(&agent.badges, now_ms).unwrap_or_default();
            let badge = if badge_extra.is_empty() {
                state_zh.to_string()
            } else {
                format!("{state_zh} · {badge_extra}")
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
        let resolved_model = crate::state::resolve_draft_model(
            &self.models,
            !self.models.is_empty(),
            self.pending_model.as_deref(),
            &self.agents,
        );
        let new_desc = match resolved_model {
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

    async fn refresh(&mut self) {
        if let Ok(snap) = rpc_json::<_, PeerSnapshot>(&json!({ "op": "snapshot" })).await {
            self.agents = snap.agents;
            self.models = snap.models;
            self.chrome_slots = snap.chrome_slots;
            self.active_agent_id = snap.selected;
        }
        if let Some(id) = state_get_active_agent().await {
            self.active_agent_id = Some(id);
        }
        self.pending_model = pending_model::get();
        self.clamp_selection();
    }

    fn apply_stream(&mut self, payload_json: &str) -> bool {
        match serde_json::from_str::<PeerStreamEvent>(payload_json) {
            Ok(PeerStreamEvent::Agents { data }) => {
                self.agents = data;
                self.clamp_selection();
                true
            }
            Ok(PeerStreamEvent::Chrome { data }) => {
                self.chrome_slots = data;
                true
            }
            _ => false,
        }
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
            "c" => {
                if let Some(agent) = self.agents.get(self.selected) {
                    let label = if agent.name.is_empty() {
                        agent.id.clone()
                    } else {
                        agent.name.clone()
                    };
                    (
                        true,
                        KeyEffect::Configure {
                            id: agent.id.clone(),
                            name: label,
                        },
                    )
                } else {
                    (false, KeyEffect::Unhandled)
                }
            }
            "n" => {
                self.panel = PanelMode::Creating;
                self.create_name.clear();
                (true, KeyEffect::OpenCreate)
            }
            "d" | "Delete" => {
                if let Some(agent) = self.agents.get(self.selected) {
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

    async fn create_and_open_agent(&mut self, name: &str, surface: &Surface) {
        let model = crate::state::resolve_draft_model(
            &self.models,
            !self.models.is_empty(),
            self.pending_model.as_deref(),
            &self.agents,
        )
        .map(str::to_string);
        match rpc_json::<_, AgentView>(
            &json!({ "op": "create_agent", "name": name, "model": model, "effort": null }),
        )
        .await
        {
            Ok(agent) => {
                if let Some(m) = model {
                    self.pending_model = Some(m.clone());
                    pending_model::set(Some(m));
                }
                let id = agent.id.clone();
                let label = if agent.name.is_empty() {
                    id.clone()
                } else {
                    agent.name
                };
                self.publish_and_finish(Some(id), &format!("已创建会话：{label}"), surface)
                    .await;
            }
            Err(err) => surface.toast(LogLevel::Error, &err),
        }
    }

    async fn activate_selected(&mut self, surface: &Surface) {
        if self.selected >= self.agents.len() {
            self.publish_and_finish(None, "已准备好开始新对话", surface)
                .await;
            return;
        }
        let agent = self.agents[self.selected].clone();
        let label = if agent.name.is_empty() {
            agent.id.clone()
        } else {
            agent.name
        };
        self.publish_and_finish(Some(agent.id), &format!("当前会话：{label}"), surface)
            .await;
    }

    async fn publish_and_finish(
        &mut self,
        agent_id: Option<String>,
        message: &str,
        surface: &Surface,
    ) {
        let req = match &agent_id {
            Some(id) => json!({ "op": "select", "agent_id": id }),
            None => json!({ "op": "unselect" }),
        };
        let _ = rpc_json::<_, Value>(&req).await;
        state_set_active_agent(agent_id.as_deref()).await;
        self.active_agent_id = agent_id;
        surface.toast(LogLevel::Info, message);
        let _ = surface.close_modal();
    }

    async fn execute_delete(&mut self, id: &str, name: &str, surface: &Surface) {
        let removed = match rpc_json::<_, String>(&json!({ "op": "delete_agent", "id": id })).await
        {
            Ok(removed) => removed,
            Err(err) => {
                surface.toast(LogLevel::Error, &err);
                return;
            }
        };
        if self
            .active_agent_id
            .as_deref()
            .is_some_and(|active| active == id || active == removed)
        {
            self.active_agent_id = None;
            state_set_active_agent(None).await;
        }
        surface.toast(LogLevel::Info, &format!("已删除 {name}"));
        self.refresh().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BadgeTone, SlotBadge};

    fn sample_state() -> AgentsModalState {
        AgentsModalState {
            agents: vec![
                {
                    let mut a = crate::model::sample_agent("root-1", "主会话", "idle");
                    a.description = Some("代码审计与重构".into());
                    a.model = Some("gpt-5".into());
                    a.badges = vec![SlotBadge {
                        text: Some("2m".into()),
                        live_since_ms: None,
                        tone: BadgeTone::Muted,
                    }];
                    a
                },
                crate::model::sample_agent("nested-1", "嵌套节点", "answering"),
            ],
            chrome_slots: vec![
                ChromeSlotItem {
                    slot: "agents_footer".into(),
                    text: "执行节点：2/2 在线".into(),
                },
                ChromeSlotItem {
                    slot: "agents_title".into(),
                    text: "1 个附加项".into(),
                },
            ],
            active_agent_id: Some("root-1".into()),
            ..Default::default()
        }
    }

    #[test]
    fn lists_sessions_with_depth_indentation_badges_and_trailing_new() {
        let mut s = sample_state();
        let mut third = crate::model::sample_agent("root-2", "次会话", "idle");
        third.description = Some("次级描述".into());
        s.agents.push(third);
        let items = s.build_list_items();
        assert_eq!(items.len(), 4);
        assert!(items[0].label.contains("主会话 ●"), "{:?}", items[0]);
        assert_eq!(items[0].subtitle.as_deref(), Some("代码审计与重构"));
        assert_eq!(items[0].badge.as_deref(), Some("空闲 · 2m"));
        assert_eq!(items[1].label, "嵌套节点");
        assert_eq!(items[2].label, "次会话");
        assert_eq!(items[2].badge.as_deref(), Some("空闲"));
        assert_eq!(items[3].label, "+ 新建对话");
        assert_eq!(s.title_right(), "3 个会话 · 1 个附加项");
        assert_eq!(
            chrome_slot_text(&s.chrome_slots, "agents_footer").as_deref(),
            Some("执行节点：2/2 在线")
        );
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

        let (handled, eff) = s.on_key(&key("c"));
        assert!(handled);
        assert!(matches!(
            eff,
            KeyEffect::Configure { id, name } if id == "root-1" && name == "主会话"
        ));

        s.selected = s.agents.len();
        let (handled_new, eff_new) = s.on_key(&key("c"));
        assert!(!handled_new);
        assert!(matches!(eff_new, KeyEffect::Unhandled));
    }
}
