//! Pure WIT `ride:ratatui@0.3.0` view controller for `ride-std-workspace` (`/models`).

use serde_json::{Value, json};

use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::host;
use crate::ride::ratatui::types::{
    Dimension, FlexDirection, Justify, KeyEvent, ListItem, LogLevel, RouteMode, SurfaceTone,
    TextAlign, TextSpan, TextWrap, Tone, UiEvent,
};

use super::super::{box_style, pad_hv, parse_opt_string, rpc_json, topic_set_json};
use super::model::{
    ActiveAgentModel, CLIENT_MODULE, ConfigView, ModelRecord, TOPIC_ACTIVE_AGENT,
    TOPIC_PENDING_MODEL, WORKSPACE_BUNDLE, WORKSPACE_MODULE, WorkspaceMeta,
};

pub struct ModelsState {
    mode: RouteMode,
    models: Vec<ModelRecord>,
    config: ConfigView,
    meta: WorkspaceMeta,
    active_agent_id: Option<String>,
    pending_model: Option<String>,
    agent_info: Option<ActiveAgentModel>,
    selected: usize,
}

impl Default for ModelsState {
    fn default() -> Self {
        Self {
            mode: RouteMode::Page,
            models: Vec::new(),
            config: ConfigView::default(),
            meta: WorkspaceMeta::default(),
            active_agent_id: None,
            pending_model: None,
            agent_info: None,
            selected: 0,
        }
    }
}

enum KeyAction {
    Unhandled,
    RedrawOnly,
    SelectModel,
    CycleEffort,
    ReloadConfig,
}

struct MountedDom {
    root: Node,
    header: Node,
    title: Node,
    count: Node,
    list: Node,
    divider: Node,
    details: Node,
    keybar: Node,
}

impl MountedDom {
    fn mount(surface: &Surface, bg: SurfaceTone) -> Self {
        let mut root_s = box_style(FlexDirection::Column);
        root_s.flex_grow = 1.0;
        root_s.bg = bg;
        let root = surface.create_box(&root_s);

        let mut hdr_s = box_style(FlexDirection::Row);
        hdr_s.justify_content = Justify::SpaceBetween;
        hdr_s.padding = pad_hv(1, 0);
        hdr_s.bg = bg;
        let header = surface.create_box(&hdr_s);

        let mut title_s = box_style(FlexDirection::Column);
        title_s.fg = Tone::Accent;
        title_s.bold = true;
        let title = surface.create_text("", TextWrap::Truncate, TextAlign::Left, &title_s);

        let mut count_s = box_style(FlexDirection::Column);
        count_s.fg = Tone::Muted;
        let count = surface.create_text("", TextWrap::Wrap, TextAlign::Left, &count_s);

        header.append_child(&title);
        header.append_child(&count);

        let mut list_s = box_style(FlexDirection::Column);
        list_s.flex_grow = 1.0;
        list_s.padding = pad_hv(1, 0);
        list_s.bg = bg;
        list_s.id = Some("models-list".into());
        let list = surface.create_list(&[], None, Some("config.json 中尚未配置模型。"), &list_s);

        let mut div_s = box_style(FlexDirection::Column);
        div_s.fg = Tone::Muted;
        let divider = surface.create_divider(None, false, &div_s);

        let mut det_s = box_style(FlexDirection::Column);
        det_s.height = Dimension::Cells(3);
        det_s.padding = pad_hv(2, 0);
        det_s.bg = bg;
        let details = surface.create_box(&det_s);

        let mut kb_s = box_style(FlexDirection::Column);
        kb_s.fg = Tone::Muted;
        let keybar = surface.create_text("", TextWrap::Truncate, TextAlign::Left, &kb_s);

        root.append_child(&header);
        root.append_child(&list);
        root.append_child(&divider);
        root.append_child(&details);
        root.append_child(&keybar);
        surface.set_root(&root);

        Self {
            root,
            header,
            title,
            count,
            list,
            divider,
            details,
            keybar,
        }
    }

