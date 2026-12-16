//! Direct WIT `ride:ratatui@0.3.0` composer state, slash completion, history recall, and attachments.

use base64::Engine;

use crate::model::SlashCommandItem;
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{Dimension, InputProps, KeyEvent, ListItem, SurfaceTone, Tone};
use crate::ui;

const HISTORY_LIMIT: usize = 64;
const MOD_CTRL: u8 = 1 << 1;
const MOD_ALT: u8 = 1 << 2;
const MOD_SUPER: u8 = 1 << 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerAction {
    Ignored,
    Redraw,
    Submit,
    WithdrawInbox,
    OpenWorkspace,
    FocusSubAgents,
    Interrupt,
    ArmEsc,
    AttachClipboardImage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedAttachment {
    pub bytes_base64: Option<String>,
    pub existing_url: Option<String>,
}

pub struct ComposerState {
    pub input: String,
    pub focused: bool,
    pub slash_selected: usize,
    pub slash_dismissed: bool,
    pub attachments: Vec<StagedAttachment>,
    pub history: Vec<String>,
    history_index: Option<usize>,
    history_draft: String,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            input: String::new(),
            focused: true,
            slash_selected: 0,
            slash_dismissed: false,
            attachments: Vec::new(),
            history: Vec::new(),
            history_index: None,
            history_draft: String::new(),
        }
    }
}

pub fn is_slash_line(input: &str) -> bool {
    let trimmed = input.trim_start();
    trimmed.starts_with('/') && !trimmed.contains('\n')
}

pub fn naming_command(input: &str) -> bool {
    is_slash_line(input)
        && !input
            .trim_start()
            .trim_start_matches('/')
            .chars()
            .any(char::is_whitespace)
}

pub fn complete_slash_line(input: &str, name: &str) -> String {
    let rest = input.trim_start().trim_start_matches('/');
    let args = rest
        .split_once(char::is_whitespace)
        .map(|(_, a)| a.trim_start())
        .unwrap_or("");
    if args.is_empty() {
        format!("/{name}")
    } else {
        format!("/{name} {args}")
    }
}

pub fn detect_image_path(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || t.contains('\n') {
        return None;
    }
    let raw = match t.strip_prefix("file://") {
        Some(rest) => rest,
        None => t.trim_matches('"').trim_matches('\''),
    };
    let candidate = if raw.len() > 2 && raw.starts_with('/') && raw.as_bytes()[2] == b':' {
        &raw[1..]
    } else {
        raw
    };
    let looks_like_path = candidate.starts_with('/')
        || candidate.starts_with("~/")
        || candidate.starts_with("./")
        || candidate.starts_with("../")
        || (candidate.len() > 2 && candidate.as_bytes()[1] == b':');
    (looks_like_path && !candidate.contains("://")).then(|| candidate.to_string())
}

impl ComposerState {
    pub fn attachment_token(n: usize) -> String {
        format!("[image #{n}]")
    }

    pub fn attach_bytes(&mut self, bytes: &[u8]) -> usize {
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        self.attach_base64(b64)
    }

    pub fn attach_base64(&mut self, bytes_base64: String) -> usize {
        self.attachments.push(StagedAttachment {
            bytes_base64: Some(bytes_base64),
            existing_url: None,
        });
        let n = self.attachments.len();
        self.input
            .push_str(&format!("{} ", Self::attachment_token(n)));
        n
    }

    pub fn attach_existing_url(&mut self, url: String) -> usize {
        self.attachments.push(StagedAttachment {
            bytes_base64: None,
            existing_url: Some(url),
        });
        let n = self.attachments.len();
        let token = Self::attachment_token(n);
        if !self.input.contains(&token) {
            self.input.push_str(&format!("{token} "));
        }
        n
    }

    pub fn slash_menu_open(&self) -> bool {
        naming_command(&self.input) && !self.slash_dismissed
    }

