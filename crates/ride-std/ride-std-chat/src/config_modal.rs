//! Pure WIT `ride:ratatui@0.1.2` declarative configuration modal (`/config`).

use serde_json::{Value, json};

use crate::config_modal_tree::{ConfigFieldLite, ConfigTreeState, FlatRow, RowKind};
use crate::config_schema::{
    ChatConfigRpc, ConfigApplyResponse, ModuleConfigEntry, call_center_config, pick_i18n,
};
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{
    Dimension, InputProps, KeyEvent, ListItem, LogLevel, SurfaceTone, TextAlign, TextWrap, Tone,
    UiEvent,
};
use crate::ride::std_provider::provider::{IntegrationEntry, IntegrationsSaveResponse};
use crate::ui::{SurfaceMux, SurfaceWake, col, modal_list_frame, pad, span, text};

enum EditAction {
    SetIntegrationKey {
        id: String,
    },
    SetString {
        path: Vec<String>,
    },
    SetSecret {
        path: Vec<String>,
    },
    SetInteger {
        path: Vec<String>,
    },
    AddMapEntry {
        map_path: Vec<String>,
        defaults: Vec<ConfigFieldLite>,
    },
    RenameMapEntry {
        map_path: Vec<String>,
        old_key: String,
    },
    AddStringListItem {
        list_path: Vec<String>,
    },
    EditStringListItem {
        list_path: Vec<String>,
        index: usize,
    },
    AddKvEntry {
        map_path: Vec<String>,
    },
    EditKvValue {
        map_path: Vec<String>,
        entry_key: String,
    },
}

struct PendingEdit {
    prompt: String,
    password: bool,
    action: EditAction,
}

struct MountedDom {
    title: Node,
    tabs: Node,
    list: Node,
    issues: Node,
    edit_label: Node,
    edit_input: Node,
    keybar: Node,
}

impl MountedDom {
    fn mount(surface: &Surface) -> Self {
        let (root, title, tabs, list) =
            modal_list_frame(surface, "模块配置", "config-list", "没有可配置的模块。");

        let mut div_s = col();
        div_s.fg = Tone::Muted;
        let divider = surface.create_divider(None, false, &div_s);

        let mut issues_s = col();
        issues_s.padding = pad(1, 0);
        issues_s.bg = SurfaceTone::Elevated;
        let issues = surface.create_box(&issues_s);

        let mut edit_s = col();
        edit_s.padding = pad(1, 0);
        edit_s.bg = SurfaceTone::Input;
        let edit_row = surface.create_box(&edit_s);
        let edit_label = text(surface, "", Tone::Accent);
        let edit_input = surface.create_input(
            &InputProps {
                value: String::new(),
                placeholder: String::new(),
                multiline: false,
                max_lines: 1,
                submit_on_enter: true,
                password: false,
                intercept_keys: vec!["Esc".into()],
            },
            &col(),
        );
        edit_row.append_child(&edit_label);
        edit_row.append_child(&edit_input);

        let mut keybar_s = col();
        keybar_s.height = Dimension::Cells(1);
        keybar_s.padding = pad(1, 0);
        let keybar = surface.create_text("", TextWrap::Truncate, TextAlign::Left, &keybar_s);

        root.append_child(&divider);
        root.append_child(&issues);
        root.append_child(&edit_row);
        root.append_child(&keybar);
        surface.set_root(&root);

        Self {
            title,
            tabs,
            list,
            issues,
            edit_label,
            edit_input,
            keybar,
        }
    }

