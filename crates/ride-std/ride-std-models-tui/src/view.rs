//! `TuiView` implementation for `ride-std-models-tui` (`/models`).

use std::cell::Cell;

use crate::model::{
    ActiveAgentModel, CLIENT_MODULE, ConfigView, ModelRecord, TOPIC_ACTIVE_AGENT, WORKSPACE_BUNDLE,
    WORKSPACE_MODULE, WorkspaceMeta,
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
};
use ride_tui_sdk::{
    host_api,
    types::{KeyEvent, LogLevel, RouteMode, TuiEvent},
    view::{RenderContext, TuiView},
};
use ride_tui_widgets::{
    framed_list::{FramedList, Item, Row},
    theme::{BG, BORDER_FG, MUTED_FG, RIDE_ORANGE, TEXT_FG},
};
use serde_json::{Value, json};

#[derive(Default)]
pub struct ModelsView {
    mode: RouteMode,
    models: Vec<ModelRecord>,
    config: ConfigView,
    meta: WorkspaceMeta,
    active_agent_id: Option<String>,
    agent_info: Option<ActiveAgentModel>,
    selected: usize,
    top: Cell<usize>,
}

impl TuiView for ModelsView {
    fn handle_event(&mut self, event: TuiEvent) -> Result<bool, String> {
        match event {
            TuiEvent::Mount { mode, .. } => {
                self.mode = mode;
                self.load_all();
                Ok(true)
            }
            TuiEvent::Activate(_) => {
                self.load_all();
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
                    self.load_agent_info();
                    return Ok(true);
                }
                Ok(false)
            }
            TuiEvent::Key(key) => Ok(self.on_key(&key)),
            TuiEvent::Resize(_) | TuiEvent::ThemeChanged(_) => Ok(true),
            TuiEvent::Deactivate
            | TuiEvent::Paste(_)
            | TuiEvent::Mouse(_)
            | TuiEvent::StreamData { .. }
            | TuiEvent::Tick(_) => Ok(false),
        }
    }

    fn render(&mut self, frame: &mut Frame, ctx: &mut RenderContext) -> Result<(), String> {
        ctx.capturing_text_input = false;
        let area = frame.area();
        if area.width < 20 || area.height < 8 {
            return Ok(());
        }
        let chunks = Layout::vertical([Constraint::Min(5), Constraint::Length(5)]).split(area);
        self.render_models_list(frame.buffer_mut(), chunks[0]);
        self.render_provider_details(frame.buffer_mut(), chunks[1]);
        Ok(())
    }
}