    fn apply_bg(&self, bg: SurfaceTone) {
        let mut root_s = box_style(FlexDirection::Column);
        root_s.flex_grow = 1.0;
        root_s.bg = bg;
        self.root.set_style(&root_s);

        let mut hdr_s = box_style(FlexDirection::Row);
        hdr_s.justify_content = Justify::SpaceBetween;
        hdr_s.padding = pad_hv(1, 0);
        hdr_s.bg = bg;
        self.header.set_style(&hdr_s);

        let mut list_s = box_style(FlexDirection::Column);
        list_s.flex_grow = 1.0;
        list_s.padding = pad_hv(1, 0);
        list_s.bg = bg;
        list_s.id = Some("models-list".into());
        self.list.set_style(&list_s);

        let mut det_s = box_style(FlexDirection::Column);
        det_s.height = Dimension::Cells(3);
        det_s.padding = pad_hv(2, 0);
        det_s.bg = bg;
        self.details.set_style(&det_s);
        let _ = &self.divider;
    }

    fn sync(&self, surface: &Surface, state: &ModelsState) {
        self.apply_bg(state.surface_bg());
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
        if let Some((provider_label, base_url, model_info)) = state.provider_detail_lines() {
            for (prefix, val, val_tone, bold_val) in [
                ("服务商：", provider_label, Tone::Default, true),
                ("接口 URL：", base_url, Tone::Secondary, false),
                ("模型 ID：", model_info, Tone::Secondary, false),
            ] {
                let row = surface.create_rich_text(
                    &[
                        span(prefix, Tone::Muted, false),
                        span(&val, val_tone, bold_val),
                    ],
                    TextWrap::Truncate,
                    TextAlign::Left,
                    &box_style(FlexDirection::Column),
                );
                self.details.append_child(&row);
            }
        } else {
            let mut s = box_style(FlexDirection::Column);
            s.fg = Tone::Muted;
            let empty = surface.create_text("未选中服务商", TextWrap::Wrap, TextAlign::Left, &s);
            self.details.append_child(&empty);
        }

        let keybar = if state.mode == RouteMode::Modal {
            "  ↵ 切换模型   e 推理强度   r 重载   Esc 关闭"
        } else {
            "  ↵ 切换模型   e 推理强度   r 重载"
        };
        self.keybar
            .set_text(keybar, TextWrap::Truncate, TextAlign::Left);
    }
}

fn span(text: &str, fg: Tone, bold: bool) -> TextSpan {
    TextSpan {
        text: text.to_string(),
        fg,
        bg: SurfaceTone::Transparent,
        bold,
        italic: false,
        dim: false,
        underline: false,
    }
}

pub async fn run_surface(surface: Surface) {
    let mut state = ModelsState::default();
    let mut dom: Option<MountedDom> = None;
    let mut events = surface.events().await;
    while let Some(ev) = events.next().await {
        let mut focus_list = false;
        let handled = match ev {
            UiEvent::Mount(m) => {
                state.mode = m.mode;
                state.load_all();
                let mounted =
                    dom.get_or_insert_with(|| MountedDom::mount(&surface, state.surface_bg()));
                mounted.sync(&surface, &state);
                surface.focus(&mounted.list);
                true
            }
            UiEvent::Activate(_) => {
                state.load_all();
                focus_list = true;
                true
            }
            UiEvent::TopicChanged((topic, payload_json)) => {
                if topic == TOPIC_ACTIVE_AGENT {
                    state.active_agent_id = parse_opt_string(&payload_json);
                    state.load_agent_info();
                    true
                } else if topic == TOPIC_PENDING_MODEL {
                    state.pending_model = parse_opt_string(&payload_json);
                    true
                } else {
                    false
                }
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
                    state.select_current_model(&surface);
                    true
                } else {
                    false
                }
            }
            UiEvent::Key(key) => match state.on_key(&key) {
                KeyAction::Unhandled => false,
                KeyAction::RedrawOnly => true,
                KeyAction::SelectModel => {
                    state.select_current_model(&surface);
                    true
                }
                KeyAction::CycleEffort => {
                    state.cycle_effort(&surface);
                    true
                }
                KeyAction::ReloadConfig => {
                    state.reload_config(&surface);
                    true
                }
            },
            UiEvent::Resize(_) => true,
            _ => false,
        };
        if handled && let Some(mounted) = dom.as_ref() {
            mounted.sync(&surface, &state);
            if focus_list {
                surface.focus(&mounted.list);
            }
        }
        surface.commit();
        surface.ack(handled);
    }
}

