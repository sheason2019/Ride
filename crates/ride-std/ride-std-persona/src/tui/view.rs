//! `TuiView` implementation for `ride-std-persona` (`/persona`).

use std::cell::Cell;

use super::editor_pane::{PersonaEditorState, render_persona_editor};
use super::model::{
    AgentSelf, PERSONA_BUNDLE, PERSONA_MODULE, PRESETS, PersonaDraft, TOPIC_ACTIVE_AGENT,
};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ride_tui_sdk::host_api;
use ride_tui_sdk::types::{KeyEvent, LogLevel, RouteMode, TuiEvent};
use ride_tui_sdk::view::{RenderContext, TuiView};
use ride_tui_widgets::editor::Editor;
use ride_tui_widgets::glass_list::{GlassList, GlassRow};
use ride_tui_widgets::markdown::render_lines_at;
use ride_tui_widgets::text::{blank_line_bg, clip_display_width};
use ride_tui_widgets::theme::{MarkdownTheme, WidgetTheme};
use serde_json::{Value, json};

#[derive(Default)]
pub struct PersonaView {
    mode: RouteMode,
    theme: WidgetTheme,
    agent_id: Option<String>,
    profile: Option<AgentSelf>,
    preset_idx: usize,
    preset_top: Cell<usize>,
    editing: bool,
    active_field: usize,
    name_ed: Editor,
    desc_ed: Editor,
    body_ed: Editor,
}

