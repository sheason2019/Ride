//! Pure WIT `ride:ratatui@0.1.2` modal view controller for `ride-std-chat` (`/models`).
//! Communicates exclusively via `ride-api/client` RPC (zero `provider` permissions).

use serde_json::{Value, json};

use crate::model::{AgentView, CLIENT_TARGET, ClientSnapshot, ModelView};
use crate::pending_model;
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{
    Dimension, KeyEvent, ListItem, LogLevel, SurfaceTone, TextAlign, TextWrap, Tone, UiEvent,
};
use crate::ui::{
    SurfaceMux, SurfaceWake, col, modal_list_frame, pad, parse_state_changed_active_agent,
    rpc_json, span, state_get_active_agent, text,
};

#[derive(Default)]
pub struct ModelsModalState {
    models: Vec<ModelView>,
    active_agent_id: Option<String>,
    pending_model: Option<String>,
    agent_info: Option<AgentView>,
    selected: usize,
}

enum KeyAction {
    Unhandled,
    RedrawOnly,
    SelectModel,
    CycleEffort,
    ReloadConfig,
}

struct MountedDom {
    title: Node,
    count: Node,
    list: Node,
    details: Node,
}

impl MountedDom {
    fn mount(surface: &Surface) -> Self {
        let (root, title, count, list) =
            modal_list_frame(surface, "", "models-list", "config.json 中尚未配置模型。");

        let mut div_s = col();
        div_s.fg = Tone::Muted;
        let divider = surface.create_divider(None, false, &div_s);

        let mut det_s = col();
        det_s.height = Dimension::Cells(2);
        det_s.padding = pad(2, 0);
        det_s.bg = SurfaceTone::Elevated;
        let details = surface.create_box(&det_s);

        let keybar = text(
            surface,
            "  ↵ 切换模型   e 推理强度   r 重载   Esc 关闭",
            Tone::Muted,
        );

        root.append_child(&divider);
        root.append_child(&details);
        root.append_child(&keybar);
        surface.set_root(&root);

        Self {
            title,
            count,
            list,
            details,
        }
    }

    fn sync(&self, surface: &Surface, state: &ModelsModalState) {
        self.title
            .set_text(&state.title_text(), TextWrap::Truncate, TextAlign::Left);
        self.count.set_text(
            &format!("{} 个模型", state.models.len()),
            TextWrap::Wrap,
            TextAlign::Left,
        );
        let items = state.build_list_items();
        let selected = (!items.is_empty()).then_some(state.selected as u32);
        self.list
            .set_list(&items, selected, Some("config.json 中尚未配置模型。"));

        self.details.clear_children();
        if let Some((provider_line, model_line)) = state.detail_lines() {
            for (prefix, val, val_tone, bold_val) in [
                ("服务商：", provider_line, Tone::Default, true),
                ("模型 ID：", model_line, Tone::Secondary, false),
            ] {
                let line = surface.create_rich_text(
                    &[
                        span(prefix, Tone::Muted, false),
                        span(&val, val_tone, bold_val),
                    ],
                    TextWrap::Truncate,
                    TextAlign::Left,
                    &col(),
                );
                self.details.append_child(&line);
            }
        } else {
            self.details
                .append_child(&text(surface, "未选中模型", Tone::Muted));
        }
    }
}

