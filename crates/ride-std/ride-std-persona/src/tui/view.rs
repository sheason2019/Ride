//! Pure WIT `ride:ratatui@0.3.0` view controller for `ride-std-persona` (`/persona`).

use serde_json::{Value, json};

use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::host;
use crate::ride::ratatui::types::{
    Align, Dimension, FlexDirection, InputProps, KeyEvent, ListItem, LogLevel, RouteMode, Spacing,
    SurfaceTone, TextAlign, TextSpan, TextWrap, Tone, UiEvent,
};

const MOD_CTRL: u8 = 1 << 1;

use super::model::{
    AgentSelf, PERSONA_BUNDLE, PERSONA_MODULE, PRESETS, PersonaDraft, TOPIC_ACTIVE_AGENT,
};
use super::{rounded_border, ui_style};

pub struct PersonaState {
    mode: RouteMode,
    agent_id: Option<String>,
    profile: Option<AgentSelf>,
    preset_idx: usize,
    editing: bool,
    active_field: usize,
    name_draft: String,
    desc_draft: String,
    body_draft: String,
}

impl Default for PersonaState {
    fn default() -> Self {
        Self {
            mode: RouteMode::Page,
            agent_id: None,
            profile: None,
            preset_idx: 0,
            editing: false,
            active_field: 0,
            name_draft: String::new(),
            desc_draft: String::new(),
            body_draft: String::new(),
        }
    }
}

enum KeyAction {
    Unhandled,
    Redraw,
    CancelEdit,
    FocusEditorField,
    ApplyPreset,
    Reload,
    SaveProfile,
}

enum MountedScreen {
    None,
    Empty {
        root: Node,
    },
    Browse {
        root: Node,
        header: Node,
        md: Node,
        list: Node,
        keybar: Node,
    },
    Edit {
        name: Node,
        desc: Node,
        body: Node,
    },
}