impl TuiView for PersonaView {
    fn handle_event(&mut self, event: TuiEvent) -> Result<bool, String> {
        match event {
            TuiEvent::Mount {
                params_json,
                mode,
                theme,
                ..
            } => {
                self.mode = mode;
                self.theme = WidgetTheme::from_palette(&theme);
                self.resolve_agent(params_json.as_deref());
                self.load_profile();
                Ok(true)
            }
            TuiEvent::Activate(params_json) => {
                self.resolve_agent(params_json.as_deref());
                self.load_profile();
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
                    let next = serde_json::from_str::<Option<String>>(&payload_json)
                        .ok()
                        .flatten()
                        .filter(|s| !s.is_empty());
                    if next != self.agent_id {
                        self.agent_id = next;
                        self.editing = false;
                        self.load_profile();
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            TuiEvent::Key(key) => Ok(self.on_key(&key)),
            TuiEvent::Paste(text) => {
                if self.editing && !text.is_empty() {
                    self.current_editor_mut().insert(&text);
                    self.save_draft();
                    return Ok(true);
                }
                Ok(false)
            }
            TuiEvent::Resize(_) => Ok(true),
            TuiEvent::Deactivate
            | TuiEvent::Mouse(_)
            | TuiEvent::StreamData { .. }
            | TuiEvent::Tick(_) => Ok(false),
        }
    }

    fn render(&mut self, frame: &mut Frame, ctx: &mut RenderContext) -> Result<(), String> {
        ctx.capturing_text_input = self.editing;
        let area = frame.area();
        if area.width < 20 || area.height < 8 {
            return Ok(());
        }
        let bg = self.surface_bg();

        if self.agent_id.is_none() {
            let buf = frame.buffer_mut();
            let w = area.width as usize;
            for dy in 0..area.height {
                buf.set_line(area.x, area.y + dy, &blank_line_bg(w, bg), area.width);
            }
            buf.set_stringn(
                area.x + 2,
                area.y + area.height / 2,
                "未选择当前会话。请先打开工作区选择或新建会话。",
                w.saturating_sub(4),
                Style::new().fg(self.theme.muted).bg(bg),
            );
            return Ok(());
        }

        if self.editing {
            if let Some(pos) = render_persona_editor(
                frame.buffer_mut(),
                area,
                &self.theme,
                bg,
                PersonaEditorState {
                    active_field: self.active_field,
                    name_ed: &self.name_ed,
                    desc_ed: &self.desc_ed,
                    body_ed: &mut self.body_ed,
                },
            ) {
                frame.set_cursor_position(pos);
            }
            return Ok(());
        }

        let chunks = Layout::vertical([Constraint::Min(6), Constraint::Length(8)]).split(area);
        let buf = frame.buffer_mut();
        self.render_profile_preview(buf, chunks[0]);
        self.render_presets(buf, chunks[1]);
        Ok(())
    }
}

impl PersonaView {
    fn surface_bg(&self) -> Color {
        if self.mode == RouteMode::Modal {
            self.theme.surface_elevated
        } else {
            self.theme.bg
        }
    }

    fn resolve_agent(&mut self, params_json: Option<&str>) {
        if let Some(raw) = params_json
            && let Ok(val) = serde_json::from_str::<Value>(raw)
            && let Some(id) = val.get("agentId").and_then(Value::as_str)
            && !id.is_empty()
        {
            self.agent_id = Some(id.to_string());
            return;
        }
        if let Ok(Some(raw)) = host_api::topic_get(TOPIC_ACTIVE_AGENT)
            && let Ok(id) = serde_json::from_str::<Option<String>>(&raw)
        {
            self.agent_id = id.filter(|s| !s.is_empty());
        }
    }

    fn load_profile(&mut self) {
        self.profile = None;
        let Some(id) = self.agent_id.clone() else {
            return;
        };
        let path = format!("/agents/{id}/self");
        if let Ok((status, body)) =
            host_api::ext_http(PERSONA_BUNDLE, PERSONA_MODULE, "GET", &path, &[], &[])
            && (200..300).contains(&status)
            && let Ok(profile) = serde_json::from_slice::<AgentSelf>(&body)
        {
            self.name_ed.set_text(profile.name.clone());
            self.desc_ed
                .set_text(profile.description.clone().unwrap_or_default());
            self.body_ed.set_text(
                profile
                    .persona
                    .as_ref()
                    .map(|p| p.text.clone())
                    .unwrap_or_default(),
            );
            self.profile = Some(profile);
        }
        if let Ok(Some(raw)) = host_api::storage_get(&format!("persona:draft:{id}"))
            && let Ok(draft) = serde_json::from_str::<PersonaDraft>(&raw)
        {
            self.name_ed.set_text(draft.name);
            self.desc_ed.set_text(draft.description);
            self.body_ed.set_text(draft.text);
        }
    }

    fn save_draft(&self) {
        let Some(id) = self.agent_id.as_deref() else {
            return;
        };
        let draft = PersonaDraft {
            name: self.name_ed.input.clone(),
            description: self.desc_ed.input.clone(),
            text: self.body_ed.input.clone(),
        };
        if let Ok(json) = serde_json::to_string(&draft) {
            let _ = host_api::storage_set(&format!("persona:draft:{id}"), &json);
        }
    }

    fn clear_draft(&self) {
        if let Some(id) = self.agent_id.as_deref() {
            let _ = host_api::storage_remove(&format!("persona:draft:{id}"));
        }
    }

    fn current_editor_mut(&mut self) -> &mut Editor {
        match self.active_field {
            0 => &mut self.name_ed,
            1 => &mut self.desc_ed,
            _ => &mut self.body_ed,
        }
    }

    fn on_key(&mut self, key: &KeyEvent) -> bool {
        if self.agent_id.is_none() {
            return false;
        }
        if self.editing {
            return self.on_edit_key(key);
        }
        match key.code.as_str() {
            "Up" | "k" => {
                self.preset_idx = self.preset_idx.saturating_sub(1);
                true
            }
            "Down" | "j" => {
                if self.preset_idx + 1 < PRESETS.len() {
                    self.preset_idx += 1;
                }
                true
            }
            "e" => {
                self.editing = true;
                self.active_field = 2;
                true
            }
            "Enter" => {
                self.apply_selected_preset();
                true
            }
            "r" => {
                self.load_profile();
                true
            }
            _ => false,
        }
    }

    fn on_edit_key(&mut self, key: &KeyEvent) -> bool {
        if key.has_ctrl() && key.code == "s" {
            self.save_profile(None);
            return true;
        }
        match key.code.as_str() {
            "Esc" => {
                self.editing = false;
                self.clear_draft();
                true
            }
            "Tab" => {
                self.active_field = (self.active_field + 1) % 3;
                true
            }
            "Enter" => {
                if self.active_field == 2 {
                    self.body_ed.insert("\n");
                } else {
                    self.active_field = (self.active_field + 1) % 3;
                }
                self.save_draft();
                true
            }
            "Backspace" if key.has_ctrl() || key.has_alt() => {
                self.current_editor_mut().delete_word_left();
                self.save_draft();
                true
            }
            "Backspace" if key.has_super() => {
                self.current_editor_mut().delete_to_line_start();
                self.save_draft();
                true
            }
            "Backspace" => {
                self.current_editor_mut().backspace();
                self.save_draft();
                true
            }
            "w" if key.has_ctrl() => {
                self.current_editor_mut().delete_word_left();
                self.save_draft();
                true
            }
            "u" if key.has_ctrl() => {
                self.current_editor_mut().delete_to_line_start();
                self.save_draft();
                true
            }
            "a" if key.has_ctrl() => {
                self.current_editor_mut().move_line_start();
                true
            }
            "e" if key.has_ctrl() => {
                self.current_editor_mut().move_line_end();
                true
            }
            "Left" => {
                self.current_editor_mut().move_left();
                true
            }
            "Right" => {
                self.current_editor_mut().move_right();
                true
            }
            "Up" => {
                self.current_editor_mut().move_up();
                true
            }
            "Down" => {
                self.current_editor_mut().move_down();
                true
            }
            ch if !key.has_ctrl() && !key.has_alt() && ch.chars().count() == 1 => {
                self.current_editor_mut().insert(ch);
                self.save_draft();
                true
            }
            _ => false,
        }
    }

    fn apply_selected_preset(&mut self) {
        if self.preset_idx == 0 {
            if self.mode == RouteMode::Modal {
                let _ = host_api::close_modal();
            }
            return;
        }
        if let Some(preset) = PRESETS.get(self.preset_idx) {
            self.save_profile(Some(preset.body));
        }
    }

    fn save_profile(&mut self, override_text: Option<&str>) {
        let Some(id) = self.agent_id.clone() else {
            return;
        };
        let text = override_text.unwrap_or(&self.body_ed.input).to_string();
        let body = json!({
            "name": self.name_ed.input.trim(),
            "description": self.desc_ed.input.trim(),
            "text": text,
        });
        let path = format!("/agents/{id}/self");
        let raw_body = serde_json::to_vec(&body).unwrap_or_default();
        match host_api::ext_http(PERSONA_BUNDLE, PERSONA_MODULE, "PUT", &path, &[], &raw_body) {
            Ok((status, resp)) if (200..300).contains(&status) => {
                if let Ok(updated) = serde_json::from_slice::<AgentSelf>(&resp) {
                    self.body_ed.set_text(
                        updated
                            .persona
                            .as_ref()
                            .map(|p| p.text.clone())
                            .unwrap_or_default(),
                    );
                    self.profile = Some(updated);
                }
                self.editing = false;
                self.clear_draft();
                host_api::toast(LogLevel::Info, "人设已更新");
                if self.mode == RouteMode::Modal {
                    let _ = host_api::close_modal();
                }
            }
            Ok((status, resp)) => {
                let msg = String::from_utf8_lossy(&resp);
                host_api::toast(LogLevel::Error, &format!("保存失败（{status}）：{msg}"));
            }
            Err(err) => host_api::toast(LogLevel::Error, &err),
        }
    }

    fn render_profile_preview(&self, buf: &mut Buffer, area: Rect) {
        let bg = self.surface_bg();
        let w = area.width as usize;
        for dy in 0..area.height {
            buf.set_line(area.x, area.y + dy, &blank_line_bg(w, bg), area.width);
        }
        let name = self
            .profile
            .as_ref()
            .map(|p| p.name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("会话");
        let desc = self
            .profile
            .as_ref()
            .and_then(|p| p.description.as_deref())
            .filter(|s| !s.is_empty())
            .unwrap_or("（无简介）");
        let desc_budget = w.saturating_sub(12 + name.len());
        buf.set_line(
            area.x,
            area.y,
            &Line::from(vec![
                Span::styled(
                    "  人设 · ",
                    Style::new().fg(self.theme.accent).bg(bg).bold(),
                ),
                Span::styled(
                    name.to_string(),
                    Style::new().fg(self.theme.fg).bg(bg).bold(),
                ),
                Span::styled(
                    format!(" — {}", clip_display_width(desc, desc_budget)),
                    Style::new().fg(self.theme.muted).bg(bg),
                ),
            ]),
            area.width,
        );
        buf.set_stringn(
            area.x,
            area.y + 1,
            "─".repeat(w),
            w,
            Style::new().fg(self.theme.border).bg(bg),
        );
        let persona_text = self
            .profile
            .as_ref()
            .and_then(|p| p.persona.as_ref())
            .map(|p| p.text.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("_暂未设置人设指令。按 `e` 编写自定义人设，或在下方选择预设。_");
        let md_theme = MarkdownTheme {
            bg,
            ..self.theme.markdown_normal()
        };
        let lines = render_lines_at(persona_text, w.max(8), md_theme, 2);
        for (i, line) in lines
            .into_iter()
            .take(area.height.saturating_sub(2) as usize)
            .enumerate()
        {
            buf.set_line(area.x, area.y + 2 + i as u16, &line, area.width);
        }
    }

    fn render_presets(&self, buf: &mut Buffer, area: Rect) {
        let bg = self.surface_bg();
        let rows: Vec<GlassRow> = PRESETS
            .iter()
            .map(|p| {
                GlassRow::new(vec![Span::styled(
                    p.title.to_string(),
                    Style::new().fg(self.theme.fg).bg(bg),
                )])
                .right(vec![Span::styled(
                    p.summary.to_string(),
                    Style::new().fg(self.theme.muted).bg(bg),
                )])
            })
            .collect();
        let keybar: &[(&str, &str)] = if self.mode == RouteMode::Modal {
            &[
                ("↵", "应用预设"),
                ("e", "编辑"),
                ("r", "刷新"),
                ("Esc", "关闭"),
            ]
        } else {
            &[("↵", "应用预设"), ("e", "编辑"), ("r", "刷新")]
        };
        let list = GlassList {
            title: Some("预设与操作"),
            title_right: Vec::new(),
            rows: &rows,
            selected: self.preset_idx,
            top: &self.preset_top,
            empty: "暂无预设",
            keybar,
            theme: self.theme,
            surface_bg: bg,
        };
        list.render(buf, area);
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::PersonaText;
    use super::*;
    use ride_tui_sdk::types::ThemePalette;

    fn key(code: &str) -> KeyEvent {
        KeyEvent {
            code: code.into(),
            modifiers: 0,
        }
    }

    #[test]
    fn adaptive_light_theme_renders_borderless_and_edit_esc_stays_in_modal() {
        let mut v = PersonaView {
            mode: RouteMode::Modal,
            agent_id: Some("a1".into()),
            profile: Some(AgentSelf {
                agent_id: "a1".into(),
                name: "主会话".into(),
                description: Some("Rust 架构师".into()),
                persona: Some(PersonaText {
                    text: "保持简洁。".into(),
                    updated_at: None,
                }),
            }),
            ..Default::default()
        };
        v.theme = WidgetTheme::from_palette(&ThemePalette {
            is_light: true,
            bg: 0x00F6F6F6,
            surface_elevated: 0x00ECEDF1,
            fg: 0x001E2028,
            ..Default::default()
        });

        let area = Rect::new(0, 0, 72, 14);
        let mut buf = Buffer::empty(area);
        let chunks = Layout::vertical([Constraint::Min(6), Constraint::Length(8)]).split(area);
        v.render_profile_preview(&mut buf, chunks[0]);
        v.render_presets(&mut buf, chunks[1]);

        let text = ride_tui_widgets::text::buffer_plain_text(&buf, area);
        assert!(text.contains("人设 · 主会话"), "{text}");
        assert!(text.contains("保持简洁。"), "{text}");
        assert!(text.contains("精简系统工程师"), "{text}");
        assert!(!text.contains('╭') && !text.contains('│'));
        assert_eq!(buf[(0, 0)].style().bg, Some(v.theme.surface_elevated));

        // Enter edit mode, verify editor renders in light theme, and Esc only exits editing.
        assert!(v.on_key(&key("e")));
        assert!(v.editing);
        let pos = render_persona_editor(
            &mut buf,
            area,
            &v.theme,
            v.surface_bg(),
            PersonaEditorState {
                active_field: v.active_field,
                name_ed: &v.name_ed,
                desc_ed: &v.desc_ed,
                body_ed: &mut v.body_ed,
            },
        );
        assert!(pos.is_some());
        assert!(v.on_key(&key("Esc")));
        assert!(!v.editing);

        // Browse mode Esc yields false so host closes modal.
        assert!(!v.on_key(&key("Esc")));
    }
}