    pub fn matching_slash<'a>(
        &self,
        commands: &'a [SlashCommandItem],
    ) -> Vec<&'a SlashCommandItem> {
        if !naming_command(&self.input) {
            return Vec::new();
        }
        let prefix = self
            .input
            .trim_start()
            .trim_start_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_lowercase();
        commands
            .iter()
            .filter(|c| c.name.to_lowercase().starts_with(&prefix))
            .collect()
    }

    pub fn set_text(&mut self, text: String, commands: &[SlashCommandItem]) {
        self.input = text;
        self.slash_dismissed = false;
        self.sync_attachments();
        self.refresh_slash_state(commands);
    }

    pub fn apply_input_change(&mut self, next: String, commands: &[SlashCommandItem]) {
        if let Some(removed) = self.detect_broken_attachment_index(&next) {
            let token = Self::attachment_token(removed);
            let stripped = next.replace(&token[..token.len().saturating_sub(1)], "");
            self.attachments.remove(removed - 1);
            self.input = stripped;
        } else {
            self.input = next;
            self.sync_attachments();
        }
        self.history_index = None;
        self.refresh_slash_state(commands);
    }

    fn detect_broken_attachment_index(&self, next: &str) -> Option<usize> {
        for n in (1..=self.attachments.len()).rev() {
            let token = Self::attachment_token(n);
            let chopped = &token[..token.len().saturating_sub(1)];
            if self.input.contains(&token) && !next.contains(&token) && next.contains(chopped) {
                return Some(n);
            }
        }
        None
    }

    fn sync_attachments(&mut self) {
        let keep: Vec<StagedAttachment> = self
            .attachments
            .iter()
            .enumerate()
            .filter(|(idx, _)| self.input.contains(&Self::attachment_token(idx + 1)))
            .map(|(_, a)| a.clone())
            .collect();
        if keep.len() != self.attachments.len() {
            self.attachments = keep;
        }
    }

    pub fn take_submission(&mut self) -> Option<(String, Vec<StagedAttachment>)> {
        let text = self.input.clone();
        let attachments = std::mem::take(&mut self.attachments);
        if text.trim().is_empty() && attachments.is_empty() {
            return None;
        }
        let trimmed = text.trim();
        if !trimmed.is_empty() && self.history.last().map(String::as_str) != Some(trimmed) {
            self.history.push(trimmed.to_string());
            if self.history.len() > HISTORY_LIMIT {
                self.history.remove(0);
            }
        }
        self.clear();
        Some((text, attachments))
    }

    pub fn clear(&mut self) {
        self.input.clear();
        self.slash_selected = 0;
        self.slash_dismissed = false;
        self.attachments.clear();
        self.history_index = None;
        self.history_draft.clear();
    }

    pub fn refresh_slash_state(&mut self, commands: &[SlashCommandItem]) {
        if naming_command(&self.input) {
            let n = self.matching_slash(commands).len();
            self.slash_selected = if n > 0 {
                self.slash_selected.min(n - 1)
            } else {
                0
            };
        } else if !is_slash_line(&self.input) {
            self.slash_dismissed = false;
            self.slash_selected = 0;
        }
    }

    fn matches_recalled(&self) -> bool {
        self.history_index
            .and_then(|i| self.history.get(i))
            .is_some_and(|h| h == &self.input)
    }

    fn recall_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next = match self.history_index {
            None => {
                self.history_draft = self.input.clone();
                self.history.len() - 1
            }
            Some(i) => i.saturating_sub(1),
        };
        self.history_index = Some(next);
        self.input = self.history[next].clone();
    }

    fn recall_next(&mut self) {
        let Some(cur) = self.history_index else {
            return;
        };
        if cur + 1 < self.history.len() {
            let next = cur + 1;
            self.history_index = Some(next);
            self.input = self.history[next].clone();
        } else {
            self.history_index = None;
            self.input = std::mem::take(&mut self.history_draft);
        }
    }

    pub fn intercept_keys(&self) -> Vec<String> {
        let mut keys = vec![
            "Ctrl+v".into(),
            "Alt+v".into(),
            "Super+v".into(),
            "Ctrl+r".into(),
            "Ctrl+t".into(),
            "Ctrl+n".into(),
            "F2".into(),
            "F3".into(),
            "F4".into(),
            "F6".into(),
            "PageUp".into(),
            "PageDown".into(),
        ];
        if self.slash_menu_open() {
            keys.extend(["Up".into(), "Down".into(), "Tab".into(), "Enter".into()]);
        } else if self.input.is_empty() {
            keys.extend([
                "Up".into(),
                "Down".into(),
                "Left".into(),
                "Backspace".into(),
                "Alt+Backspace".into(),
            ]);
        } else if !self.input.contains('\n') || self.matches_recalled() {
            keys.extend(["Up".into(), "Down".into()]);
        }
        keys
    }

    pub fn handle_key(
        &mut self,
        key: &KeyEvent,
        commands: &[SlashCommandItem],
        busy: bool,
        has_inbox: bool,
        has_subagent_panel: bool,
    ) -> ComposerAction {
        if key.code == "Esc" {
            if self.slash_menu_open() {
                self.slash_dismissed = true;
                return ComposerAction::Redraw;
            }
            if busy {
                return ComposerAction::Interrupt;
            }
            if !self.input.is_empty() || !self.attachments.is_empty() {
                return ComposerAction::ArmEsc;
            }
            return ComposerAction::Ignored;
        }

        if self.slash_menu_open() {
            let filtered = self.matching_slash(commands);
            if !filtered.is_empty() {
                match key.code.as_str() {
                    "Up" => {
                        self.slash_selected = if self.slash_selected == 0 {
                            filtered.len().saturating_sub(1)
                        } else {
                            self.slash_selected - 1
                        };
                        return ComposerAction::Redraw;
                    }
                    "Down" => {
                        self.slash_selected = (self.slash_selected + 1) % filtered.len();
                        return ComposerAction::Redraw;
                    }
                    "Tab" => {
                        let idx = self.slash_selected.min(filtered.len() - 1);
                        let next = complete_slash_line(&self.input, &filtered[idx].name);
                        self.set_text(next, commands);
                        self.slash_selected = 0;
                        return ComposerAction::Redraw;
                    }
                    "Enter" => return ComposerAction::Submit,
                    _ => {}
                }
            }
        }

        let mods = key.modifiers;
        if key.code.eq_ignore_ascii_case("v") && (mods & (MOD_CTRL | MOD_ALT | MOD_SUPER) != 0) {
            return ComposerAction::AttachClipboardImage;
        }
        if key.code == "r" && (mods & MOD_CTRL != 0) && self.input.is_empty() {
            return ComposerAction::WithdrawInbox;
        }
        if key.code == "Backspace" && (mods & MOD_ALT != 0) && self.input.is_empty() && has_inbox {
            return ComposerAction::WithdrawInbox;
        }
        if key.code == "Backspace" && self.input.is_empty() && !self.attachments.is_empty() {
            self.attachments.pop();
            return ComposerAction::Redraw;
        }
        if key.code == "Left" && mods == 0 && self.input.is_empty() {
            return ComposerAction::OpenWorkspace;
        }
        if key.code == "Up" && mods == 0 && self.input.is_empty() && has_inbox {
            return ComposerAction::WithdrawInbox;
        }
        if key.code == "Up"
            && (self.input.is_empty() || self.matches_recalled() || !self.input.contains('\n'))
        {
            self.recall_prev();
            return ComposerAction::Redraw;
        }
        if key.code == "Down"
            && mods == 0
            && self.input.is_empty()
            && has_subagent_panel
            && !self.slash_menu_open()
        {
            return ComposerAction::FocusSubAgents;
        }
        if key.code == "Down"
            && (self.input.is_empty() || self.matches_recalled() || !self.input.contains('\n'))
        {
            self.recall_next();
            return ComposerAction::Redraw;
        }
        ComposerAction::Ignored
    }

    pub fn slash_items(&self, commands: &[SlashCommandItem]) -> (Vec<ListItem>, Option<u32>) {
        let filtered = self.matching_slash(commands);
        let items: Vec<ListItem> = filtered
            .iter()
            .map(|cmd| ListItem {
                id: cmd.name.clone(),
                label: format!("/{}", cmd.name),
                subtitle: None,
                badge: Some(cmd.description.clone()),
                badge_tone: Tone::Muted,
                disabled: false,
            })
            .collect();
        let sel = (!items.is_empty()).then(|| self.slash_selected.min(items.len() - 1) as u32);
        (items, sel)
    }
}

