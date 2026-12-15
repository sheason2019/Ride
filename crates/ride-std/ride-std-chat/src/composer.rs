//! Multiline composer with `◆` marker, SlashMenu, attachments, and legacy keybindings.

use base64::Engine;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_tui_sdk::types::KeyEvent;
use ride_tui_widgets::editor::{
    EDITOR_BORDER_V, EDITOR_MAX_ROWS, EDITOR_MIN_ROWS, Editor, all_wrapped_rows, cursor_visual_pos,
};
use ride_tui_widgets::text::{
    CONTENT_PAD, LEAD, clip_display_width, lead_span, scroll_top, truncate_to_display_width,
    visual_row_count,
};
use ride_tui_widgets::theme::WidgetTheme;
use unicode_width::UnicodeWidthStr;

use crate::model::SlashCommandItem;

const SLASH_MAX_ROWS: usize = 5;
const SLASH_MARGIN: usize = 1;
const SLASH_NAME_WIDTH: usize = 20;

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
    pub editor: Editor,
    pub focused: bool,
    pub slash_selected: usize,
    pub slash_top: usize,
    pub slash_dismissed: bool,
    pub attachments: Vec<StagedAttachment>,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            editor: Editor::new(),
            focused: true,
            slash_selected: 0,
            slash_top: 0,
            slash_dismissed: false,
            attachments: Vec::new(),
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
        self.editor
            .insert(&format!("{} ", Self::attachment_token(n)));
        n
    }

    pub fn attach_existing_url(&mut self, url: String) -> usize {
        self.attachments.push(StagedAttachment {
            bytes_base64: None,
            existing_url: Some(url),
        });
        let n = self.attachments.len();
        let token = Self::attachment_token(n);
        if !self.editor.input.contains(&token) {
            self.editor.insert(&format!("{token} "));
        }
        n
    }

    pub fn slash_menu_open(&self) -> bool {
        naming_command(&self.editor.input) && !self.slash_dismissed
    }

    pub fn matching_slash<'a>(
        &self,
        commands: &'a [SlashCommandItem],
    ) -> Vec<&'a SlashCommandItem> {
        if !naming_command(&self.editor.input) {
            return Vec::new();
        }
        let prefix = self
            .editor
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

    pub fn slash_menu_height(&self, commands: &[SlashCommandItem]) -> u16 {
        if !self.slash_menu_open() {
            return 0;
        }
        match self.matching_slash(commands).len() {
            0 => 1,
            n => (n.min(SLASH_MAX_ROWS) + 1) as u16,
        }
    }

    pub fn desired_height(
        &self,
        width: u16,
        max_height: u16,
        commands: &[SlashCommandItem],
    ) -> u16 {
        let text_w = (width as usize).saturating_sub(CONTENT_PAD + LEAD).max(1);
        let visual = visual_row_count(&self.editor.input, text_w).max(1) as u16;
        let slash_h = self.slash_menu_height(commands);
        let max_box = max_height
            .saturating_sub(slash_h)
            .max(EDITOR_BORDER_V + EDITOR_MIN_ROWS);
        let max_content = EDITOR_MAX_ROWS.min(max_box.saturating_sub(EDITOR_BORDER_V));
        let box_h = visual.clamp(EDITOR_MIN_ROWS, max_content) + EDITOR_BORDER_V;
        box_h + slash_h
    }

    pub fn take_submission(&mut self) -> Option<(String, Vec<StagedAttachment>)> {
        let text = self.editor.input.clone();
        let attachments = std::mem::take(&mut self.attachments);
        if text.trim().is_empty() && attachments.is_empty() {
            return None;
        }
        self.editor.push_history(text.trim());
        self.clear();
        Some((text, attachments))
    }

    pub fn clear(&mut self) {
        self.editor.clear();
        self.slash_selected = 0;
        self.slash_top = 0;
        self.slash_dismissed = false;
        self.attachments.clear();
    }

    pub fn set_text(&mut self, text: String) {
        self.editor.set_text(text);
        self.slash_dismissed = false;
        self.refresh_slash_state(&[]);
    }

    pub fn refresh_slash_state(&mut self, commands: &[SlashCommandItem]) {
        if naming_command(&self.editor.input) {
            let n = self.matching_slash(commands).len();
            self.slash_selected = if n > 0 {
                self.slash_selected.min(n - 1)
            } else {
                0
            };
        } else if !is_slash_line(&self.editor.input) {
            self.slash_dismissed = false;
            self.slash_selected = 0;
            self.slash_top = 0;
        }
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
            if !self.editor.input.is_empty() || !self.attachments.is_empty() {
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
                        self.slash_top = scroll_top(
                            self.slash_top,
                            self.slash_selected,
                            filtered.len(),
                            SLASH_MAX_ROWS,
                            SLASH_MARGIN,
                        );
                        return ComposerAction::Redraw;
                    }
                    "Down" => {
                        self.slash_selected = (self.slash_selected + 1) % filtered.len();
                        self.slash_top = scroll_top(
                            self.slash_top,
                            self.slash_selected,
                            filtered.len(),
                            SLASH_MAX_ROWS,
                            SLASH_MARGIN,
                        );
                        return ComposerAction::Redraw;
                    }
                    "Tab" => {
                        let idx = self.slash_selected.min(filtered.len() - 1);
                        let next = complete_slash_line(&self.editor.input, &filtered[idx].name);
                        self.set_text(next);
                        self.slash_selected = 0;
                        return ComposerAction::Redraw;
                    }
                    _ => {}
                }
            }
        }

        let action = self.handle_edit_or_nav(key, has_inbox, has_subagent_panel);
        self.editor.clamp_cursor();
        self.refresh_slash_state(commands);
        action
    }

    fn handle_edit_or_nav(
        &mut self,
        key: &KeyEvent,
        has_inbox: bool,
        has_subagent_panel: bool,
    ) -> ComposerAction {
        let no_mods = key.modifiers == 0;
        match key.code.as_str() {
            "Enter" if key.has_alt() || key.has_super() => return ComposerAction::Submit,
            "Enter" if key.has_shift() || key.has_ctrl() => self.editor.insert("\n"),
            "j" if key.has_ctrl() => self.editor.insert("\n"),
            "Enter" => return ComposerAction::Submit,

            c if c.eq_ignore_ascii_case("v")
                && (key.has_ctrl() || key.has_alt() || key.has_super()) =>
            {
                return ComposerAction::AttachClipboardImage;
            }

            "Backspace" if key.has_super() => self.delete_to_line_start(),
            "Backspace" if key.has_alt() => {
                if self.editor.input.is_empty() && has_inbox {
                    return ComposerAction::WithdrawInbox;
                }
                self.editor.delete_word_left();
            }
            "Backspace" | "w" if key.has_ctrl() => self.editor.delete_word_left(),
            "Backspace" => self.backspace_with_attachments(),

            "r" if key.has_ctrl() && self.editor.input.is_empty() => {
                return ComposerAction::WithdrawInbox;
            }
            "u" if key.has_ctrl() => self.delete_to_line_start(),
            "a" if key.has_ctrl() => self.editor.move_line_start(),
            "e" if key.has_ctrl() => self.editor.move_line_end(),
            "p" if key.has_ctrl() => self.editor.move_up(),
            "n" if key.has_ctrl() => self.editor.move_down(),

            "Left" if key.has_super() => self.editor.move_line_start(),
            "Right" if key.has_super() => self.editor.move_line_end(),
            "Home" => self.editor.move_line_start(),
            "End" => self.editor.move_line_end(),

            "Left" | "b" if key.has_alt() => self.editor.move_word_left(),
            "Right" | "f" if key.has_alt() => self.editor.move_word_right(),

            "Left" if no_mods && self.editor.input.is_empty() => {
                return ComposerAction::OpenWorkspace;
            }
            "Left" => self.editor.move_left(),
            "Right" => self.editor.move_right(),

            "Up" if no_mods && self.editor.input.is_empty() && has_inbox => {
                return ComposerAction::WithdrawInbox;
            }
            "Up" if self.editor.input.is_empty() || self.editor.matches_recalled() => {
                self.editor.recall_prev();
            }
            "Up" => self.editor.move_up(),

            "Down"
                if no_mods
                    && self.editor.input.is_empty()
                    && has_subagent_panel
                    && !self.slash_menu_open() =>
            {
                return ComposerAction::FocusSubAgents;
            }
            "Down" if self.editor.input.is_empty() || self.editor.matches_recalled() => {
                self.editor.recall_next();
            }
            "Down" => self.editor.move_down(),

            ch if !key.has_ctrl()
                && !key.has_alt()
                && !key.has_super()
                && ch.chars().count() == 1 =>
            {
                self.editor.insert(ch);
            }
            _ => return ComposerAction::Ignored,
        }
        ComposerAction::Redraw
    }

    fn backspace_with_attachments(&mut self) {
        if self.editor.input.is_empty() && !self.attachments.is_empty() {
            self.attachments.pop();
            return;
        }
        let cursor_byte = self.editor.cursor_byte();
        for n in (1..=self.attachments.len()).rev() {
            let token = Self::attachment_token(n);
            let start_byte = cursor_byte.saturating_sub(token.len());
            if self.editor.input.get(start_byte..cursor_byte) == Some(token.as_str()) {
                let token_chars = token.chars().count();
                self.editor.input.replace_range(start_byte..cursor_byte, "");
                self.editor.cursor = self.editor.cursor.saturating_sub(token_chars);
                self.attachments.remove(n - 1);
                return;
            }
        }
        self.editor.backspace();
    }

    fn delete_to_line_start(&mut self) {
        let end = self.editor.cursor;
        self.editor.move_line_start();
        let start = self.editor.cursor;
        if start >= end {
            self.backspace_with_attachments();
            return;
        }
        self.editor.drain_chars(start, end);
    }

    pub fn render(
        &mut self,
        buf: &mut Buffer,
        area: Rect,
        theme: &WidgetTheme,
        top_meta: Option<(&str, Style)>,
        commands: &[SlashCommandItem],
    ) -> Option<Position> {
        if area.width < 6 || area.height < 3 {
            return None;
        }
        let w = area.width as usize;
        let slash_h = self.slash_menu_height(commands);
        let box_h = area
            .height
            .saturating_sub(slash_h)
            .max(EDITOR_BORDER_V + EDITOR_MIN_ROWS);
        let body_rows = box_h.saturating_sub(EDITOR_BORDER_V).max(1) as usize;
        let text_w = w.saturating_sub(CONTENT_PAD + LEAD).max(1);
        self.editor.text_width = text_w;
        self.editor.sync_scroll(body_rows);

        let rule_fg = if self.focused {
            theme.border
        } else {
            theme.muted
        };
        let rule_style = Style::new().fg(rule_fg).bg(theme.bg);
        let body_style = Style::new().fg(theme.fg).bg(theme.bg);
        let muted_style = Style::new().fg(theme.muted).bg(theme.bg);
        let mark_style = Style::new().fg(theme.user_fg).bg(theme.bg);

        let mut y = area.y;
        let top_line = match top_meta {
            Some((text, meta_style)) if !text.is_empty() => {
                let prefix_len = (CONTENT_PAD + LEAD).saturating_sub(1);
                let shown = clip_display_width(text, w.saturating_sub(prefix_len + 3));
                let tail = w.saturating_sub(prefix_len + 2 + shown.width());
                Line::from(vec![
                    Span::styled("─".repeat(prefix_len), rule_style),
                    Span::styled(format!(" {shown} "), meta_style.bg(theme.bg)),
                    Span::styled("─".repeat(tail), rule_style),
                ])
            }
            _ => Line::from(Span::styled("─".repeat(w), rule_style)),
        };
        buf.set_line(area.x, y, &top_line, area.width);
        y += 1;

        let wrapped = all_wrapped_rows(&self.editor.input, text_w);
        let input_start_y = y;
        for row_idx in 0..body_rows {
            if y >= area.y + area.height {
                break;
            }
            let at_first = row_idx == 0 && self.editor.scroll == 0;
            let prefix = lead_span(at_first.then_some(("◆", mark_style)), theme.bg);
            let content = wrapped
                .get(self.editor.scroll + row_idx)
                .cloned()
                .unwrap_or_default();
            let mut spans = vec![prefix];
            if self.editor.input.is_empty() && at_first {
                spans.push(Span::styled(
                    clip_display_width(
                        "给 Ride 发消息（Shift+Enter 换行，/help 查看指令）",
                        text_w,
                    ),
                    muted_style,
                ));
            } else {
                spans.push(Span::styled(content, body_style));
            }
            let used: usize = spans.iter().map(|s| s.content.width()).sum();
            if used < w {
                spans.push(Span::styled(" ".repeat(w - used), body_style));
            }
            buf.set_line(area.x, y, &Line::from(spans), area.width);
            y += 1;
        }

        if y < area.y + area.height {
            buf.set_line(
                area.x,
                y,
                &Line::from(Span::styled("─".repeat(w), rule_style)),
                area.width,
            );
            y += 1;
        }

        if slash_h > 0 && y < area.y + area.height {
            let menu_lines = self.render_slash_lines(w, theme, commands);
            for line in menu_lines {
                if y >= area.y + area.height {
                    break;
                }
                buf.set_line(area.x, y, &line, area.width);
                y += 1;
            }
        }

        if !self.focused {
            return None;
        }
        let (vrow, vcol) = cursor_visual_pos(&self.editor.input, self.editor.cursor, text_w);
        let rel_y = vrow
            .saturating_sub(self.editor.scroll)
            .min(body_rows.saturating_sub(1));
        let cx = area.x + (CONTENT_PAD + LEAD) as u16 + (vcol as u16).min(text_w as u16);
        let cy = input_start_y + rel_y as u16;
        Some(Position::new(cx, cy))
    }

    fn render_slash_lines(
        &self,
        width: usize,
        theme: &WidgetTheme,
        commands: &[SlashCommandItem],
    ) -> Vec<Line<'static>> {
        let filtered = self.matching_slash(commands);
        let muted = Style::new().fg(theme.muted).bg(theme.bg);
        let normal = Style::new().fg(theme.fg).bg(theme.bg);
        let accent = Style::new().fg(theme.accent).bg(theme.row_focus_bg).bold();
        const RAIL_IDLE: &str = "  ";
        const RAIL_W: usize = 2;
        if filtered.is_empty() {
            let text = "（无匹配指令）";
            let rest = width.saturating_sub(RAIL_W + text.width());
            return vec![Line::from(vec![
                Span::styled(RAIL_IDLE, muted),
                Span::styled(text, muted),
                Span::styled(" ".repeat(rest), muted),
            ])];
        }

        let selected = self.slash_selected.min(filtered.len() - 1);
        let start = scroll_top(
            self.slash_top,
            selected,
            filtered.len(),
            SLASH_MAX_ROWS,
            SLASH_MARGIN,
        );
        let content_w = width.saturating_sub(RAIL_W).max(1);
        let mut out = Vec::new();
        for (i, cmd) in filtered.iter().enumerate().skip(start).take(SLASH_MAX_ROWS) {
            let is_sel = i == selected;
            let row_bg = if is_sel { theme.row_focus_bg } else { theme.bg };
            let name_st = if is_sel { accent } else { normal };
            let desc_st = Style::new().fg(theme.muted).bg(row_bg);
            let rail = if is_sel {
                Span::styled("┃ ", Style::new().fg(theme.accent).bg(row_bg))
            } else {
                Span::styled(RAIL_IDLE, Style::new().bg(row_bg))
            };
            let name_txt = format!("/{}", cmd.name);
            let gap = SLASH_NAME_WIDTH.saturating_sub(name_txt.width()).max(1) + 1;
            let primary = format!("{name_txt}{}", " ".repeat(gap));
            let desc_budget = content_w.saturating_sub(primary.width());
            let desc = truncate_to_display_width(&cmd.description, desc_budget);
            let mut spans = vec![
                rail,
                Span::styled(primary, name_st),
                Span::styled(desc, desc_st),
            ];
            let used: usize = spans.iter().map(|s| s.content.width()).sum();
            if used < width {
                spans.push(Span::styled(" ".repeat(width - used), desc_st));
            }
            out.push(Line::from(spans));
        }

        let count = format!("{RAIL_IDLE}{}/{}", selected + 1, filtered.len());
        let tail = width.saturating_sub(count.width());
        out.push(Line::from(vec![
            Span::styled(count, muted),
            Span::styled(" ".repeat(tail), muted),
        ]));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_tui_sdk::types::{MOD_ALT, MOD_CTRL, MOD_SHIFT};

    fn key(code: &str, modifiers: u8) -> KeyEvent {
        KeyEvent {
            code: code.to_string(),
            modifiers,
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
            c.handle_key(&key("Left", 0), &[], false, false, false),
            ComposerAction::OpenWorkspace
        );
        assert_eq!(
            c.handle_key(&key("Up", 0), &[], false, true, false),
            ComposerAction::WithdrawInbox
        );
        assert_eq!(
            c.handle_key(&key("Down", 0), &[], false, false, true),
            ComposerAction::FocusSubAgents
        );

        // With draft text, arrows move cursor instead of opening workspace/subagents.
        c.set_text("hello".into());
        assert_eq!(
            c.handle_key(&key("Left", 0), &[], false, true, true),
            ComposerAction::Redraw
        );
        assert_eq!(c.editor.cursor, 4);
    }

    #[test]
    fn slash_menu_scrolls_completes_with_tab_and_dismisses_on_esc() {
        let cmds = sample_commands();
        let mut c = ComposerState::default();
        c.set_text("/".into());
        assert!(c.slash_menu_open());
        assert_eq!(c.slash_menu_height(&cmds), 4);

        c.handle_key(&key("Down", 0), &cmds, false, false, false);
        assert_eq!(c.slash_selected, 1);

        c.handle_key(&key("Tab", 0), &cmds, false, false, false);
        assert_eq!(c.editor.input, "/models");
        assert!(!c.slash_menu_open() || c.matching_slash(&cmds).len() == 1);

        c.handle_key(&key("Esc", 0), &cmds, false, false, false);
        assert!(!c.slash_menu_open());
    }

    #[test]
    fn esc_ladder_interrupts_when_busy_and_arms_when_draft_present() {
        let mut c = ComposerState::default();
        c.set_text("draft".into());
        assert_eq!(
            c.handle_key(&key("Esc", 0), &[], true, false, false),
            ComposerAction::Interrupt
        );
        assert_eq!(
            c.handle_key(&key("Esc", 0), &[], false, false, false),
            ComposerAction::ArmEsc
        );
    }

    #[test]
    fn backspace_removes_whole_attachment_token_and_cjk_cursor_stays_valid() {
        let mut c = ComposerState::default();
        c.editor.insert("你好");
        let n = c.attach_bytes(b"png");
        assert_eq!(n, 1);
        assert_eq!(c.editor.input, "你好[image #1] ");
        // Delete trailing space, then backspace removes whole `[image #1]` token.
        c.handle_key(&key("Backspace", 0), &[], false, false, false);
        c.handle_key(&key("Backspace", 0), &[], false, false, false);
        assert_eq!(c.editor.input, "你好");
        assert!(c.attachments.is_empty());

        // Shift+Enter inserts newline; Alt+B / Ctrl+P / Ctrl+N work cleanly.
        c.handle_key(&key("Enter", MOD_SHIFT), &[], false, false, false);
        c.editor.insert("world");
        c.handle_key(&key("b", MOD_ALT), &[], false, false, false);
        assert_eq!(c.editor.cursor, 3);
        c.handle_key(&key("p", MOD_CTRL), &[], false, false, false);
        assert_eq!(c.editor.cursor, 0);
    }

    #[test]
    fn slash_menu_aligns_selected_and_unselected_rows_at_same_column() {
        let cmds = sample_commands();
        let mut c = ComposerState::default();
        c.set_text("/".into());
        let lines = c.render_slash_lines(48, &WidgetTheme::DARK_DEFAULT, &cmds);
        let texts: Vec<String> = lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect();
        assert!(texts[0].starts_with("┃ /help"), "{texts:?}");
        assert!(texts[1].starts_with("  /models"), "{texts:?}");
        assert!(texts[2].starts_with("  /new"), "{texts:?}");
        assert!(texts[3].starts_with("  1/3"), "{texts:?}");
        let col0 = texts[0].split_once("查看帮助").unwrap().0.width();
        let col1 = texts[1].split_once("切换模型").unwrap().0.width();
        let col2 = texts[2].split_once("新建会话").unwrap().0.width();
        assert_eq!(col0, col1, "{texts:?}");
        assert_eq!(col1, col2, "{texts:?}");
        assert_eq!(
            texts[0].split_once("/help").unwrap().0.width(),
            texts[1].split_once("/models").unwrap().0.width(),
            "{texts:?}"
        );
    }
}
