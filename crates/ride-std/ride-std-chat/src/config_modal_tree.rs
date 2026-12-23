//! Pure tree flattening and mutation helpers for the declarative TUI `/config` modal.

use crate::config_schema::{
    ConfigField, ConfigNode, ModuleConfigEntry, field_default, is_field_visible, pick_i18n,
    strip_hidden_fields,
};
use crate::provider_config::IntegrationsTabState;
use crate::ride::std_provider::provider::IntegrationEntry;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    Integration {
        id: String,
        name: String,
    },
    MapEntry {
        map_path: Vec<String>,
        entry_key: String,
        fields: Vec<ConfigFieldLite>,
        expanded: bool,
    },
    AddMapEntry {
        map_path: Vec<String>,
        item_label: String,
        fields: Vec<ConfigFieldLite>,
    },
    ObjectHeader {
        path: Vec<String>,
        expanded: bool,
    },
    FieldString {
        path: Vec<String>,
        secret: bool,
    },
    FieldInteger {
        path: Vec<String>,
    },
    FieldBool {
        path: Vec<String>,
        default: bool,
    },
    FieldSelect {
        path: Vec<String>,
        options: Vec<String>,
    },
    MultiSelectHeader {
        path: Vec<String>,
        expanded: bool,
    },
    MultiSelectOption {
        path: Vec<String>,
        option_value: String,
    },
    StringListHeader {
        path: Vec<String>,
        expanded: bool,
    },
    StringListItem {
        list_path: Vec<String>,
        index: usize,
    },
    AddStringListItem {
        list_path: Vec<String>,
    },
    KvMapHeader {
        path: Vec<String>,
        expanded: bool,
    },
    KvMapItem {
        map_path: Vec<String>,
        entry_key: String,
        secret: bool,
    },
    AddKvMapItem {
        map_path: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigFieldLite {
    pub key: String,
    pub default_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatRow {
    pub row_id: String,
    pub label: String,
    pub subtitle: Option<String>,
    pub badge: Option<String>,
    pub kind: RowKind,
}

#[derive(Default)]
pub struct ConfigTreeState {
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    pub integrations: IntegrationsTabState,
    pub on_integrations_tab: bool,
    pub modules: Vec<ModuleConfigEntry>,
    pub active_module: usize,
    pub drafts: Vec<Value>,
    pub dirty: Vec<bool>,
    pub expanded: BTreeSet<String>,
    pub selected: usize,
    pub issues: Vec<String>,
}

impl ConfigTreeState {
    pub fn has_integrations_tab(&self) -> bool {
        !self.integrations.is_empty()
    }

    pub fn load_all(
        &mut self,
        integrations: Vec<IntegrationEntry>,
        modules: Vec<ModuleConfigEntry>,
        preferred_section: Option<&str>,
    ) {
        let prev_section = preferred_section.map(str::to_string).or_else(|| {
            if self.on_integrations_tab {
                Some("integrations".into())
            } else {
                self.current_entry().map(|e| e.contribution.section.clone())
            }
        });
        self.integrations.load(integrations);
        self.drafts = modules
            .iter()
            .map(|m| {
                if m.contribution.value.is_null() {
                    field_default(&m.contribution.root)
                } else {
                    m.contribution.value.clone()
                }
            })
            .collect();
        self.dirty = vec![false; modules.len()];
        self.modules = modules;
        self.issues.clear();

        if prev_section.as_deref() == Some("integrations") && self.has_integrations_tab() {
            self.on_integrations_tab = true;
        } else if let Some(sec) = prev_section.as_deref()
            && let Some(idx) = self
                .modules
                .iter()
                .position(|m| m.contribution.section == sec)
        {
            self.on_integrations_tab = false;
            self.active_module = idx;
        } else if self.has_integrations_tab() {
            self.on_integrations_tab = true;
            self.active_module = 0;
        } else {
            self.on_integrations_tab = false;
            if self.active_module >= self.modules.len() {
                self.active_module = 0;
            }
        }
        self.selected = 0;
    }

    #[cfg(test)]
    pub fn load_modules(
        &mut self,
        modules: Vec<ModuleConfigEntry>,
        preferred_section: Option<&str>,
    ) {
        self.load_all(Vec::new(), modules, preferred_section);
    }

    pub fn current_entry(&self) -> Option<&ModuleConfigEntry> {
        (!self.on_integrations_tab)
            .then(|| self.modules.get(self.active_module))
            .flatten()
    }

    pub fn current_draft(&self) -> Option<&Value> {
        (!self.on_integrations_tab)
            .then(|| self.drafts.get(self.active_module))
            .flatten()
    }

    pub fn current_draft_mut(&mut self) -> Option<&mut Value> {
        (!self.on_integrations_tab)
            .then(|| self.drafts.get_mut(self.active_module))
            .flatten()
    }

    pub fn mark_dirty(&mut self) {
        if let Some(flag) = self.dirty.get_mut(self.active_module) {
            *flag = true;
        }
    }

    pub fn is_dirty(&self) -> bool {
        if self.on_integrations_tab {
            self.integrations.is_dirty()
        } else {
            self.dirty.get(self.active_module).copied().unwrap_or(false)
        }
    }

    pub fn any_dirty(&self) -> bool {
        self.integrations.is_dirty() || self.dirty.iter().any(|&d| d)
    }

    pub fn switch_module(&mut self, delta: isize) {
        let offset = usize::from(self.has_integrations_tab());
        let total = offset + self.modules.len();
        if total == 0 {
            return;
        }
        let cur = if self.on_integrations_tab {
            0
        } else {
            offset + self.active_module
        };
        let next = (cur as isize + delta).rem_euclid(total as isize) as usize;
        if offset == 1 && next == 0 {
            self.on_integrations_tab = true;
        } else {
            self.on_integrations_tab = false;
            self.active_module = next - offset;
        }
        self.selected = 0;
        self.issues.clear();
    }

    pub fn cleaned_module_value(&self, index: usize) -> Option<Value> {
        let entry = self.modules.get(index)?;
        let draft = self.drafts.get(index)?;
        Some(strip_hidden_fields(&entry.contribution.root, draft))
    }

    pub fn rows(&self, lang: &str) -> Vec<FlatRow> {
        if self.on_integrations_tab && self.has_integrations_tab() {
            return self
                .integrations
                .entries
                .iter()
                .map(|entry| {
                    let models = entry
                        .models
                        .iter()
                        .map(|m| m.name.as_str())
                        .collect::<Vec<_>>()
                        .join(" · ");
                    FlatRow {
                        row_id: format!("integration:{}", entry.id),
                        label: entry.name.clone(),
                        subtitle: (!models.is_empty()).then_some(models),
                        badge: Some(self.integrations.badge_for(entry)),
                        kind: RowKind::Integration {
                            id: entry.id.clone(),
                            name: entry.name.clone(),
                        },
                    }
                })
                .collect();
        }
        let (Some(entry), Some(draft)) = (self.current_entry(), self.current_draft()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let root_path = Vec::new();
        flatten_node(
            &entry.contribution.root,
            draft,
            &root_path,
            0,
            &self.expanded,
            lang,
            &mut out,
        );
        out
    }

    pub fn toggle_expand(&mut self, id: &str) {
        if !self.expanded.remove(id) {
            self.expanded.insert(id.to_string());
        }
    }

    pub fn set_value_at(&mut self, path: &[String], next: Value) {
        if let Some(root) = self.current_draft_mut() {
            write_path(root, path, next);
            self.mark_dirty();
        }
    }

    pub fn set_secret_at(&mut self, path: &[String], raw: String) {
        let Some((key, parent)) = path.split_last() else {
            return;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(root) = self.current_draft_mut() {
            let map = ensure_object_mut(root, parent);
            map.insert(key.clone(), Value::String(trimmed.to_string()));
            map.remove(&format!("clear_{key}"));
            self.mark_dirty();
        }
    }

    pub fn clear_secret_at(&mut self, path: &[String]) {
        let Some((key, parent)) = path.split_last() else {
            return;
        };
        if let Some(root) = self.current_draft_mut() {
            let map = ensure_object_mut(root, parent);
            map.remove(key);
            if map
                .get(&format!("{key}_configured"))
                .and_then(Value::as_bool)
                == Some(true)
            {
                map.insert(format!("clear_{key}"), Value::Bool(true));
            } else {
                map.remove(&format!("clear_{key}"));
            }
            self.mark_dirty();
        }
    }

    pub fn value_at(&self, path: &[String]) -> Option<&Value> {
        read_path(self.current_draft()?, path)
    }

    pub fn add_map_entry(
        &mut self,
        map_path: &[String],
        key: &str,
        defaults: &[ConfigFieldLite],
    ) -> Result<(), String> {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            return Err("名称不能为空".into());
        }
        let Some(root) = self.current_draft_mut() else {
            return Err("未选中模块".into());
        };
        let map = ensure_object_mut(root, map_path);
        if map.contains_key(trimmed) {
            return Err(format!("`{trimmed}` 已存在"));
        }
        let mut entry_obj = Map::new();
        for f in defaults {
            if let Ok(val) = serde_json::from_str::<Value>(&f.default_json)
                && !val.is_null()
            {
                entry_obj.insert(f.key.clone(), val);
            }
        }
        map.insert(trimmed.to_string(), Value::Object(entry_obj));
        let mut full = map_path.to_vec();
        full.push(trimmed.to_string());
        self.expanded.insert(join_id(&full));
        self.mark_dirty();
        Ok(())
    }

    pub fn rename_map_entry(
        &mut self,
        map_path: &[String],
        old_key: &str,
        new_key: &str,
    ) -> Result<(), String> {
        let trimmed = new_key.trim();
        if trimmed.is_empty() {
            return Err("名称不能为空".into());
        }
        if trimmed == old_key {
            return Ok(());
        }
        let Some(root) = self.current_draft_mut() else {
            return Err("未选中模块".into());
        };
        let map = ensure_object_mut(root, map_path);
        if map.contains_key(trimmed) {
            return Err(format!("`{trimmed}` 已存在"));
        }
        if let Some(val) = map.remove(old_key) {
            map.insert(trimmed.to_string(), val);
            let mut old_id = map_path.to_vec();
            old_id.push(old_key.to_string());
            let mut new_id = map_path.to_vec();
            new_id.push(trimmed.to_string());
            if self.expanded.remove(&join_id(&old_id)) {
                self.expanded.insert(join_id(&new_id));
            }
            self.mark_dirty();
        }
        Ok(())
    }

    pub fn remove_map_entry(&mut self, map_path: &[String], key: &str) {
        if let Some(root) = self.current_draft_mut()
            && let Some(Value::Object(map)) = read_path_mut(root, map_path)
            && map.remove(key).is_some()
        {
            self.mark_dirty();
        }
    }

    pub fn toggle_multi_select(&mut self, path: &[String], option: &str) {
        if let Some(root) = self.current_draft_mut() {
            let arr = ensure_array_mut(root, path);
            if let Some(pos) = arr.iter().position(|v| v.as_str() == Some(option)) {
                arr.remove(pos);
            } else {
                arr.push(Value::String(option.to_string()));
            }
            self.mark_dirty();
        }
    }

    pub fn push_string_list(&mut self, path: &[String], item: String) {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(root) = self.current_draft_mut() {
            ensure_array_mut(root, path).push(Value::String(trimmed.to_string()));
            self.expanded.insert(join_id(path));
            self.mark_dirty();
        }
    }

    pub fn set_string_list_item(&mut self, path: &[String], index: usize, value: String) {
        if let Some(root) = self.current_draft_mut()
            && let Some(Value::Array(arr)) = read_path_mut(root, path)
            && let Some(slot) = arr.get_mut(index)
        {
            *slot = Value::String(value);
            self.mark_dirty();
        }
    }

    pub fn remove_string_list_item(&mut self, path: &[String], index: usize) {
        if let Some(root) = self.current_draft_mut()
            && let Some(Value::Array(arr)) = read_path_mut(root, path)
            && index < arr.len()
        {
            arr.remove(index);
            self.mark_dirty();
        }
    }
}

fn join_id(path: &[String]) -> String {
    if path.is_empty() {
        "$".into()
    } else {
        path.join("/")
    }
}

fn indent(depth: usize, text: &str) -> String {
    format!("{}{text}", "  ".repeat(depth))
}

fn fields_lite(fields: &[ConfigField]) -> Vec<ConfigFieldLite> {
    fields
        .iter()
        .map(|f| ConfigFieldLite {
            key: f.key.clone(),
            default_json: field_default(&f.schema).to_string(),
        })
        .collect()
}

fn entry_summary(val: &Value, summary_fields: &[String]) -> Option<String> {
    let obj = val.as_object()?;
    let parts: Vec<&str> = summary_fields
        .iter()
        .filter_map(|k| obj.get(k).and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

struct FlattenCtx<'a> {
    expanded: &'a BTreeSet<String>,
    lang: &'a str,
    out: &'a mut Vec<FlatRow>,
}

fn flatten_fields(
    fields: &[ConfigField],
    val: &Value,
    parent_path: &[String],
    depth: usize,
    expanded: &BTreeSet<String>,
    lang: &str,
    out: &mut Vec<FlatRow>,
) {
    let mut ctx = FlattenCtx {
        expanded,
        lang,
        out,
    };
    flatten_fields_ctx(fields, val, parent_path, depth, &mut ctx);
}

fn flatten_fields_ctx(
    fields: &[ConfigField],
    val: &Value,
    parent_path: &[String],
    depth: usize,
    ctx: &mut FlattenCtx<'_>,
) {
    let empty = Map::new();
    let obj = val.as_object().unwrap_or(&empty);
    for field in fields {
        if !is_field_visible(field, obj, fields) {
            continue;
        }
        let mut path = parent_path.to_vec();
        path.push(field.key.clone());
        let id = join_id(&path);
        let label = pick_i18n(&field.label, &field.label_i18n, ctx.lang);
        let child = obj.get(&field.key).unwrap_or(&Value::Null);
        match &field.schema {
            ConfigNode::MultiSelect { options } => {
                flatten_multi_select(&path, &id, &label, child, options, depth, ctx);
            }
            ConfigNode::StringList { .. } => {
                flatten_string_list(&path, &id, &label, child, depth, ctx);
            }
            ConfigNode::KvMap { secret_values, .. } => {
                flatten_kv_map(&path, &id, &label, child, *secret_values, depth, ctx);
            }
            ConfigNode::Object { fields: sub_fields } => {
                let is_open = ctx.expanded.contains(&id);
                let glyph = if is_open { "▾" } else { "▸" };
                ctx.out.push(FlatRow {
                    row_id: id,
                    label: indent(depth, &format!("{glyph} {label}")),
                    subtitle: None,
                    badge: None,
                    kind: RowKind::ObjectHeader {
                        path: path.clone(),
                        expanded: is_open,
                    },
                });
                if is_open {
                    flatten_fields_ctx(sub_fields, child, &path, depth + 1, ctx);
                }
            }
            ConfigNode::NamedMap { .. } => {
                flatten_node(
                    &field.schema,
                    child,
                    &path,
                    depth,
                    ctx.expanded,
                    ctx.lang,
                    ctx.out,
                );
            }
            _ => {
                let row = flatten_leaf_field(field, obj, path, id, child, depth, ctx.lang);
                ctx.out.push(row);
            }
        }
    }
}

fn flatten_leaf_field(
    field: &ConfigField,
    parent_obj: &Map<String, Value>,
    path: Vec<String>,
    row_id: String,
    child: &Value,
    depth: usize,
    lang: &str,
) -> FlatRow {
    let field_key = field.key.as_str();
    let label = pick_i18n(&field.label, &field.label_i18n, lang);
    match &field.schema {
        ConfigNode::String { default, .. } => {
            let shown = child
                .as_str()
                .or(default.as_deref())
                .filter(|s| !s.is_empty())
                .unwrap_or("(空)");
            FlatRow {
                row_id,
                label: indent(depth, &label),
                subtitle: None,
                badge: Some(shown.to_string()),
                kind: RowKind::FieldString {
                    path,
                    secret: false,
                },
            }
        }
        ConfigNode::Secret { .. } => {
            let shown = if child.as_str().is_some_and(|s| !s.is_empty()) {
                "•••••• (待保存)".to_string()
            } else if parent_obj
                .get(&format!("clear_{field_key}"))
                .and_then(Value::as_bool)
                == Some(true)
            {
                "(待清除)".to_string()
            } else if parent_obj
                .get(&format!("{field_key}_configured"))
                .and_then(Value::as_bool)
                == Some(true)
            {
                match parent_obj
                    .get(&format!("{field_key}_hint"))
                    .and_then(Value::as_str)
                {
                    Some(hint) => format!("已配置 ({hint})"),
                    None => "已配置".to_string(),
                }
            } else {
                "(未设置)".to_string()
            };
            FlatRow {
                row_id,
                label: indent(depth, &label),
                subtitle: None,
                badge: Some(shown),
                kind: RowKind::FieldString { path, secret: true },
            }
        }
        ConfigNode::Integer { default, .. } => {
            let shown = child
                .as_i64()
                .or(*default)
                .map_or_else(|| "(空)".to_string(), |n| n.to_string());
            FlatRow {
                row_id,
                label: indent(depth, &label),
                subtitle: None,
                badge: Some(shown),
                kind: RowKind::FieldInteger { path },
            }
        }
        ConfigNode::Boolean { default } => {
            let on = child.as_bool().unwrap_or(*default);
            FlatRow {
                row_id,
                label: indent(depth, &label),
                subtitle: None,
                badge: Some(if on { "开启" } else { "关闭" }.into()),
                kind: RowKind::FieldBool {
                    path,
                    default: *default,
                },
            }
        }
        ConfigNode::Select { default, options } => {
            let cur = child
                .as_str()
                .or(default.as_deref())
                .or_else(|| options.first().map(|o| o.value.as_str()))
                .unwrap_or("");
            let shown = options.iter().find(|o| o.value == cur).map_or_else(
                || cur.to_string(),
                |o| pick_i18n(&o.label, &o.label_i18n, lang),
            );
            FlatRow {
                row_id,
                label: indent(depth, &label),
                subtitle: None,
                badge: Some(shown),
                kind: RowKind::FieldSelect {
                    path,
                    options: options.iter().map(|o| o.value.clone()).collect(),
                },
            }
        }
        _ => unreachable!("non-leaf node routed in flatten_fields_ctx"),
    }
}

fn flatten_multi_select(
    path: &[String],
    id: &str,
    label: &str,
    child: &Value,
    options: &[crate::config_schema::SelectOption],
    depth: usize,
    ctx: &mut FlattenCtx<'_>,
) {
    let is_open = ctx.expanded.contains(id);
    let selected: Vec<&str> = child
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let glyph = if is_open { "▾" } else { "▸" };
    ctx.out.push(FlatRow {
        row_id: id.to_string(),
        label: indent(depth, &format!("{glyph} {label}")),
        subtitle: None,
        badge: Some(if selected.is_empty() {
            "未选".into()
        } else {
            selected.join(", ")
        }),
        kind: RowKind::MultiSelectHeader {
            path: path.to_vec(),
            expanded: is_open,
        },
    });
    if !is_open {
        return;
    }
    for opt in options {
        let checked = selected.contains(&opt.value.as_str());
        let opt_label = pick_i18n(&opt.label, &opt.label_i18n, ctx.lang);
        ctx.out.push(FlatRow {
            row_id: format!("{id}/{}", opt.value),
            label: indent(
                depth + 1,
                &format!("{} {opt_label}", if checked { "[x]" } else { "[ ]" }),
            ),
            subtitle: None,
            badge: None,
            kind: RowKind::MultiSelectOption {
                path: path.to_vec(),
                option_value: opt.value.clone(),
            },
        });
    }
}

fn flatten_string_list(
    path: &[String],
    id: &str,
    label: &str,
    child: &Value,
    depth: usize,
    ctx: &mut FlattenCtx<'_>,
) {
    let is_open = ctx.expanded.contains(id);
    let items = child.as_array().cloned().unwrap_or_default();
    let glyph = if is_open { "▾" } else { "▸" };
    ctx.out.push(FlatRow {
        row_id: id.to_string(),
        label: indent(depth, &format!("{glyph} {label}")),
        subtitle: None,
        badge: Some(format!("{} 项", items.len())),
        kind: RowKind::StringListHeader {
            path: path.to_vec(),
            expanded: is_open,
        },
    });
    if !is_open {
        return;
    }
    for (idx, item) in items.iter().enumerate() {
        ctx.out.push(FlatRow {
            row_id: format!("{id}/[{idx}]"),
            label: indent(depth + 1, item.as_str().unwrap_or("")),
            subtitle: None,
            badge: None,
            kind: RowKind::StringListItem {
                list_path: path.to_vec(),
                index: idx,
            },
        });
    }
    ctx.out.push(FlatRow {
        row_id: format!("{id}/+add"),
        label: indent(depth + 1, "+ 添加一项"),
        subtitle: None,
        badge: None,
        kind: RowKind::AddStringListItem {
            list_path: path.to_vec(),
        },
    });
}

fn flatten_kv_map(
    path: &[String],
    id: &str,
    label: &str,
    child: &Value,
    secret_values: bool,
    depth: usize,
    ctx: &mut FlattenCtx<'_>,
) {
    let is_open = ctx.expanded.contains(id);
    let count = child.as_object().map_or(0, Map::len);
    let glyph = if is_open { "▾" } else { "▸" };
    ctx.out.push(FlatRow {
        row_id: id.to_string(),
        label: indent(depth, &format!("{glyph} {label}")),
        subtitle: None,
        badge: Some(format!("{count} 项")),
        kind: RowKind::KvMapHeader {
            path: path.to_vec(),
            expanded: is_open,
        },
    });
    if !is_open {
        return;
    }
    if let Some(map) = child.as_object() {
        for (k, v) in map {
            let shown = if secret_values {
                "••••••".to_string()
            } else {
                v.as_str().unwrap_or("").to_string()
            };
            ctx.out.push(FlatRow {
                row_id: format!("{id}/{k}"),
                label: indent(depth + 1, k),
                subtitle: None,
                badge: Some(shown),
                kind: RowKind::KvMapItem {
                    map_path: path.to_vec(),
                    entry_key: k.clone(),
                    secret: secret_values,
                },
            });
        }
    }
    ctx.out.push(FlatRow {
        row_id: format!("{id}/+add"),
        label: indent(depth + 1, "+ 添加键值"),
        subtitle: None,
        badge: None,
        kind: RowKind::AddKvMapItem {
            map_path: path.to_vec(),
        },
    });
}

fn flatten_node(
    node: &ConfigNode,
    val: &Value,
    path: &[String],
    depth: usize,
    expanded: &BTreeSet<String>,
    lang: &str,
    out: &mut Vec<FlatRow>,
) {
    match node {
        ConfigNode::Object { fields } => {
            flatten_fields(fields, val, path, depth, expanded, lang, out);
        }
        ConfigNode::NamedMap {
            item_label,
            item_label_i18n,
            summary_fields,
            fields,
            ..
        } => {
            let localized_item = pick_i18n(item_label, item_label_i18n, lang);
            let lite = fields_lite(fields);
            if let Some(map) = val.as_object() {
                for (entry_key, entry_val) in map {
                    let mut entry_path = path.to_vec();
                    entry_path.push(entry_key.clone());
                    let id = join_id(&entry_path);
                    let is_open = expanded.contains(&id);
                    let glyph = if is_open { "▾" } else { "▸" };
                    out.push(FlatRow {
                        row_id: id,
                        label: indent(depth, &format!("{glyph} {entry_key}")),
                        subtitle: entry_summary(entry_val, summary_fields),
                        badge: Some(localized_item.clone()),
                        kind: RowKind::MapEntry {
                            map_path: path.to_vec(),
                            entry_key: entry_key.clone(),
                            fields: lite.clone(),
                            expanded: is_open,
                        },
                    });
                    if is_open {
                        flatten_fields(
                            fields,
                            entry_val,
                            &entry_path,
                            depth + 1,
                            expanded,
                            lang,
                            out,
                        );
                    }
                }
            }
            out.push(FlatRow {
                row_id: format!("{}/+add-entry", join_id(path)),
                label: indent(depth, &format!("+ 添加 {localized_item}")),
                subtitle: None,
                badge: None,
                kind: RowKind::AddMapEntry {
                    map_path: path.to_vec(),
                    item_label: localized_item,
                    fields: lite,
                },
            });
        }
        _ => {}
    }
}

fn read_path<'a>(root: &'a Value, path: &[String]) -> Option<&'a Value> {
    let mut cur = root;
    for seg in path {
        cur = cur.as_object()?.get(seg)?;
    }
    Some(cur)
}

fn read_path_mut<'a>(root: &'a mut Value, path: &[String]) -> Option<&'a mut Value> {
    let mut cur = root;
    for seg in path {
        cur = cur.as_object_mut()?.get_mut(seg)?;
    }
    Some(cur)
}