pub struct ComposerNodes {
    pub root: Node,
    slash_slot: Node,
    slash_list: Option<Node>,
    top_rule: Node,
    pub input: Node,
    bottom_rule: Node,
    last_intercept: Vec<String>,
    last_meta: Option<(String, Tone)>,
}

impl ComposerNodes {
    pub fn mount(surface: &Surface, state: &ComposerState) -> Self {
        let mut root_s = ui::col();
        root_s.bg = SurfaceTone::Canvas;
        let root = surface.create_box(&root_s);

        let slash_slot = surface.create_box(&ui::col());
        let mut div_s = ui::col();
        div_s.fg = Tone::Secondary;
        let top_rule = surface.create_divider(None, false, &div_s);
        let bottom_rule = surface.create_divider(None, false, &div_s);

        let mut row_s = ui::row();
        row_s.gap = 1;
        row_s.padding = ui::pad(2, 0);
        row_s.bg = SurfaceTone::Canvas;
        let input_row = surface.create_box(&row_s);
        input_row.append_child(&ui::text(surface, "◆", Tone::User));

        let intercept = state.intercept_keys();
        let mut in_s = ui::col();
        in_s.flex_grow = 1.0;
        in_s.fg = Tone::Default;
        in_s.id = Some("composer".into());
        let input = surface.create_input(
            &InputProps {
                value: state.input.clone(),
                placeholder: "给 Ride 发消息（Shift+Enter 换行，/help 查看指令）".into(),
                multiline: true,
                max_lines: 6,
                submit_on_enter: true,
                password: false,
                intercept_keys: intercept.clone(),
            },
            &in_s,
        );
        input_row.append_child(&input);

        root.append_child(&slash_slot);
        root.append_child(&top_rule);
        root.append_child(&input_row);
        root.append_child(&bottom_rule);

        Self {
            root,
            slash_slot,
            slash_list: None,
            top_rule,
            input,
            bottom_rule,
            last_intercept: intercept,
            last_meta: None,
        }
    }