    fn sync(
        &self,
        surface: &Surface,
        state: &ConfigTreeState,
        rows: &[FlatRow],
        editing: Option<&PendingEdit>,
    ) {
        let base_title = match state.agent_id.as_deref() {
            Some(id) => {
                let label = state.agent_name.as_deref().unwrap_or(id);
                format!("Agent 配置（{label}）")
            }
            None => "模块配置".to_string(),
        };
        let title_text = if state.on_integrations_tab && state.has_integrations_tab() {
            if state.is_dirty() {
                format!("{base_title} · 官方集成 *")
            } else {
                format!("{base_title} · 官方集成")
            }
        } else {
            match state.current_entry() {
                Some(entry) => {
                    let name = pick_i18n(
                        &entry.contribution.title,
                        &entry.contribution.title_i18n,
                        "zh",
                    );
                    if state.is_dirty() {
                        format!("{base_title} · {name} *")
                    } else {
                        format!("{base_title} · {name}")
                    }
                }
                None => base_title,
            }
        };
        self.title
            .set_text(&title_text, TextWrap::Truncate, TextAlign::Left);

        let mut tab_parts = Vec::new();
        if state.has_integrations_tab() {
            let label = if state.integrations.is_dirty() {
                "官方集成*"
            } else {
                "官方集成"
            };
            if state.on_integrations_tab {
                tab_parts.push(format!("[{label}]"));
            } else {
                tab_parts.push(label.to_string());
            }
        }
        for (i, m) in state.modules.iter().enumerate() {
            let mut label = pick_i18n(&m.contribution.title, &m.contribution.title_i18n, "zh");
            if state.dirty.get(i).copied().unwrap_or(false) {
                label.push('*');
            }
            if !state.on_integrations_tab && i == state.active_module {
                tab_parts.push(format!("[{label}]"));
            } else {
                tab_parts.push(label);
            }
        }
        let tab_text = tab_parts.join("  ");
        self.tabs
            .set_text(&tab_text, TextWrap::Truncate, TextAlign::Left);

        let items: Vec<ListItem> = rows
            .iter()
            .map(|r| ListItem {
                id: r.row_id.clone(),
                label: r.label.clone(),
                subtitle: r.subtitle.clone(),
                badge: r.badge.clone(),
                badge_tone: Tone::Secondary,
                disabled: false,
            })
            .collect();
        let selected = (!items.is_empty()).then_some(state.selected.min(items.len() - 1) as u32);
        let empty_hint = if state.agent_id.is_some() {
            "当前没有模块为该 Agent 声明配置。"
        } else {
            "没有可配置的模块。"
        };
        self.list.set_list(&items, selected, Some(empty_hint));

        self.issues.clear_children();
        for issue in &state.issues {
            let line = surface.create_rich_text(
                &[
                    span("• ", Tone::Error, true),
                    span(issue, Tone::Error, false),
                ],
                TextWrap::Wrap,
                TextAlign::Left,
                &col(),
            );
            self.issues.append_child(&line);
        }

        if let Some(edit) = editing {
            self.edit_label
                .set_text(&edit.prompt, TextWrap::Truncate, TextAlign::Left);
            self.edit_input.set_input(&InputProps {
                value: self.edit_input.get_input_value(),
                placeholder: String::new(),
                multiline: false,
                max_lines: 1,
                submit_on_enter: true,
                password: edit.password,
                intercept_keys: vec!["Esc".into()],
            });
            self.keybar
                .set_text("↵ 确认编辑   Esc 取消", TextWrap::Truncate, TextAlign::Left);
        } else {
            self.edit_label
                .set_text("", TextWrap::Truncate, TextAlign::Left);
            self.edit_input.set_input(&InputProps {
                value: String::new(),
                placeholder: String::new(),
                multiline: false,
                max_lines: 1,
                submit_on_enter: true,
                password: false,
                intercept_keys: vec!["Esc".into()],
            });
            let bar = if state.on_integrations_tab {
                "Tab 切换标签   ↵ 设置 API Key   d 清除密钥   s / Ctrl+S 保存   R 重载   Esc 关闭"
            } else {
                "Tab 切换模块   ↵ 编辑/展开   a 新增   r 重命名   d 删除/清除   s / Ctrl+S 保存   R 重载   Esc 关闭"
            };
            self.keybar
                .set_text(bar, TextWrap::Truncate, TextAlign::Left);
        }
    }
}