impl ModelsState {
    fn surface_bg(&self) -> SurfaceTone {
        if self.mode == RouteMode::Modal {
            SurfaceTone::Elevated
        } else {
            SurfaceTone::Canvas
        }
    }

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
                None => "模型 · 服务商与配置".to_string(),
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
                let ctx_len = m
                    .context_length
                    .map(|c| format!("{}k", c / 1000))
                    .unwrap_or_else(|| "-".to_string());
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

    fn provider_detail_lines(&self) -> Option<(String, String, String)> {
        let model = self.models.get(self.selected)?;
        let provider = self.config.providers.get(&model.provider);
        let api_type = provider.map(|p| p.api_type.as_str()).unwrap_or("-");
        let base_url = provider.map(|p| p.base_url.as_str()).unwrap_or("-");
        let model_id = model.id.as_deref().unwrap_or(&model.name);
        let max_out = model
            .max_output_tokens
            .map(|v| v.to_string())
            .unwrap_or_else(|| "默认".to_string());
        Some((
            format!("{} ({api_type})", model.provider),
            base_url.to_string(),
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

    fn load_all(&mut self) {
        if let Ok((status, body)) = host::ext_http(
            WORKSPACE_BUNDLE,
            WORKSPACE_MODULE,
            "GET",
            "/models",
            &[],
            &[],
        ) && (200..300).contains(&status)
            && let Ok(models) = serde_json::from_slice::<Vec<ModelRecord>>(&body)
        {
            self.models = models;
        }
        if let Ok((status, body)) = host::ext_http(
            WORKSPACE_BUNDLE,
            WORKSPACE_MODULE,
            "GET",
            "/config",
            &[],
            &[],
        ) && (200..300).contains(&status)
            && let Ok(cfg) = serde_json::from_slice::<ConfigView>(&body)
        {
            self.config = cfg;
        }
        if let Ok((status, body)) =
            host::ext_http(WORKSPACE_BUNDLE, WORKSPACE_MODULE, "GET", "/meta", &[], &[])
            && (200..300).contains(&status)
            && let Ok(meta) = serde_json::from_slice::<WorkspaceMeta>(&body)
        {
            self.meta = meta;
        }
        if let Ok(Some(raw)) = host::topic_get(TOPIC_ACTIVE_AGENT) {
            self.active_agent_id = parse_opt_string(&raw);
        }
        if let Ok(Some(raw)) = host::topic_get(TOPIC_PENDING_MODEL) {
            self.pending_model = parse_opt_string(&raw);
        }
        self.load_agent_info();
        if self.selected >= self.models.len() {
            self.selected = self.models.len().saturating_sub(1);
        }
    }

    fn load_agent_info(&mut self) {
        self.agent_info = None;
        let Some(id) = self.active_agent_id.as_deref() else {
            return;
        };
        if let Ok(info) = rpc_json::<_, ActiveAgentModel>(
            WORKSPACE_BUNDLE,
            CLIENT_MODULE,
            &json!({ "op": "get_agent", "id": id }),
        ) {
            self.agent_info = Some(info);
        }
    }

    fn select_current_model(&mut self, surface: &Surface) {
        let Some(model) = self.models.get(self.selected).cloned() else {
            return;
        };
        if let Some(id) = self.active_agent_id.clone() {
            match rpc_json::<_, Value>(
                WORKSPACE_BUNDLE,
                CLIENT_MODULE,
                &json!({ "op": "set_model", "agent_id": id, "model": model.name }),
            ) {
                Ok(_) => {
                    self.load_agent_info();
                    surface.toast(LogLevel::Info, &format!("已切换模型为 {}", model.name));
                    if self.mode == RouteMode::Modal {
                        let _ = surface.close_modal();
                    }
                }
                Err(err) => surface.toast(LogLevel::Error, &err),
            }
        } else {
            self.pending_model = Some(model.name.clone());
            topic_set_json(surface, TOPIC_PENDING_MODEL, &model.name);
            surface.toast(LogLevel::Info, &format!("已预设新会话模型：{}", model.name));
            if self.mode == RouteMode::Modal {
                let _ = surface.close_modal();
            }
        }
    }

    fn cycle_effort(&mut self, surface: &Surface) {
        let Some(id) = self.active_agent_id.clone() else {
            surface.toast(LogLevel::Warn, "当前没有激活的会话，无法设置推理强度");
            return;
        };
        let efforts: &[String] = self
            .models
            .get(self.selected)
            .filter(|m| !m.effort.is_empty())
            .map(|m| m.effort.as_slice())
            .unwrap_or(&self.meta.efforts);
        if efforts.is_empty() {
            surface.toast(LogLevel::Warn, "该模型未配置推理强度选项");
            return;
        }
        let cur = self
            .agent_info
            .as_ref()
            .and_then(|a| a.effort.as_deref())
            .unwrap_or("");
        let idx = efforts
            .iter()
            .position(|e| e == cur)
            .map(|i| (i + 1) % efforts.len())
            .unwrap_or(0);
        let next = efforts[idx].clone();
        match rpc_json::<_, Value>(
            WORKSPACE_BUNDLE,
            CLIENT_MODULE,
            &json!({ "op": "set_effort", "agent_id": id, "effort": next }),
        ) {
            Ok(_) => {
                self.load_agent_info();
                surface.toast(LogLevel::Info, &format!("推理强度已设为 {next}"));
            }
            Err(err) => surface.toast(LogLevel::Error, &err),
        }
    }

    fn reload_config(&mut self, surface: &Surface) {
        match host::ext_http(
            WORKSPACE_BUNDLE,
            WORKSPACE_MODULE,
            "POST",
            "/config/reload",
            &[],
            &[],
        ) {
            Ok((status, _)) if (200..300).contains(&status) => {
                self.load_all();
                surface.toast(LogLevel::Info, "已重新加载 config.json");
            }
            Ok((status, body)) => {
                let msg = String::from_utf8_lossy(&body);
                surface.toast(LogLevel::Error, &format!("重载失败（{status}）：{msg}"));
            }
            Err(err) => surface.toast(LogLevel::Error, &err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::ProviderSummary;
    use super::*;

    #[test]
    fn renders_models_state_with_pending_model_and_esc_passes_through() {
        let mut s = ModelsState {
            mode: RouteMode::Modal,
            models: vec![
                ModelRecord {
                    name: "gpt-5".into(),
                    provider: "openai".into(),
                    default: true,
                    context_length: Some(128_000),
                    effort: vec!["low".into(), "high".into()],
                    ..Default::default()
                },
                ModelRecord {
                    name: "claude".into(),
                    provider: "anthropic".into(),
                    context_length: Some(200_000),
                    ..Default::default()
                },
            ],
            pending_model: Some("claude".into()),
            ..Default::default()
        };
        s.config.providers.insert(
            "openai".into(),
            ProviderSummary {
                api_type: "responses".into(),
                base_url: "https://api.example/v1".into(),
            },
        );

        assert_eq!(s.title_text(), "模型 · 新会话预设（claude）");
        let items = s.build_list_items();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].label, "gpt-5 · 默认  (openai)");
        assert_eq!(items[1].label, "claude ✓  (anthropic)");
        let (_, base_url, _) = s.provider_detail_lines().expect("details present");
        assert_eq!(base_url, "https://api.example/v1");
        assert!(matches!(
            s.on_key(&KeyEvent {
                code: "Esc".into(),
                modifiers: 0,
            }),
            KeyAction::Unhandled
        ));
    }
}
