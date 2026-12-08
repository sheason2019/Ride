//! `TuiView` implementation for `ride-std-persona-tui` (`/persona`).

use std::cell::Cell;

use crate::editor_pane::render_persona_editor;
use crate::model::{
    AgentSelf, PERSONA_BUNDLE, PERSONA_MODULE, PRESETS, PersonaDraft, TOPIC_ACTIVE_AGENT,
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
    editor::Editor,
    framed_list::{FramedList, Item, Row},
    markdown::render_lines_at,
    theme::{BG, BORDER_FG, MD_NORMAL, MUTED_FG, RIDE_ORANGE, TEXT_FG},
};
use serde_json::{Value, json};

#[derive(Default)]
pub struct PersonaView {
    mode: RouteMode,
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
                params_json, mode, ..
            } => {
                self.mode = mode;
                self.resolve_agent(params_json.as_deref());
                self.load_profile();
                Ok(true)
            }
            TuiEvent::Activate(params_json) => {
                self.resolve_agent(params_json.as_deref());
                self.load_profile();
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
            TuiEvent::Resize(_) | TuiEvent::ThemeChanged(_) => Ok(true),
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

        if self.agent_id.is_none() {
            frame.buffer_mut().set_stringn(
                area.x + 2,
                area.y + area.height / 2,
                "No active agent selected. Open Workspace (Switch Agent) first.",
                area.width.saturating_sub(4) as usize,
                Style::new().fg(MUTED_FG).bg(BG),
            );
            return Ok(());
        }

        if self.editing {
            if let Some(pos) = render_persona_editor(
                frame.buffer_mut(),
                area,
                self.active_field,
                &self.name_ed,
                &self.desc_ed,
                &mut self.body_ed,
            ) {
                frame.set_cursor_position(pos);
            }
            return Ok(());
        }

        let chunks = Layout::vertical([Constraint::Min(6), Constraint::Length(8)]).split(area);
        self.render_profile_preview(frame.buffer_mut(), chunks[0]);
        self.render_presets(frame.buffer_mut(), chunks[1]);
        Ok(())
    }
}

impl PersonaView {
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
            "Backspace" => {
                self.current_editor_mut().backspace();
                self.save_draft();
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
        let Some(preset) = PRESETS.get(self.preset_idx) else {
            return;
        };
        if self.preset_idx == 0 {
            if self.mode == RouteMode::Modal {
                let _ = host_api::close_modal();
            }
            return;
        }
        self.save_profile(Some(preset.body));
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
                host_api::toast(LogLevel::Info, "Persona updated");
                if self.mode == RouteMode::Modal {
                    let _ = host_api::close_modal();
                }
            }
            Ok((status, resp)) => {
                let msg = String::from_utf8_lossy(&resp);
                host_api::toast(LogLevel::Error, &format!("Save failed ({status}): {msg}"));
            }
            Err(err) => host_api::toast(LogLevel::Error, &err),
        }
    }

    fn render_profile_preview(&self, buf: &mut ratatui::buffer::Buffer, area: Rect) {
        let name = self
            .profile
            .as_ref()
            .map(|p| p.name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Agent");
        let desc = self
            .profile
            .as_ref()
            .and_then(|p| p.description.as_deref())
            .filter(|s| !s.is_empty())
            .unwrap_or("(no description)");
        buf.set_line(
            area.x,
            area.y,
            &Line::from(vec![
                Span::styled("  Persona · ", Style::new().fg(RIDE_ORANGE).bg(BG).bold()),
                Span::styled(name.to_string(), Style::new().fg(TEXT_FG).bg(BG).bold()),
                Span::styled(format!(" — {desc}"), Style::new().fg(MUTED_FG).bg(BG)),
            ]),
            area.width,
        );
        buf.set_stringn(
            area.x,
            area.y + 1,
            "─".repeat(area.width as usize),
            area.width as usize,
            Style::new().fg(BORDER_FG).bg(BG),
        );
        let persona_text = self
            .profile
            .as_ref()
            .and_then(|p| p.persona.as_ref())
            .map(|p| p.text.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(
                "_No persona instructions yet. Press `e` to write one or pick a preset below._",
            );
        let lines = render_lines_at(persona_text, (area.width as usize).max(8), MD_NORMAL, 2);
        for (i, line) in lines
            .into_iter()
            .take(area.height.saturating_sub(2) as usize)
            .enumerate()
        {
            buf.set_line(area.x, area.y + 2 + i as u16, &line, area.width);
        }
    }

    fn render_presets(&self, buf: &mut ratatui::buffer::Buffer, area: Rect) {
        let items: Vec<Item> = PRESETS
            .iter()
            .map(|p| {
                vec![
                    Row::new(vec![Span::styled(
                        p.title.to_string(),
                        Style::new().fg(TEXT_FG).bg(BG).bold(),
                    )])
                    .right(vec![Span::styled(
                        p.summary.to_string(),
                        Style::new().fg(MUTED_FG).bg(BG),
                    )]),
                ]
            })
            .collect();
        let list = FramedList {
            title: "Presets & Actions",
            items: &items,
            selected: self.preset_idx,
            top: &self.preset_top,
            empty: "No presets",
            hint: "Enter apply preset · e edit custom persona · r reload",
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
}