impl ModelsView {
    fn load_all(&mut self) {
        if let Ok((status, body)) = host_api::ext_http(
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
        if let Ok((status, body)) = host_api::ext_http(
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
            host_api::ext_http(WORKSPACE_BUNDLE, WORKSPACE_MODULE, "GET", "/meta", &[], &[])
            && (200..300).contains(&status)
            && let Ok(meta) = serde_json::from_slice::<WorkspaceMeta>(&body)
        {
            self.meta = meta;
        }
        if let Ok(Some(raw)) = host_api::topic_get(TOPIC_ACTIVE_AGENT) {
            self.active_agent_id = serde_json::from_str::<Option<String>>(&raw)
                .ok()
                .flatten()
                .filter(|s| !s.is_empty());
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
        if let Ok(info) = host_api::rpc_call_json::<_, ActiveAgentModel>(
            WORKSPACE_BUNDLE,
            CLIENT_MODULE,
            "kernel::module_rpc",
            &json!({ "op": "get_agent", "id": id }),
        ) {
            self.agent_info = Some(info);
        }
    }

    fn on_key(&mut self, key: &KeyEvent) -> bool {
        match key.code.as_str() {
            "Up" | "k" => {
                self.selected = self.selected.saturating_sub(1);
                true
            }
            "Down" | "j" => {
                if self.selected + 1 < self.models.len() {
                    self.selected += 1;
                }
                true
            }
            "Enter" => {
                self.select_current_model();
                true
            }
            "e" => {
                self.cycle_effort();
                true
            }
            "r" => {
                self.reload_config();
                true
            }
            _ => false,
        }
    }

    fn select_current_model(&mut self) {
        let Some(model) = self.models.get(self.selected).cloned() else {
            return;
        };
        if let Some(id) = self.active_agent_id.clone() {
            match host_api::rpc_call_json::<_, Value>(
                WORKSPACE_BUNDLE,
                CLIENT_MODULE,
                "kernel::module_rpc",
                &json!({ "op": "set_model", "agent_id": id, "model": model.name }),
            ) {
                Ok(_) => {
                    self.load_agent_info();
                    host_api::toast(LogLevel::Info, &format!("Model switched to {}", model.name));
                    if self.mode == RouteMode::Modal {
                        let _ = host_api::close_modal();
                    }
                }
                Err(err) => host_api::toast(LogLevel::Error, &err),
            }
        } else {
            host_api::toast(
                LogLevel::Info,
                &format!("Selected {} (open/start an agent to bind)", model.name),
            );
            if self.mode == RouteMode::Modal {
                let _ = host_api::close_modal();
            }
        }
    }

    fn cycle_effort(&mut self) {
        let Some(id) = self.active_agent_id.clone() else {
            host_api::toast(LogLevel::Warn, "No active agent to set effort on");
            return;
        };
        let efforts: &[String] = self
            .models
            .get(self.selected)
            .filter(|m| !m.effort.is_empty())
            .map(|m| m.effort.as_slice())
            .unwrap_or(&self.meta.efforts);
        if efforts.is_empty() {
            host_api::toast(LogLevel::Warn, "No efforts configured for this model");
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
        match host_api::rpc_call_json::<_, Value>(
            WORKSPACE_BUNDLE,
            CLIENT_MODULE,
            "kernel::module_rpc",
            &json!({ "op": "set_effort", "agent_id": id, "effort": next }),
        ) {
            Ok(_) => {
                self.load_agent_info();
                host_api::toast(LogLevel::Info, &format!("Effort set to {next}"));
            }
            Err(err) => host_api::toast(LogLevel::Error, &err),
        }
    }

    fn reload_config(&mut self) {
        match host_api::ext_http(
            WORKSPACE_BUNDLE,
            WORKSPACE_MODULE,
            "POST",
            "/config/reload",
            &[],
            &[],
        ) {
            Ok((status, _)) if (200..300).contains(&status) => {
                self.load_all();
                host_api::toast(LogLevel::Info, "Reloaded config.json");
            }
            Ok((status, body)) => {
                let msg = String::from_utf8_lossy(&body);
                host_api::toast(LogLevel::Error, &format!("Reload failed ({status}): {msg}"));
            }
            Err(err) => host_api::toast(LogLevel::Error, &err),
        }
    }

    fn render_models_list(&self, buf: &mut ratatui::buffer::Buffer, area: Rect) {
        let active_model = self.agent_info.as_ref().and_then(|a| a.model.as_deref());
        let items: Vec<Item> = self
            .models
            .iter()
            .map(|m| {
                let is_active = active_model == Some(m.name.as_str());
                let mark = if is_active {
                    "● "
                } else if m.default {
                    "★ "
                } else {
                    "  "
                };
                let ctx = m
                    .context_length
                    .map(|c| format!("{}k", c / 1000))
                    .unwrap_or_else(|| "-".to_string());
                let eff = if m.effort.is_empty() {
                    String::new()
                } else {
                    format!(" · [{}]", m.effort.join(","))
                };
                vec![
                    Row::new(vec![
                        Span::styled(mark, Style::new().fg(RIDE_ORANGE).bg(BG)),
                        Span::styled(
                            m.name.clone(),
                            Style::new()
                                .fg(if is_active { RIDE_ORANGE } else { TEXT_FG })
                                .bg(BG)
                                .bold(),
                        ),
                        Span::styled(
                            format!("  ({})", m.provider),
                            Style::new().fg(MUTED_FG).bg(BG),
                        ),
                    ])
                    .right(vec![Span::styled(
                        format!("ctx {ctx}{eff}"),
                        Style::new().fg(MUTED_FG).bg(BG),
                    )]),
                ]
            })
            .collect();

        let title = match &self.agent_info {
            Some(a) => format!(
                "Models · {} ({}/{})",
                a.name,
                a.model.as_deref().unwrap_or("default"),
                a.effort.as_deref().unwrap_or("-")
            ),
            None => "Models · Providers & Configuration".to_string(),
        };
        let list = FramedList {
            title: &title,
            items: &items,
            selected: self.selected,
            top: &self.top,
            empty: "No models configured in config.json.",
            hint: "Enter switch model · e cycle effort · r reload config.json",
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

    fn render_provider_details(&self, buf: &mut ratatui::buffer::Buffer, area: Rect) {
        buf.set_stringn(
            area.x,
            area.y,
            "─".repeat(area.width as usize),
            area.width as usize,
            Style::new().fg(BORDER_FG).bg(BG),
        );
        let Some(model) = self.models.get(self.selected) else {
            buf.set_stringn(
                area.x,
                area.y + 1,
                "  No provider selected",
                area.width as usize,
                Style::new().fg(MUTED_FG).bg(BG),
            );
            return;
        };
        let provider = self.config.providers.get(&model.provider);
        let api_type = provider.map(|p| p.api_type.as_str()).unwrap_or("-");
        let base_url = provider.map(|p| p.base_url.as_str()).unwrap_or("-");
        let model_id = model.id.as_deref().unwrap_or(&model.name);
        let max_out = model
            .max_output_tokens
            .map(|v| v.to_string())
            .unwrap_or_else(|| "default".to_string());

        let lines = [
            Line::from(vec![
                Span::styled("  Provider: ", Style::new().fg(MUTED_FG).bg(BG)),
                Span::styled(
                    format!("{} ({api_type})", model.provider),
                    Style::new().fg(TEXT_FG).bg(BG).bold(),
                ),
            ]),
            Line::from(vec![
                Span::styled("  Endpoint: ", Style::new().fg(MUTED_FG).bg(BG)),
                Span::styled(base_url.to_string(), Style::new().fg(TEXT_FG).bg(BG)),
            ]),
            Line::from(vec![
                Span::styled("  Model ID: ", Style::new().fg(MUTED_FG).bg(BG)),
                Span::styled(
                    format!("{model_id} · max_output={max_out}"),
                    Style::new().fg(TEXT_FG).bg(BG),
                ),
            ]),
        ];
        for (i, line) in lines.iter().enumerate() {
            let y = area.y + 1 + i as u16;
            if y < area.y + area.height {
                buf.set_line(area.x, y, line, area.width);
            }
        }
    }
}
