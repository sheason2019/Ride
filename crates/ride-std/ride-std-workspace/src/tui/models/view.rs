//! `TuiView` implementation for `ride-std-workspace` (`/models`).

use std::cell::Cell;

use super::model::{
    ActiveAgentModel, CLIENT_MODULE, ConfigView, ModelRecord, TOPIC_ACTIVE_AGENT,
    TOPIC_PENDING_MODEL, WORKSPACE_BUNDLE, WORKSPACE_MODULE, WorkspaceMeta,
};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ride_tui_sdk::host_api;
use ride_tui_sdk::types::{KeyEvent, LogLevel, RouteMode, TuiEvent};
use ride_tui_sdk::view::{RenderContext, TuiView};
use ride_tui_widgets::glass_list::{GlassList, GlassRow};
use ride_tui_widgets::text::{blank_line_bg, clip_display_width};
use ride_tui_widgets::theme::WidgetTheme;
use serde_json::{Value, json};

#[derive(Default)]
pub struct ModelsView {
    mode: RouteMode,
    theme: WidgetTheme,
    models: Vec<ModelRecord>,
    config: ConfigView,
    meta: WorkspaceMeta,
    active_agent_id: Option<String>,
    pending_model: Option<String>,
    agent_info: Option<ActiveAgentModel>,
    selected: usize,
    top: Cell<usize>,
}

impl TuiView for ModelsView {
    fn handle_event(&mut self, event: TuiEvent) -> Result<bool, String> {
        match event {
            TuiEvent::Mount { mode, theme, .. } => {
                self.mode = mode;
                self.theme = WidgetTheme::from_palette(&theme);
                self.load_all();
                Ok(true)
            }
            TuiEvent::Activate(_) => {
                self.load_all();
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
                    self.load_agent_info();
                    return Ok(true);
                }
                if topic == TOPIC_PENDING_MODEL {
                    self.pending_model = parse_opt_string(&payload_json);
                    return Ok(true);
                }
                Ok(false)
            }
            TuiEvent::Key(key) => Ok(self.on_key(&key)),
            TuiEvent::Resize(_) => Ok(true),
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
        let buf = frame.buffer_mut();
        self.render_models_list(buf, chunks[0]);
        self.render_provider_details(buf, chunks[1]);
        Ok(())
    }
}