    pub fn sync(
        &mut self,
        surface: &Surface,
        state: &ComposerState,
        commands: &[SlashCommandItem],
        meta: Option<(&str, Tone)>,
    ) {
        let rule_tone = meta.map(|(_, t)| t).unwrap_or(if state.focused {
            Tone::Secondary
        } else {
            Tone::Muted
        });
        let meta_label = meta.map(|(s, _)| s.to_string());
        let desired_meta = meta_label.clone().map(|s| (s, rule_tone));
        if self.last_meta != desired_meta || meta.is_none() {
            let mut ds = ui::col();
            ds.fg = rule_tone;
            self.top_rule.set_style(&ds);
            self.top_rule.set_divider(meta_label.as_deref(), false);
            self.bottom_rule.set_style(&ds);
            self.last_meta = desired_meta;
        }

        let intercept = state.intercept_keys();
        if intercept != self.last_intercept {
            self.input.set_input(&InputProps {
                value: state.input.clone(),
                placeholder: "给 Ride 发消息（Shift+Enter 换行，/help 查看指令）".into(),
                multiline: true,
                max_lines: 6,
                submit_on_enter: true,
                password: false,
                intercept_keys: intercept.clone(),
            });
            self.last_intercept = intercept;
        }

        if state.slash_menu_open() {
            let (items, sel) = state.slash_items(commands);
            let h_rows = (items.len().clamp(1, 5) + 1).min(6) as u16;
            let mut ls = ui::col();
            ls.height = Dimension::Cells(h_rows);
            ls.padding = ui::pad(2, 0);
            ls.bg = SurfaceTone::Elevated;
            ls.id = Some("slash-menu".into());
            match self.slash_list.as_ref() {
                Some(list) => {
                    list.set_style(&ls);
                    list.set_list(&items, sel, Some("无匹配命令"));
                }
                None => {
                    let list = surface.create_list(&items, sel, Some("无匹配命令"), &ls);
                    self.slash_slot.append_child(&list);
                    self.slash_list = Some(list);
                }
            }
        } else if self.slash_list.take().is_some() {
            self.slash_slot.clear_children();
        }
    }