pub async fn run_surface(surface: Surface) {
    let mut state = ConfigTreeState::default();
    let mut editing: Option<PendingEdit> = None;
    let mut dom: Option<MountedDom> = None;
    let mux = SurfaceMux::open(&surface, false, false).await;

    loop {
        let wake = mux.next(None).await;
        let handled = match wake {
            SurfaceWake::Closed => break,
            SurfaceWake::PendingModel
            | SurfaceWake::ClientStream(_)
            | SurfaceWake::StateChanged(_) => continue,
            SurfaceWake::Event(ev) => {
                handle_event(&surface, &mut state, &mut editing, &mut dom, ev).await
            }
        };
        if let Some(mounted) = dom.as_ref() {
            let rows = state.rows("zh");
            if !rows.is_empty() && state.selected >= rows.len() {
                state.selected = rows.len() - 1;
            }
            mounted.sync(&surface, &state, &rows, editing.as_ref());
            if editing.is_some() {
                surface.focus(&mounted.edit_input);
            } else {
                surface.focus(&mounted.list);
            }
        }
        surface.ack(handled);
        surface.commit();
    }
}

pub(crate) fn parse_configs_response(
    val: Value,
) -> Result<(Vec<IntegrationEntry>, Vec<ModuleConfigEntry>), String> {
    let raw_modules = val
        .get("modules")
        .ok_or_else(|| "config response missing `modules` field".to_string())?;
    if !raw_modules.is_array() {
        return Err("config response `modules` must be an array".into());
    }
    let modules = serde_json::from_value(raw_modules.clone())
        .map_err(|err| format!("invalid config schema entry: {err}"))?;
    let integrations = match val.get("integrations") {
        None | Some(Value::Null) => Vec::new(),
        Some(raw) if raw.is_array() => serde_json::from_value(raw.clone())
            .map_err(|err| format!("invalid integrations entry: {err}"))?,
        Some(_) => return Err("config response `integrations` must be an array".into()),
    };
    Ok((integrations, modules))
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ConfigModalParams {
    pub section: Option<String>,
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
}

pub(crate) fn parse_modal_params(raw: Option<&str>) -> ConfigModalParams {
    let Some(val) = raw.and_then(|s| serde_json::from_str::<Value>(s).ok()) else {
        return ConfigModalParams::default();
    };
    let pick = |key: &str| {
        val.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    ConfigModalParams {
        section: pick("section"),
        agent_id: pick("agent_id"),
        agent_name: pick("agent_name"),
    }
}

pub(crate) fn toggle_bool_value(current: Option<&Value>, default: bool) -> bool {
    !current.and_then(Value::as_bool).unwrap_or(default)
}

async fn load_configs(state: &mut ConfigTreeState, preferred: Option<&str>, surface: &Surface) {
    let req = ChatConfigRpc::ListConfigs {
        agent_id: state.agent_id.clone(),
    };
    match call_center_config(&req).await {
        Ok(val) => match parse_configs_response(val) {
            Ok((integrations, modules)) => state.load_all(integrations, modules, preferred),
            Err(err) => {
                state.issues = vec![err.clone()];
                surface.toast(LogLevel::Error, &err);
            }
        },
        Err(err) => {
            state.issues = vec![err.clone()];
            surface.toast(LogLevel::Error, &err);
        }
    }
}

pub(crate) fn save_targets(state: &ConfigTreeState) -> (bool, Vec<usize>) {
    let save_integrations = state.integrations.is_dirty();
    let module_indices = if state.any_dirty() {
        state
            .dirty
            .iter()
            .enumerate()
            .filter_map(|(i, &d)| d.then_some(i))
            .collect()
    } else if !state.on_integrations_tab && state.active_module < state.modules.len() {
        vec![state.active_module]
    } else {
        Vec::new()
    };
    (save_integrations, module_indices)
}

async fn save_dirty(state: &mut ConfigTreeState, surface: &Surface) {
    let (should_save_integrations, target_indices) = save_targets(state);
    let mut saved_sections = Vec::new();
    let mut all_issues = Vec::new();

    if should_save_integrations {
        let updates = state.integrations.pending_updates();
        match call_center_config(&ChatConfigRpc::SaveIntegrations { updates }).await {
            Ok(raw) => match serde_json::from_value::<IntegrationsSaveResponse>(raw) {
                Ok(resp) if resp.ok => {
                    state.integrations.load(resp.integrations);
                    saved_sections.push("官方集成".to_string());
                }
                Ok(resp) => {
                    all_issues.extend(resp.issues);
                }
                Err(err) => all_issues.push(err.to_string()),
            },
            Err(err) => all_issues.push(err),
        }
    }

    for idx in target_indices {
        let Some(entry) = state.modules.get(idx) else {
            continue;
        };
        let module_id = entry.module_id.clone();
        let section = entry.contribution.section.clone();
        let Some(value) = state.cleaned_module_value(idx) else {
            continue;
        };
        let req = ChatConfigRpc::SaveConfig {
            module_id,
            value,
            agent_id: state.agent_id.clone(),
        };
        match call_center_config(&req).await {
            Ok(raw) => match serde_json::from_value::<ConfigApplyResponse>(raw) {
                Ok(resp) if resp.ok => {
                    if let Some(saved) = resp.value {
                        if section == "agent"
                            && let Some(name) = saved
                                .get("name")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        {
                            state.agent_name = Some(name.to_string());
                        }
                        if let Some(slot) = state.drafts.get_mut(idx) {
                            *slot = saved;
                        }
                    }
                    if let Some(flag) = state.dirty.get_mut(idx) {
                        *flag = false;
                    }
                    saved_sections.push(section);
                }
                Ok(resp) => all_issues.extend(resp.issues),
                Err(err) => all_issues.push(err.to_string()),
            },
            Err(err) => all_issues.push(err),
        }
    }

    state.issues = all_issues;
    if !state.issues.is_empty() {
        surface.toast(LogLevel::Error, "配置校验未通过");
    } else if !saved_sections.is_empty() {
        surface.toast(
            LogLevel::Info,
            &format!("已保存 {} 配置", saved_sections.join(" · ")),
        );
    }
}

async fn handle_event(
    surface: &Surface,
    state: &mut ConfigTreeState,
    editing: &mut Option<PendingEdit>,
    dom: &mut Option<MountedDom>,
    ev: UiEvent,
) -> bool {
    match ev {
        UiEvent::Mount(info) => {
            let params = parse_modal_params(info.params_json.as_deref());
            state.agent_id = params.agent_id;
            state.agent_name = params.agent_name;
            load_configs(state, params.section.as_deref(), surface).await;
            let mounted = dom.get_or_insert_with(|| MountedDom::mount(surface));
            let rows = state.rows("zh");
            mounted.sync(surface, state, &rows, editing.as_ref());
            surface.focus(&mounted.list);
            true
        }
        UiEvent::Activate(params_raw) => {
            let params = parse_modal_params(params_raw.as_deref());
            state.agent_id = params.agent_id;
            state.agent_name = params.agent_name;
            load_configs(state, params.section.as_deref(), surface).await;
            true
        }
        UiEvent::Select((id, index)) if id == "config-list" => {
            state.selected = index as usize;
            true
        }
        UiEvent::ActivateItem((id, index)) if id == "config-list" => {
            state.selected = index as usize;
            activate_selected(state, editing, dom.as_ref());
            true
        }
        UiEvent::Submit((_, raw)) => {
            if let Some(pending) = editing.take() {
                apply_edit(state, pending.action, raw, surface);
                if let Some(m) = dom.as_ref() {
                    m.edit_input.set_input_value("");
                }
                true
            } else {
                false
            }
        }
        UiEvent::Key(key) => handle_key(surface, state, editing, dom.as_ref(), key).await,
        _ => false,
    }
}

fn begin_edit(
    editing: &mut Option<PendingEdit>,
    dom: Option<&MountedDom>,
    prompt: impl Into<String>,
    initial: String,
    password: bool,
    action: EditAction,
) {
    if let Some(m) = dom {
        m.edit_input.set_input_value(&initial);
    }
    *editing = Some(PendingEdit {
        prompt: prompt.into(),
        password,
        action,
    });
}

fn activate_selected(
    state: &mut ConfigTreeState,
    editing: &mut Option<PendingEdit>,
    dom: Option<&MountedDom>,
) {
    let rows = state.rows("zh");
    let Some(row) = rows.get(state.selected) else {
        return;
    };
    match row.kind.clone() {
        RowKind::Integration { id, name } => begin_edit(
            editing,
            dom,
            format!("设置 {name} API Key（留空取消）："),
            String::new(),
            true,
            EditAction::SetIntegrationKey { id },
        ),
        RowKind::MapEntry { .. }
        | RowKind::ObjectHeader { .. }
        | RowKind::MultiSelectHeader { .. }
        | RowKind::StringListHeader { .. }
        | RowKind::KvMapHeader { .. } => state.toggle_expand(&row.row_id),
        RowKind::AddMapEntry {
            map_path,
            item_label,
            fields,
        } => begin_edit(
            editing,
            dom,
            format!("新增 {item_label} 名称："),
            String::new(),
            false,
            EditAction::AddMapEntry {
                map_path,
                defaults: fields,
            },
        ),
        RowKind::FieldBool { path, default } => {
            let next = toggle_bool_value(state.value_at(&path), default);
            state.set_value_at(&path, Value::Bool(next));
        }
        RowKind::FieldSelect { path, options } => {
            if options.is_empty() {
                return;
            }
            let cur = state.value_at(&path).and_then(Value::as_str).unwrap_or("");
            let pos = options.iter().position(|o| o == cur).unwrap_or(0);
            let next = options[(pos + 1) % options.len()].clone();
            state.set_value_at(&path, Value::String(next));
        }
        RowKind::MultiSelectOption { path, option_value } => {
            state.toggle_multi_select(&path, &option_value);
        }
        RowKind::FieldString { path, secret } => {
            let initial = if secret {
                String::new()
            } else {
                state
                    .value_at(&path)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            let prompt = if secret {
                format!("设置 {}（只写，留空保持不变）：", row.label.trim())
            } else {
                format!("编辑 {}：", row.label.trim())
            };
            let action = if secret {
                EditAction::SetSecret { path }
            } else {
                EditAction::SetString { path }
            };
            begin_edit(editing, dom, prompt, initial, secret, action);
        }
        RowKind::FieldInteger { path } => {
            let initial = state
                .value_at(&path)
                .and_then(Value::as_i64)
                .map(|n| n.to_string())
                .unwrap_or_default();
            begin_edit(
                editing,
                dom,
                format!("编辑 {}（整数，留空清除）：", row.label.trim()),
                initial,
                false,
                EditAction::SetInteger { path },
            );
        }
        RowKind::AddStringListItem { list_path } => begin_edit(
            editing,
            dom,
            "添加列表项：",
            String::new(),
            false,
            EditAction::AddStringListItem { list_path },
        ),
        RowKind::StringListItem { list_path, index } => begin_edit(
            editing,
            dom,
            "编辑列表项：",
            row.label.trim().to_string(),
            false,
            EditAction::EditStringListItem { list_path, index },
        ),
        RowKind::AddKvMapItem { map_path } => begin_edit(
            editing,
            dom,
            "新增键值（格式 KEY=VALUE）：",
            String::new(),
            false,
            EditAction::AddKvEntry { map_path },
        ),
        RowKind::KvMapItem {
            map_path,
            entry_key,
            secret,
        } => {
            let initial = if secret {
                String::new()
            } else {
                let mut full = map_path.clone();
                full.push(entry_key.clone());
                state
                    .value_at(&full)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            begin_edit(
                editing,
                dom,
                format!("编辑 `{entry_key}`："),
                initial,
                secret,
                EditAction::EditKvValue {
                    map_path,
                    entry_key,
                },
            );
        }
    }
}

fn apply_edit(state: &mut ConfigTreeState, action: EditAction, raw: String, surface: &Surface) {
    match action {
        EditAction::SetIntegrationKey { id } => state.integrations.set_key(&id, raw),
        EditAction::SetString { path } => state.set_value_at(&path, Value::String(raw)),
        EditAction::SetSecret { path } => state.set_secret_at(&path, raw),
        EditAction::SetInteger { path } => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                state.set_value_at(&path, Value::Null);
            } else if let Ok(n) = trimmed.parse::<i64>() {
                state.set_value_at(&path, json!(n));
            } else {
                surface.toast(LogLevel::Error, "请输入有效整数");
            }
        }
        EditAction::AddMapEntry { map_path, defaults } => {
            if let Err(err) = state.add_map_entry(&map_path, &raw, &defaults) {
                surface.toast(LogLevel::Error, &err);
            }
        }
        EditAction::RenameMapEntry { map_path, old_key } => {
            if let Err(err) = state.rename_map_entry(&map_path, &old_key, &raw) {
                surface.toast(LogLevel::Error, &err);
            }
        }
        EditAction::AddStringListItem { list_path } => state.push_string_list(&list_path, raw),
        EditAction::EditStringListItem { list_path, index } => {
            state.set_string_list_item(&list_path, index, raw);
        }
        EditAction::AddKvEntry { map_path } => match raw.split_once('=') {
            Some((k, v)) if !k.trim().is_empty() => {
                let mut full = map_path;
                full.push(k.trim().to_string());
                state.set_value_at(&full, Value::String(v.to_string()));
            }
            _ => surface.toast(LogLevel::Error, "格式应为 KEY=VALUE"),
        },
        EditAction::EditKvValue {
            map_path,
            entry_key,
        } => {
            let mut full = map_path;
            full.push(entry_key);
            state.set_value_at(&full, Value::String(raw));
        }
    }
}

async fn handle_key(
    surface: &Surface,
    state: &mut ConfigTreeState,
    editing: &mut Option<PendingEdit>,
    dom: Option<&MountedDom>,
    key: KeyEvent,
) -> bool {
    if editing.is_some() {
        if key.code == "Esc" {
            *editing = None;
            if let Some(m) = dom {
                m.edit_input.set_input_value("");
            }
            return true;
        }
        return false;
    }
    match key.code.as_str() {
        "Esc" => {
            let _ = surface.close_modal();
            true
        }
        "Tab" | "]" => {
            state.switch_module(1);
            true
        }
        "[" => {
            state.switch_module(-1);
            true
        }
        "Up" | "k" => {
            state.selected = state.selected.saturating_sub(1);
            true
        }
        "Down" | "j" => {
            let len = state.rows("zh").len();
            if state.selected + 1 < len {
                state.selected += 1;
            }
            true
        }
        "Enter" | " " => {
            activate_selected(state, editing, dom);
            true
        }
        "s" | "Ctrl+s" => {
            save_dirty(state, surface).await;
            true
        }
        "R" => {
            let (req, toast_msg) = match state.agent_id.clone() {
                Some(agent_id) => (
                    ChatConfigRpc::ListConfigs {
                        agent_id: Some(agent_id),
                    },
                    "已重新加载 Agent 配置",
                ),
                None => (ChatConfigRpc::ReloadConfigs, "已从磁盘重载配置"),
            };
            match call_center_config(&req).await {
                Ok(val) => match parse_configs_response(val) {
                    Ok((integrations, modules)) => {
                        state.load_all(integrations, modules, None);
                        surface.toast(LogLevel::Info, toast_msg);
                    }
                    Err(err) => {
                        state.issues = vec![err.clone()];
                        surface.toast(LogLevel::Error, &err);
                    }
                },
                Err(err) => {
                    state.issues = vec![err.clone()];
                    surface.toast(LogLevel::Error, &err);
                }
            }
            true
        }
        "a" => {
            let rows = state.rows("zh");
            if let Some(add_row) = rows.iter().find(|r| {
                matches!(
                    r.kind,
                    RowKind::AddMapEntry { .. }
                        | RowKind::AddStringListItem { .. }
                        | RowKind::AddKvMapItem { .. }
                )
            }) {
                let target_idx = rows
                    .iter()
                    .position(|r| r.row_id == add_row.row_id)
                    .unwrap_or(0);
                state.selected = target_idx;
                activate_selected(state, editing, dom);
            }
            true
        }
        "r" => {
            let rows = state.rows("zh");
            if let Some(RowKind::MapEntry {
                map_path,
                entry_key,
                ..
            }) = rows.get(state.selected).map(|r| r.kind.clone())
            {
                begin_edit(
                    editing,
                    dom,
                    format!("重命名 `{entry_key}`："),
                    entry_key.clone(),
                    false,
                    EditAction::RenameMapEntry {
                        map_path,
                        old_key: entry_key,
                    },
                );
            }
            true
        }
        "d" => {
            let rows = state.rows("zh");
            if let Some(row) = rows.get(state.selected) {
                match row.kind.clone() {
                    RowKind::Integration { id, .. } => state.integrations.clear_key(&id),
                    RowKind::FieldString { path, secret: true } => state.clear_secret_at(&path),
                    RowKind::MapEntry {
                        map_path,
                        entry_key,
                        ..
                    }
                    | RowKind::KvMapItem {
                        map_path,
                        entry_key,
                        ..
                    } => state.remove_map_entry(&map_path, &entry_key),
                    RowKind::StringListItem { list_path, index } => {
                        state.remove_string_list_item(&list_path, index);
                    }
                    _ => {}
                }
            }
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_configs_response_validates_modules_and_integrations() {
        assert!(parse_configs_response(json!({})).is_err());
        assert!(parse_configs_response(json!({ "modules": "bad" })).is_err());
        assert!(parse_configs_response(json!({ "modules": [{ "module_id": "x" }] })).is_err());
        assert!(parse_configs_response(json!({ "modules": [], "integrations": "bad" })).is_err());
        let (integrations, modules) = parse_configs_response(json!({
            "modules": [],
            "integrations": [
                {
                    "id": "zhipu",
                    "name": "Zhipu (GLM Coding Plan)",
                    "configured": true,
                    "key_hint": "sk-...1234",
                    "models": []
                }
            ]
        }))
        .unwrap();
        assert_eq!(modules.len(), 0);
        assert_eq!(integrations.len(), 1);
        assert_eq!(integrations[0].id, "zhipu");
    }

    #[test]
    fn parse_modal_params_extracts_optional_section_and_agent_scope() {
        assert_eq!(parse_modal_params(None), ConfigModalParams::default());
        assert_eq!(
            parse_modal_params(Some(
                r#"{"agent_id":" a-1 ","agent_name":" Alpha ","section":"agent"}"#
            )),
            ConfigModalParams {
                section: Some("agent".into()),
                agent_id: Some("a-1".into()),
                agent_name: Some("Alpha".into()),
            }
        );
        assert_eq!(
            parse_modal_params(Some(r#"{"agent_id":"   ","section":"providers"}"#)),
            ConfigModalParams {
                section: Some("providers".into()),
                agent_id: None,
                agent_name: None,
            }
        );
    }

    #[test]
    fn toggle_bool_value_respects_schema_default_false() {
        assert!(toggle_bool_value(None, false));
        assert!(!toggle_bool_value(None, true));
        assert!(!toggle_bool_value(Some(&Value::Bool(true)), false));
        assert!(toggle_bool_value(Some(&Value::Bool(false)), true));
    }

    #[test]
    fn save_targets_skips_unmodified_active_module_when_only_integrations_are_dirty() {
        let mut state = ConfigTreeState::default();
        let mcp: ModuleConfigEntry = serde_json::from_value(json!({
            "module_id": "ghcr.io/sheason2019/ride-std-ext-mcp",
            "section": "mcp",
            "title": "MCP",
            "order": 20,
            "root": crate::config_schema::sample_mcp_node(),
            "value": {}
        }))
        .unwrap();
        state.load_all(
            vec![IntegrationEntry {
                id: "zhipu".into(),
                name: "Zhipu (GLM Coding Plan)".into(),
                configured: false,
                key_hint: None,
                models: vec![],
            }],
            vec![mcp],
            None,
        );
        state
            .integrations
            .set_key("zhipu", "sk-zhipu-123456".into());
        // Switch away to an unmodified module tab before saving.
        state.switch_module(1);
        assert!(!state.on_integrations_tab);
        assert_eq!(state.active_module, 0);
        assert_eq!(save_targets(&state), (true, Vec::new()));
    }
}