impl ModelsView {
    fn surface_bg(&self) -> Color {
        if self.mode == RouteMode::Modal {
            self.theme.surface_elevated
        } else {
            self.theme.bg
        }
    }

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
            self.active_agent_id = parse_opt_string(&raw);
        }
        if let Ok(Some(raw)) = host_api::topic_get(TOPIC_PENDING_MODEL) {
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
                    host_api::toast(LogLevel::Info, &format!("已切换模型为 {}", model.name));
                    if self.mode == RouteMode::Modal {
                        let _ = host_api::close_modal();
                    }
                }
                Err(err) => host_api::toast(LogLevel::Error, &err),
            }
        } else {
            self.pending_model = Some(model.name.clone());
            let _ = host_api::topic_set_json(TOPIC_PENDING_MODEL, &model.name);
            host_api::toast(LogLevel::Info, &format!("已预设新会话模型：{}", model.name));
            if self.mode == RouteMode::Modal {
                let _ = host_api::close_modal();
            }
        }
    }

    fn cycle_effort(&mut self) {
        let Some(id) = self.active_agent_id.clone() else {
            host_api::toast(LogLevel::Warn, "当前没有激活的会话，无法设置推理强度");
            return;
        };
        let efforts: &[String] = self
            .models
            .get(self.selected)
            .filter(|m| !m.effort.is_empty())
            .map(|m| m.effort.as_slice())
            .unwrap_or(&self.meta.efforts);
        if efforts.is_empty() {
            host_api::toast(LogLevel::Warn, "该模型未配置推理强度选项");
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
                host_api::toast(LogLevel::Info, &format!("推理强度已设为 {next}"));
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
                host_api::toast(LogLevel::Info, "已重新加载 config.json");
            }
            Ok((status, body)) => {
                let msg = String::from_utf8_lossy(&body);
                host_api::toast(LogLevel::Error, &format!("重载失败（{status}）：{msg}"));
            }
            Err(err) => host_api::toast(LogLevel::Error, &err),
        }
    }

    fn render_models_list(&self, buf: &mut Buffer, area: Rect) {
        let bg = self.surface_bg();
        let active_model = self
            .agent_info
            .as_ref()
            .and_then(|a| a.model.as_deref())
            .or(self.pending_model.as_deref());
        let rows: Vec<GlassRow> = self
            .models
            .iter()
            .map(|m| {
                let is_active = active_model == Some(m.name.as_str());
                let ctx = m
                    .context_length
                    .map(|c| format!("{}k", c / 1000))
                    .unwrap_or_else(|| "-".to_string());
                let eff = if m.effort.is_empty() {
                    String::new()
                } else {
                    format!(" · [{}]", m.effort.join(","))
                };
                let mut primary = vec![Span::styled(
                    m.name.clone(),
                    Style::new()
                        .fg(if is_active {
                            self.theme.accent
                        } else {
                            self.theme.fg
                        })
                        .bg(bg),
                )];
                if is_active {
                    primary.push(Span::styled(
                        " ✓",
                        Style::new().fg(self.theme.accent).bg(bg),
                    ));
                } else if m.default {
                    primary.push(Span::styled(
                        " · 默认",
                        Style::new().fg(self.theme.muted).bg(bg),
                    ));
                }
                primary.push(Span::styled(
                    format!("  ({})", m.provider),
                    Style::new().fg(self.theme.muted).bg(bg),
                ));
                GlassRow::new(primary).right(vec![Span::styled(
                    format!("ctx {ctx}{eff}"),
                    Style::new().fg(self.theme.muted).bg(bg),
                )])
            })
            .collect();

        let title = match &self.agent_info {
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
        };
        let keybar: &[(&str, &str)] = if self.mode == RouteMode::Modal {
            &[
                ("↵", "切换模型"),
                ("e", "推理强度"),
                ("r", "重载"),
                ("Esc", "关闭"),
            ]
        } else {
            &[("↵", "切换模型"), ("e", "推理强度"), ("r", "重载")]
        };
        let list = GlassList {
            title: Some(&title),
            title_right: vec![Span::styled(
                format!("{} 个模型", self.models.len()),
                Style::new().fg(self.theme.muted).bg(bg),
            )],
            rows: &rows,
            selected: self.selected,
            top: &self.top,
            empty: "config.json 中尚未配置模型。",
            keybar,
            theme: self.theme,
            surface_bg: bg,
        };
        list.render(buf, area);
    }

    fn render_provider_details(&self, buf: &mut Buffer, area: Rect) {
        let bg = self.surface_bg();
        let w = area.width as usize;
        for dy in 0..area.height {
            buf.set_line(area.x, area.y + dy, &blank_line_bg(w, bg), area.width);
        }
        buf.set_stringn(
            area.x,
            area.y,
            "─".repeat(w),
            w,
            Style::new().fg(self.theme.border).bg(bg),
        );
        let Some(model) = self.models.get(self.selected) else {
            buf.set_stringn(
                area.x,
                area.y + 1,
                "  未选中服务商",
                w,
                Style::new().fg(self.theme.muted).bg(bg),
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
            .unwrap_or_else(|| "默认".to_string());

        let lines = [
            Line::from(vec![
                Span::styled("  服务商：", Style::new().fg(self.theme.muted).bg(bg)),
                Span::styled(
                    format!("{} ({api_type})", model.provider),
                    Style::new().fg(self.theme.fg).bg(bg).bold(),
                ),
            ]),
            Line::from(vec![
                Span::styled("  接口 URL：", Style::new().fg(self.theme.muted).bg(bg)),
                Span::styled(
                    clip_display_width(base_url, w.saturating_sub(12)),
                    Style::new().fg(self.theme.fg_secondary).bg(bg),
                ),
            ]),
            Line::from(vec![
                Span::styled("  模型 ID：", Style::new().fg(self.theme.muted).bg(bg)),
                Span::styled(
                    format!("{model_id} · 最大输出={max_out}"),
                    Style::new().fg(self.theme.fg_secondary).bg(bg),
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

fn parse_opt_string(payload_json: &str) -> Option<String> {
    serde_json::from_str::<Option<String>>(payload_json)
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::super::model::ProviderSummary;
    use super::*;
    use ride_tui_sdk::types::ThemePalette;

    #[test]
    fn renders_borderless_glass_list_with_pending_model_in_light_theme() {
        let mut v = ModelsView {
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
        v.config.providers.insert(
            "openai".into(),
            ProviderSummary {
                api_type: "responses".into(),
                base_url: "https://api.example/v1".into(),
            },
        );
        v.theme = WidgetTheme::from_palette(&ThemePalette {
            is_light: true,
            bg: 0x00F6F6F6,
            surface_elevated: 0x00ECEDF1,
            fg: 0x001E2028,
            ..Default::default()
        });

        let area = Rect::new(0, 0, 72, 12);
        let mut buf = Buffer::empty(area);
        let chunks = Layout::vertical([Constraint::Min(5), Constraint::Length(5)]).split(area);
        v.render_models_list(&mut buf, chunks[0]);
        v.render_provider_details(&mut buf, chunks[1]);

        let text = ride_tui_widgets::text::buffer_plain_text(&buf, area);
        let lines: Vec<&str> = text.lines().collect();
        assert!(text.contains("模型 · 新会话预设（claude）"), "{text}");
        assert!(lines[1].starts_with("┃ gpt-5 · 默认"), "{text}");
        assert!(lines[2].starts_with("  claude ✓"), "{text}");
        assert!(!text.contains('╭') && !text.contains('│'));
        assert_eq!(buf[(0, 7)].style().bg, Some(v.theme.surface_elevated));
        assert!(!v.on_key(&KeyEvent {
            code: "Esc".into(),
            modifiers: 0,
        }));
    }
}