fn ensure_object_mut<'a>(root: &'a mut Value, path: &[String]) -> &'a mut Map<String, Value> {
    let mut cur = root;
    for seg in path {
        if !cur.is_object() {
            *cur = Value::Object(Map::new());
        }
        cur = cur
            .as_object_mut()
            .expect("object")
            .entry(seg.clone())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    if !cur.is_object() {
        *cur = Value::Object(Map::new());
    }
    cur.as_object_mut().expect("object")
}

fn ensure_array_mut<'a>(root: &'a mut Value, path: &[String]) -> &'a mut Vec<Value> {
    if path.is_empty() {
        if !root.is_array() {
            *root = Value::Array(Vec::new());
        }
        return root.as_array_mut().expect("array");
    }
    let parent = ensure_object_mut(root, &path[..path.len() - 1]);
    let slot = parent
        .entry(path[path.len() - 1].clone())
        .or_insert_with(|| Value::Array(Vec::new()));
    if !slot.is_array() {
        *slot = Value::Array(Vec::new());
    }
    slot.as_array_mut().expect("array")
}

fn write_path(root: &mut Value, path: &[String], val: Value) {
    if path.is_empty() {
        *root = val;
        return;
    }
    let parent = ensure_object_mut(root, &path[..path.len() - 1]);
    parent.insert(path[path.len() - 1].clone(), val);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mcp_entry() -> ModuleConfigEntry {
        serde_json::from_value(json!({
            "module_id": "ghcr.io/sheason2019/ride-std-ext-mcp",
            "section": "mcp",
            "title": "MCP Servers",
            "order": 20,
            "root": crate::config_schema::sample_mcp_node(),
            "value": {
                "fs": { "enabled": true, "type": "stdio", "command": "npx" }
            }
        }))
        .unwrap()
    }

    #[test]
    fn tree_flattens_expands_switches_variant_and_cleans_hidden_keys() {
        let mut tree = ConfigTreeState::default();
        tree.load_modules(vec![mcp_entry()], Some("mcp"));
        assert_eq!(tree.rows("zh").len(), 2); // fs collapsed + add button

        tree.toggle_expand("fs");
        let open_rows = tree.rows("zh");
        assert!(open_rows.iter().any(|r| r.label.contains("Command")));
        assert!(!open_rows.iter().any(|r| r.label.contains("URL")));

        // Switch transport from stdio -> http and save-clean.
        tree.set_value_at(&["fs".into(), "type".into()], json!("http"));
        tree.set_value_at(
            &["fs".into(), "url".into()],
            json!("https://example.com/mcp"),
        );
        let after = tree.rows("zh");
        assert!(!after.iter().any(|r| r.label.contains("Command")));
        assert!(after.iter().any(|r| r.label.contains("URL")));

        let cleaned = tree.cleaned_module_value(tree.active_module).unwrap();
        assert_eq!(
            cleaned,
            json!({ "fs": { "enabled": true, "type": "http", "url": "https://example.com/mcp" } })
        );
    }

    #[test]
    fn add_rename_and_remove_map_entries_keep_state_consistent() {
        let mut tree = ConfigTreeState::default();
        tree.load_modules(vec![mcp_entry()], None);
        tree.add_map_entry(&[], "feishu", &[]).unwrap();
        assert!(tree.is_dirty());
        assert!(tree.expanded.contains("feishu"));
        tree.rename_map_entry(&[], "feishu", "lark").unwrap();
        assert!(tree.expanded.contains("lark"));
        tree.remove_map_entry(&[], "lark");
        assert!(
            tree.current_draft()
                .unwrap()
                .as_object()
                .unwrap()
                .get("lark")
                .is_none()
        );
    }

    #[test]
    fn integrations_tab_is_first_and_tracks_write_only_edits() {
        let mut tree = ConfigTreeState::default();
        tree.load_all(
            vec![IntegrationEntry {
                id: "zhipu".into(),
                name: "Zhipu (GLM Coding Plan)".into(),
                configured: true,
                key_hint: Some("sk-...9988".into()),
                models: vec![],
            }],
            vec![mcp_entry()],
            None,
        );
        assert!(tree.on_integrations_tab);
        let rows = tree.rows("zh");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].badge.as_deref(), Some("已配置 (sk-...9988)"));

        tree.integrations.clear_key("zhipu");
        assert!(tree.is_dirty());
        assert_eq!(tree.rows("zh")[0].badge.as_deref(), Some("(待清除)"));

        tree.switch_module(1);
        assert!(!tree.on_integrations_tab);
        assert_eq!(tree.active_module, 0);
        tree.switch_module(-1);
        assert!(tree.on_integrations_tab);
    }
}