    pub fn set_value(&self, value: &str) {
        self.input.set_input_value(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: &str) -> KeyEvent {
        KeyEvent {
            code: code.to_string(),
            modifiers: 0,
        }
    }

    fn sample_commands() -> Vec<SlashCommandItem> {
        vec![
            SlashCommandItem {
                name: "help".into(),
                usage: "/help".into(),
                description: "查看帮助".into(),
                ..Default::default()
            },
            SlashCommandItem {
                name: "models".into(),
                usage: "/models".into(),
                description: "切换模型".into(),
                ..Default::default()
            },
            SlashCommandItem {
                name: "new".into(),
                usage: "/new".into(),
                description: "新建会话".into(),
                ..Default::default()
            },
        ]
    }

    #[test]
    fn empty_input_arrows_trigger_workspace_withdraw_and_subagent_panel() {
        let mut c = ComposerState::default();
        assert_eq!(
            c.handle_key(&key("Left"), &[], false, false, false),
            ComposerAction::OpenWorkspace
        );
        assert_eq!(
            c.handle_key(&key("Up"), &[], false, true, false),
            ComposerAction::WithdrawInbox
        );
        assert_eq!(
            c.handle_key(&key("Down"), &[], false, false, true),
            ComposerAction::FocusSubAgents
        );
    }

    #[test]
    fn slash_menu_selects_completes_with_tab_and_dismisses_on_esc() {
        let cmds = sample_commands();
        let mut c = ComposerState::default();
        c.set_text("/".into(), &cmds);
        assert!(c.slash_menu_open());

        c.handle_key(&key("Down"), &cmds, false, false, false);
        assert_eq!(c.slash_selected, 1);

        c.handle_key(&key("Tab"), &cmds, false, false, false);
        assert_eq!(c.input, "/models");

        c.handle_key(&key("Esc"), &cmds, false, false, false);
        assert!(!c.slash_menu_open());
    }

    #[test]
    fn esc_ladder_interrupts_when_busy_and_arms_when_draft_present() {
        let mut c = ComposerState::default();
        c.set_text("draft".into(), &[]);
        assert_eq!(
            c.handle_key(&key("Esc"), &[], true, false, false),
            ComposerAction::Interrupt
        );
        assert_eq!(
            c.handle_key(&key("Esc"), &[], false, false, false),
            ComposerAction::ArmEsc
        );
    }

    #[test]
    fn slash_items_builds_declarative_menu_entries() {
        let cmds = sample_commands();
        let mut c = ComposerState::default();
        c.set_text("/".into(), &cmds);
        let (items, sel) = c.slash_items(&cmds);
        assert_eq!(sel, Some(0));
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].label, "/help");
        assert_eq!(items[1].label, "/models");
    }
}