fn pad(h: u16, v: u16) -> Spacing {
    Spacing {
        top: v,
        right: h,
        bottom: v,
        left: h,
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

impl MountedScreen {
    fn ensure_and_sync(&mut self, surface: &Surface, state: &PersonaState, reset_inputs: bool) {
        let bg = state.surface_bg();
        if state.agent_id.is_none() {
            self.sync_empty(surface, bg);
        } else if state.editing {
            self.sync_edit(surface, state, bg, reset_inputs);
        } else {
            self.sync_browse(surface, state, bg);
        }
    }

    fn sync_empty(&mut self, surface: &Surface, bg: SurfaceTone) {
        let mut rs = ui_style(FlexDirection::Column);
        rs.flex_grow = 1.0;
        rs.align_items = Align::Center;
        rs.padding = pad(2, 2);
        rs.bg = bg;
        if let Self::Empty { root } = self {
            root.set_style(&rs);
            return;
        }
        let root = surface.create_box(&rs);
        let mut ts = ui_style(FlexDirection::Column);
        ts.fg = Tone::Muted;
        let txt = surface.create_text(
            "未选择当前会话。请先打开工作区选择或新建会话。",
            TextWrap::Wrap,
            TextAlign::Left,
            &ts,
        );
        root.append_child(&txt);
        surface.set_root(&root);
        *self = Self::Empty { root };
    }

    fn sync_edit(&mut self, surface: &Surface, state: &PersonaState, bg: SurfaceTone, reset: bool) {
        if let Self::Edit { name, desc, body } = self {
            if reset {
                name.set_input_value(&state.name_draft);
                desc.set_input_value(&state.desc_draft);
                body.set_input_value(&state.body_draft);
            }
            return;
        }
        let intercept = vec![
            "Tab".to_string(),
            "BackTab".to_string(),
            "Ctrl+s".to_string(),
        ];
        let mut rs = ui_style(FlexDirection::Column);
        rs.flex_grow = 1.0;
        rs.gap = 1;
        rs.padding = pad(2, 1);
        rs.bg = bg;
        let root = surface.create_box(&rs);

        let mut title_s = ui_style(FlexDirection::Column);
        title_s.fg = Tone::Accent;
        title_s.bold = true;
        root.append_child(&surface.create_text(
            "编辑会话人设",
            TextWrap::Wrap,
            TextAlign::Left,
            &title_s,
        ));

        let name = add_labeled_input(
            surface,
            &root,
            "名称：",
            &state.name_draft,
            "输入名称…",
            &intercept,
            "name-input",
        );
        let desc = add_labeled_input(
            surface,
            &root,
            "简介：",
            &state.desc_draft,
            "简短描述…",
            &intercept,
            "desc-input",
        );

        let mut lbl_s = ui_style(FlexDirection::Column);
        lbl_s.fg = Tone::Muted;
        root.append_child(&surface.create_text(
            "人设正文：",
            TextWrap::Wrap,
            TextAlign::Left,
            &lbl_s,
        ));

        let mut body_s = ui_style(FlexDirection::Column);
        body_s.flex_grow = 1.0;
        body_s.bg = SurfaceTone::Input;
        body_s.border = Some(rounded_border(Tone::Muted));
        body_s.padding = pad(1, 0);
        body_s.id = Some("body-input".into());
        let body = surface.create_input(
            &InputProps {
                value: state.body_draft.clone(),
                placeholder: "输入系统人设指令…".into(),
                multiline: true,
                max_lines: 16,
                submit_on_enter: false,
                password: false,
                intercept_keys: intercept,
            },
            &body_s,
        );
        root.append_child(&body);

        let mut kb_s = ui_style(FlexDirection::Column);
        kb_s.fg = Tone::Muted;
        kb_s.height = Dimension::Cells(1);
        root.append_child(&surface.create_text(
            "Ctrl+S 保存   Tab 切换字段   Esc 取消",
            TextWrap::Truncate,
            TextAlign::Left,
            &kb_s,
        ));
        surface.set_root(&root);
        *self = Self::Edit { name, desc, body };
    }

    fn sync_browse(&mut self, surface: &Surface, state: &PersonaState, bg: SurfaceTone) {
        if !matches!(self, Self::Browse { .. }) {
            let mut rs = ui_style(FlexDirection::Column);
            rs.flex_grow = 1.0;
            rs.bg = bg;
            let root = surface.create_box(&rs);

            let mut hdr_s = ui_style(FlexDirection::Column);
            hdr_s.height = Dimension::Cells(1);
            hdr_s.bg = bg;
            let header = surface.create_rich_text(&[], TextWrap::Truncate, TextAlign::Left, &hdr_s);

            let mut div_s = ui_style(FlexDirection::Column);
            div_s.fg = Tone::Muted;
            let d1 = surface.create_divider(None, false, &div_s);

            let mut md_s = ui_style(FlexDirection::Column);
            md_s.flex_grow = 1.0;
            md_s.padding = pad(2, 0);
            md_s.bg = bg;
            let md = surface.create_markdown("", false, false, &md_s);

            let d2 = surface.create_divider(Some("预设与操作"), false, &div_s);

            let mut list_s = ui_style(FlexDirection::Column);
            list_s.height = Dimension::Cells(6);
            list_s.padding = pad(1, 0);
            list_s.bg = bg;
            list_s.id = Some("presets-list".into());
            let list = surface.create_list(&[], None, Some("暂无预设"), &list_s);

            let mut kb_s = ui_style(FlexDirection::Column);
            kb_s.fg = Tone::Muted;
            kb_s.height = Dimension::Cells(1);
            kb_s.bg = bg;
            let keybar = surface.create_text("", TextWrap::Truncate, TextAlign::Left, &kb_s);

            root.append_child(&header);
            root.append_child(&d1);
            root.append_child(&md);
            root.append_child(&d2);
            root.append_child(&list);
            root.append_child(&keybar);
            surface.set_root(&root);
            *self = Self::Browse {
                root,
                header,
                md,
                list,
                keybar,
            };
        }

        if let Self::Browse {
            root,
            header,
            md,
            list,
            keybar,
        } = self
        {
            let mut rs = ui_style(FlexDirection::Column);
            rs.flex_grow = 1.0;
            rs.bg = bg;
            root.set_style(&rs);

            let (name, desc) = state.header_parts();
            header.set_rich_text(
                &[
                    span("  人设 · ", Tone::Accent, true),
                    span(name, Tone::Default, true),
                    span(&format!(" — {desc}"), Tone::Muted, false),
                ],
                TextWrap::Truncate,
                TextAlign::Left,
            );
            md.set_markdown(state.persona_markdown(), false, false);
            let items = state.preset_items();
            list.set_list(&items, Some(state.preset_idx as u32), Some("暂无预设"));
            let kb = if state.mode == RouteMode::Modal {
                "  ↵ 应用预设   e 编辑   r 刷新   Esc 关闭"
            } else {
                "  ↵ 应用预设   e 编辑   r 刷新"
            };
            keybar.set_text(kb, TextWrap::Truncate, TextAlign::Left);
        }
    }

    fn focus_presets(&self, surface: &Surface) {
        if let Self::Browse { list, .. } = self {
            surface.focus(list);
        }
    }

    fn focus_field(&self, surface: &Surface, field: usize) {
        if let Self::Edit { name, desc, body } = self {
            let target = match field {
                0 => name,
                1 => desc,
                _ => body,
            };
            surface.focus(target);
        }
    }
}

fn add_labeled_input(
    surface: &Surface,
    parent: &Node,
    label: &str,
    value: &str,
    placeholder: &str,
    intercept: &[String],
    id: &str,
) -> Node {
    let mut row_s = ui_style(FlexDirection::Row);
    row_s.height = Dimension::Cells(1);
    row_s.gap = 1;
    let row = surface.create_box(&row_s);

    let mut lbl_s = ui_style(FlexDirection::Column);
    lbl_s.fg = Tone::Muted;
    lbl_s.width = Dimension::Cells(8);
    row.append_child(&surface.create_text(label, TextWrap::Wrap, TextAlign::Left, &lbl_s));

    let mut in_s = ui_style(FlexDirection::Column);
    in_s.flex_grow = 1.0;
    in_s.height = Dimension::Cells(1);
    in_s.bg = SurfaceTone::Input;
    in_s.id = Some(id.to_string());
    let input = surface.create_input(
        &InputProps {
            value: value.to_string(),
            placeholder: placeholder.to_string(),
            multiline: false,
            max_lines: 1,
            submit_on_enter: true,
            password: false,
            intercept_keys: intercept.to_vec(),
        },
        &in_s,
    );
    row.append_child(&input);
    parent.append_child(&row);
    input
}

pub async fn run_surface(surface: Surface) {
    let mut state = PersonaState::default();
    let mut screen = MountedScreen::None;
    let mut events = surface.events().await;
    while let Some(ev) = events.next().await {
        let mut focus_presets = false;
        let mut focus_field = None;
        let mut reset_inputs = false;

        if let UiEvent::Change((id, value)) = ev {
            let handled = state.apply_draft_change(&id, value);
            surface.commit();
            surface.ack(handled);
            continue;
        }
        let handled = handle_event(
            &mut state,
            &surface,
            ev,
            &mut focus_presets,
            &mut focus_field,
            &mut reset_inputs,
        );

        if handled {
            screen.ensure_and_sync(&surface, &state, reset_inputs);
            if let Some(f) = focus_field {
                screen.focus_field(&surface, f);
            } else if focus_presets && !state.editing {
                screen.focus_presets(&surface);
            }
        }
        surface.commit();
        surface.ack(handled);
    }
}

fn handle_event(
    state: &mut PersonaState,
    surface: &Surface,
    ev: UiEvent,
    focus_presets: &mut bool,
    focus_field: &mut Option<usize>,
    reset_inputs: &mut bool,
) -> bool {
    match ev {
        UiEvent::Mount(m) => {
            state.mode = m.mode;
            state.resolve_agent(m.params_json.as_deref());
            state.load_profile();
            *focus_presets = true;
            true
        }
        UiEvent::Activate(params_json) => {
            state.resolve_agent(params_json.as_deref());
            state.load_profile();
            *reset_inputs = true;
            if !state.editing {
                *focus_presets = true;
            }
            true
        }
        UiEvent::TopicChanged((topic, payload_json)) => {
            if topic == TOPIC_ACTIVE_AGENT {
                let next = serde_json::from_str::<Option<String>>(&payload_json)
                    .ok()
                    .flatten()
                    .filter(|s| !s.is_empty());
                if next != state.agent_id {
                    state.agent_id = next;
                    state.editing = false;
                    state.load_profile();
                    *focus_presets = true;
                    return true;
                }
            }
            false
        }
        UiEvent::Select((id, index)) => {
            if id == "presets-list" && !state.editing && (index as usize) < PRESETS.len() {
                state.preset_idx = index as usize;
                true
            } else {
                false
            }
        }
        UiEvent::ActivateItem((id, index)) => {
            if id == "presets-list" && !state.editing && (index as usize) < PRESETS.len() {
                state.preset_idx = index as usize;
                state.apply_selected_preset(surface);
                true
            } else {
                false
            }
        }
        UiEvent::Submit((id, value)) if state.editing => {
            let next_field = match id.as_str() {
                "name-input" => {
                    state.name_draft = value;
                    1
                }
                "desc-input" => {
                    state.desc_draft = value;
                    2
                }
                _ => return false,
            };
            state.active_field = next_field;
            *focus_field = Some(next_field);
            state.save_draft();
            true
        }
        UiEvent::Key(key) => match state.on_key(&key) {
            KeyAction::Unhandled => false,
            KeyAction::Redraw => true,
            KeyAction::CancelEdit => {
                state.clear_draft();
                *focus_presets = true;
                true
            }
            KeyAction::FocusEditorField => {
                *focus_field = Some(state.active_field);
                true
            }
            KeyAction::ApplyPreset => {
                state.apply_selected_preset(surface);
                true
            }
            KeyAction::Reload => {
                state.load_profile();
                true
            }
            KeyAction::SaveProfile => {
                state.save_profile(None, surface);
                if !state.editing {
                    *focus_presets = true;
                }
                true
            }
        },
        UiEvent::Resize(_) => true,
        _ => false,
    }
}

impl PersonaState {
    fn surface_bg(&self) -> SurfaceTone {
        if self.mode == RouteMode::Modal {
            SurfaceTone::Elevated
        } else {
            SurfaceTone::Canvas
        }
    }

    fn header_parts(&self) -> (&str, &str) {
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
        (name, desc)
    }

    fn persona_markdown(&self) -> &str {
        self.profile
            .as_ref()
            .and_then(|p| p.persona.as_ref())
            .map(|p| p.text.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("_暂未设置人设指令。按 `e` 编写自定义人设，或在下方选择预设。_")
    }

    fn preset_items(&self) -> Vec<ListItem> {
        PRESETS
            .iter()
            .map(|p| ListItem {
                id: p.title.to_string(),
                label: p.title.to_string(),
                subtitle: None,
                badge: Some(p.summary.to_string()),
                badge_tone: Tone::Muted,
                disabled: false,
            })
            .collect()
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
        if let Ok(Some(raw)) = host::topic_get(TOPIC_ACTIVE_AGENT)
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
            host::ext_http(PERSONA_BUNDLE, PERSONA_MODULE, "GET", &path, &[], &[])
            && (200..300).contains(&status)
            && let Ok(profile) = serde_json::from_slice::<AgentSelf>(&body)
        {
            self.name_draft = profile.name.clone();
            self.desc_draft = profile.description.clone().unwrap_or_default();
            self.body_draft = profile
                .persona
                .as_ref()
                .map(|p| p.text.clone())
                .unwrap_or_default();
            self.profile = Some(profile);
        }
        if let Ok(Some(raw)) = host::storage_get(&format!("persona:draft:{id}"))
            && let Ok(draft) = serde_json::from_str::<PersonaDraft>(&raw)
        {
            self.name_draft = draft.name;
            self.desc_draft = draft.description;
            self.body_draft = draft.text;
        }
    }

    fn apply_draft_change(&mut self, id: &str, value: String) -> bool {
        if !self.editing {
            return false;
        }
        match id {
            "name-input" => self.name_draft = value,
            "desc-input" => self.desc_draft = value,
            "body-input" => self.body_draft = value,
            _ => return false,
        }
        self.save_draft();
        true
    }

    fn save_draft(&self) {
        let Some(id) = self.agent_id.as_deref() else {
            return;
        };
        let draft = PersonaDraft {
            name: self.name_draft.clone(),
            description: self.desc_draft.clone(),
            text: self.body_draft.clone(),
        };
        if let Ok(json) = serde_json::to_string(&draft) {
            let _ = host::storage_set(&format!("persona:draft:{id}"), &json);
        }
    }

    fn clear_draft(&self) {
        if let Some(id) = self.agent_id.as_deref() {
            let _ = host::storage_remove(&format!("persona:draft:{id}"));
        }
    }

    fn on_key(&mut self, key: &KeyEvent) -> KeyAction {
        if self.agent_id.is_none() {
            return KeyAction::Unhandled;
        }
        if self.editing {
            if key.modifiers & MOD_CTRL != 0 && key.code == "s" {
                return KeyAction::SaveProfile;
            }
            if key.code == "Esc" {
                self.editing = false;
                return KeyAction::CancelEdit;
            }
            if key.code == "Tab" {
                self.active_field = (self.active_field + 1) % 3;
                return KeyAction::FocusEditorField;
            }
            if key.code == "BackTab" {
                self.active_field = (self.active_field + 2) % 3;
                return KeyAction::FocusEditorField;
            }
            return KeyAction::Unhandled;
        }
        match key.code.as_str() {
            "Up" | "k" => {
                self.preset_idx = self.preset_idx.saturating_sub(1);
                KeyAction::Redraw
            }
            "Down" | "j" => {
                if self.preset_idx + 1 < PRESETS.len() {
                    self.preset_idx += 1;
                }
                KeyAction::Redraw
            }
            "e" => {
                self.editing = true;
                self.active_field = 2;
                KeyAction::FocusEditorField
            }
            "Enter" => KeyAction::ApplyPreset,
            "r" => KeyAction::Reload,
            _ => KeyAction::Unhandled,
        }
    }

    fn apply_selected_preset(&mut self, surface: &Surface) {
        if self.preset_idx == 0 {
            if self.mode == RouteMode::Modal {
                let _ = surface.close_modal();
            }
            return;
        }
        if let Some(preset) = PRESETS.get(self.preset_idx) {
            self.save_profile(Some(preset.body), surface);
        }
    }

    fn save_profile(&mut self, override_text: Option<&str>, surface: &Surface) {
        let Some(id) = self.agent_id.clone() else {
            return;
        };
        let text = override_text.unwrap_or(&self.body_draft).to_string();
        let body = json!({
            "name": self.name_draft.trim(),
            "description": self.desc_draft.trim(),
            "text": text,
        });
        let path = format!("/agents/{id}/self");
        let raw_body = serde_json::to_vec(&body).unwrap_or_default();
        match host::ext_http(PERSONA_BUNDLE, PERSONA_MODULE, "PUT", &path, &[], &raw_body) {
            Ok((status, resp)) if (200..300).contains(&status) => {
                if let Ok(updated) = serde_json::from_slice::<AgentSelf>(&resp) {
                    self.body_draft = updated
                        .persona
                        .as_ref()
                        .map(|p| p.text.clone())
                        .unwrap_or_default();
                    self.profile = Some(updated);
                }
                self.editing = false;
                self.clear_draft();
                surface.toast(LogLevel::Info, "人设已更新");
                if self.mode == RouteMode::Modal {
                    let _ = surface.close_modal();
                }
            }
            Ok((status, resp)) => {
                let msg = String::from_utf8_lossy(&resp);
                surface.toast(LogLevel::Error, &format!("保存失败（{status}）：{msg}"));
            }
            Err(err) => surface.toast(LogLevel::Error, &err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::PersonaText;
    use super::*;

    #[test]
    fn renders_browse_data_with_markdown_and_presets() {
        let s = PersonaState {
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

        assert_eq!(s.header_parts(), ("主会话", "Rust 架构师"));
        assert_eq!(s.persona_markdown(), "保持简洁。");
        let items = s.preset_items();
        assert!(items.iter().any(|i| i.label == "精简系统工程师"));
    }

    #[test]
    fn edit_esc_stays_in_modal() {
        let mut s = PersonaState {
            mode: RouteMode::Modal,
            agent_id: Some("a1".into()),
            ..Default::default()
        };
        let k = |code: &str| KeyEvent {
            code: code.into(),
            modifiers: 0,
        };
        assert!(!matches!(s.on_key(&k("e")), KeyAction::Unhandled));
        assert!(s.editing);
        assert_eq!(s.active_field, 2);

        assert!(matches!(s.on_key(&k("Esc")), KeyAction::CancelEdit));
        assert!(!s.editing);
        assert!(matches!(s.on_key(&k("Esc")), KeyAction::Unhandled));
    }
}