pub async fn run_surface(surface: Surface) {
    let mut state = ModelsModalState::default();
    let mut dom: Option<MountedDom> = None;
    let mux = SurfaceMux::open(&surface, true, true).await;
    loop {
        let wake = mux.next(None).await;
        let (handled, focus_list, is_ev) = match wake {
            SurfaceWake::Closed => break,
            SurfaceWake::PendingModel => continue,
            SurfaceWake::ClientStream(json) => {
                if let Ok(ev) = serde_json::from_str::<crate::model::ClientStreamEvent>(&json)
                    && matches!(ev, crate::model::ClientStreamEvent::Models)
                {
                    state.load_all().await;
                    (true, false, false)
                } else {
                    continue;
                }
            }
            SurfaceWake::StateChanged(bytes) => {
                if let Some(next) = parse_state_changed_active_agent(&bytes) {
                    state.active_agent_id = next;
                    state.load_agent_info().await;
                    (true, false, false)
                } else {
                    (false, false, false)
                }
            }
            SurfaceWake::Event(ev) => {
                let mut fl = false;
                let h = match ev {
                    UiEvent::Mount(_) => {
                        state.load_all().await;
                        let mounted = dom.get_or_insert_with(|| MountedDom::mount(&surface));
                        mounted.sync(&surface, &state);
                        surface.focus(&mounted.list);
                        true
                    }
                    UiEvent::Activate(_) => {
                        state.load_all().await;
                        fl = true;
                        true
                    }
                    UiEvent::Select((id, index)) => {
                        if id == "models-list" && (index as usize) < state.models.len() {
                            state.selected = index as usize;
                            true
                        } else {
                            false
                        }
                    }
                    UiEvent::ActivateItem((id, index)) => {
                        if id == "models-list" && (index as usize) < state.models.len() {
                            state.selected = index as usize;
                            state.select_current_model(&surface).await;
                            true
                        } else {
                            false
                        }
                    }
                    UiEvent::Key(key) => match state.on_key(&key) {
                        KeyAction::Unhandled => false,
                        KeyAction::RedrawOnly => true,
                        KeyAction::SelectModel => {
                            state.select_current_model(&surface).await;
                            true
                        }
                        KeyAction::CycleEffort => {
                            state.cycle_effort(&surface).await;
                            true
                        }
                        KeyAction::ReloadConfig => {
                            state.reload_config(&surface).await;
                            true
                        }
                    },
                    UiEvent::Resize(_) => true,
                    _ => false,
                };
                (h, fl, true)
            }
        };
        if handled && let Some(mounted) = dom.as_ref() {
            mounted.sync(&surface, &state);
            if focus_list {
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

impl ModelsModalState {
    fn title_text(&self) -> String {
        match &self.agent_info {
            Some(a) => format!(
                "模型 · {}（{}/{}）",
                a.name,
                a.model.as_deref().unwrap_or("默认"),
                a.effort.as_deref().unwrap_or("-")
            ),
            None => match &self.pending_model {
                Some(m) => format!("模型 · 新会话预设（{m}）"),
                None => "模型 · 选择模型".to_string(),
            },
        }
    }

    fn build_list_items(&self) -> Vec<ListItem> {
        let active_model = self
            .agent_info
            .as_ref()
            .and_then(|a| a.model.as_deref())
            .or(self.pending_model.as_deref());
        self.models
            .iter()
            .map(|m| {
                let is_active = active_model == Some(m.name.as_str());
                let ctx_len = m.context_label.as_deref().unwrap_or("-");
                let eff = if m.effort.is_empty() {
                    String::new()
                } else {
                    format!(" · [{}]", m.effort.join(","))
                };
                let label = if is_active {
                    format!("{} ✓  ({})", m.name, m.provider)
                } else if m.default {
                    format!("{} · 默认  ({})", m.name, m.provider)
                } else {
                    format!("{}  ({})", m.name, m.provider)
                };
                ListItem {
                    id: m.name.clone(),
                    label,
                    subtitle: None,
                    badge: Some(format!("ctx {ctx_len}{eff}")),
                    badge_tone: if is_active { Tone::Accent } else { Tone::Muted },
                    disabled: false,
                }
            })
            .collect()
    }

    fn detail_lines(&self) -> Option<(String, String)> {
        let model = self.models.get(self.selected)?;
        let model_id = model.id.as_deref().unwrap_or(&model.name);
        let max_out = if model.max_output_tokens > 0 {
            model.max_output_tokens.to_string()
        } else {
            "默认".to_string()
        };
        Some((
            model.provider.clone(),
            format!("{model_id} · 最大输出={max_out}"),
        ))
    }

    fn on_key(&mut self, key: &KeyEvent) -> KeyAction {
        match key.code.as_str() {
            "Up" | "k" => {
                self.selected = self.selected.saturating_sub(1);
                KeyAction::RedrawOnly
            }
            "Down" | "j" => {
                if self.selected + 1 < self.models.len() {
                    self.selected += 1;
                }
                KeyAction::RedrawOnly
            }
            "Enter" => KeyAction::SelectModel,
            "e" => KeyAction::CycleEffort,
            "r" => KeyAction::ReloadConfig,
            _ => KeyAction::Unhandled,
        }
    }

    async fn load_all(&mut self) {
        if let Ok(snap) =
            rpc_json::<_, ClientSnapshot>(CLIENT_TARGET, &json!({ "op": "snapshot" })).await
        {
            self.models = snap.models;
            self.active_agent_id = snap.selected;
        }
        if let Some(id) = state_get_active_agent().await {
            self.active_agent_id = Some(id);
        }
        self.pending_model = pending_model::get();
        self.load_agent_info().await;
        if self.selected >= self.models.len() {
            self.selected = self.models.len().saturating_sub(1);
        }
    }

    async fn load_agent_info(&mut self) {
        self.agent_info = None;
        let Some(id) = self.active_agent_id.as_deref() else {
            return;
        };
        if let Ok(info) =
            rpc_json::<_, AgentView>(CLIENT_TARGET, &json!({ "op": "get_agent", "id": id })).await
        {
            self.agent_info = Some(info);
        }
    }

    async fn select_current_model(&mut self, surface: &Surface) {
        let Some(model) = self.models.get(self.selected).cloned() else {
            return;
        };
        if let Some(id) = self.active_agent_id.clone() {
            match rpc_json::<_, Value>(
                CLIENT_TARGET,
                &json!({ "op": "set_model", "agent_id": id, "model": model.name }),
            )
            .await
            {
                Ok(_) => {
                    self.load_agent_info().await;
                    surface.toast(LogLevel::Info, &format!("已切换模型为 {}", model.name));
                    let _ = surface.close_modal();
                }
                Err(err) => surface.toast(LogLevel::Error, &err),
            }
        } else {
            self.pending_model = Some(model.name.clone());
            pending_model::set(Some(model.name.clone()));
            surface.toast(LogLevel::Info, &format!("已预设新会话模型：{}", model.name));
            let _ = surface.close_modal();
        }
    }

    async fn cycle_effort(&mut self, surface: &Surface) {
        let Some(id) = self.active_agent_id.clone() else {
            surface.toast(LogLevel::Warn, "当前没有激活的会话，无法设置推理强度");
            return;
        };
        let active_model = self
            .agent_info
            .as_ref()
            .and_then(|a| a.model.as_deref())
            .or(self.pending_model.as_deref());
        let efforts: Vec<&str> = active_model
            .and_then(|name| self.models.iter().find(|m| m.name == name))
            .map(|m| m.effort.iter().map(String::as_str).collect())
            .unwrap_or_default();
        if efforts.is_empty() {
            surface.toast(LogLevel::Warn, "当前模型不支持推理强度调节");
            return;
        }
        let cur = self
            .agent_info
            .as_ref()
            .and_then(|a| a.effort.as_deref())
            .unwrap_or("");
        let idx = efforts
            .iter()
            .position(|e| *e == cur)
            .map(|i| (i + 1) % efforts.len())
            .unwrap_or(0);
        let next = efforts[idx].to_string();
        match rpc_json::<_, Value>(
            CLIENT_TARGET,
            &json!({ "op": "set_effort", "agent_id": id, "effort": next }),
        )
        .await
        {
            Ok(_) => {
                self.load_agent_info().await;
                surface.toast(LogLevel::Info, &format!("推理强度已设为 {next}"));
            }
            Err(err) => surface.toast(LogLevel::Error, &err),
        }
    }

    async fn reload_config(&mut self, surface: &Surface) {
        match rpc_json::<_, Value>(CLIENT_TARGET, &json!({ "op": "reload_config" })).await {
            Ok(val) => {
                self.load_all().await;
                if let Some(models) = val
                    .get("models")
                    .and_then(|v| serde_json::from_value::<Vec<ModelView>>(v.clone()).ok())
                {
                    self.models = models;
                    if self.selected >= self.models.len() {
                        self.selected = self.models.len().saturating_sub(1);
                    }
                }
                let summary = val["summary"].as_str().unwrap_or("已重新加载配置");
                surface.toast(LogLevel::Info, summary);
            }
            Err(err) => surface.toast(LogLevel::Error, &err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_models_state_with_pending_model_and_esc_passes_through() {
        let s = ModelsModalState {
            models: vec![
                ModelView {
                    name: "gpt-5".into(),
                    provider: "openai".into(),
                    id: None,
                    default: true,
                    context_length: Some(128_000),
                    max_output_tokens: 0,
                    input: vec![],
                    effort: vec!["low".into(), "high".into()],
                    context_label: None,
                },
                ModelView {
                    name: "claude".into(),
                    provider: "anthropic".into(),
                    id: None,
                    default: false,
                    context_length: Some(200_000),
                    max_output_tokens: 8192,
                    input: vec![],
                    effort: vec![],
                    context_label: None,
                },
            ],
            pending_model: Some("claude".into()),
            selected: 1,
            ..Default::default()
        };

        assert_eq!(s.title_text(), "模型 · 新会话预设（claude）");
        let items = s.build_list_items();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].label, "gpt-5 · 默认  (openai)");
        assert_eq!(items[1].label, "claude ✓  (anthropic)");
        let (provider, model_line) = s.detail_lines().expect("details present");
        assert_eq!(provider, "anthropic");
        assert!(model_line.contains("最大输出=8192"), "{model_line}");

        let mut s = s;
        assert!(matches!(
            s.on_key(&KeyEvent {
                code: "Esc".into(),
                modifiers: 0,
            }),
            KeyAction::Unhandled
        ));
    }
}
