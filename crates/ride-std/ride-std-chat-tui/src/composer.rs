//! Multiline composer built on `ride_tui_widgets::editor::Editor`.

use crate::model::SlashCommandItem;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_tui_sdk::types::KeyEvent;
use ride_tui_widgets::editor::{
    EDITOR_BORDER_V, EDITOR_MAX_ROWS, EDITOR_MIN_ROWS, Editor, all_wrapped_rows, cursor_visual_pos,
};
use ride_tui_widgets::text::{clip_display_width, visual_row_count};
use ride_tui_widgets::theme::{BG, COMPOSER_FG, MUTED_FG, RIDE_ORANGE, TEXT_FG};
use unicode_width::UnicodeWidthStr;

use crate::model::InboxItem;

pub enum ComposerAction {
    Ignored,
    Redraw,
    Submit(String),
    WithdrawInbox,
}

pub struct ComposerState {
    pub editor: Editor,
    pub focused: bool,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            editor: Editor::new(),
            focused: true,
        }
    }
}

impl ComposerState {
    pub fn desired_height(&self, width: u16, inbox: &[InboxItem], has_slash: bool) -> u16 {
        let text_w = (width as usize).saturating_sub(4).max(1);
        let visual = visual_row_count(&self.editor.input, text_w)
            .clamp(EDITOR_MIN_ROWS as usize, EDITOR_MAX_ROWS as usize) as u16;
        let inbox_rows = u16::from(!inbox.is_empty());
        let slash_rows = if has_slash { 1 } else { 0 };
        visual + EDITOR_BORDER_V + inbox_rows + slash_rows
    }

    pub fn handle_key(&mut self, key: &KeyEvent) -> ComposerAction {
        if key.code == "Enter" {
            if key.has_shift() || key.has_alt() {
                self.editor.insert("\n");
                return ComposerAction::Redraw;
            }
            let text = self.editor.input.trim().to_string();
            if text.is_empty() {
                return ComposerAction::Ignored;
            }
            self.editor.push_history(&text);
            self.editor.clear();
            return ComposerAction::Submit(text);
        }

        if key.has_ctrl() && key.code == "j" {
            self.editor.insert("\n");
            return ComposerAction::Redraw;
        }
        if key.has_alt() && key.code == "Backspace" {
            return ComposerAction::WithdrawInbox;
        }
        if key.has_ctrl() && key.code == "r" && self.editor.input.is_empty() {
            return ComposerAction::WithdrawInbox;
        }

        self.handle_edit_key(key)
    }

    fn handle_edit_key(&mut self, key: &KeyEvent) -> ComposerAction {
        match key.code.as_str() {
            "Backspace" => {
                if key.has_ctrl() {
                    self.editor.delete_word_left();
                } else {
                    self.editor.backspace();
                }
            }
            "Left" => {
                if key.has_ctrl() {
                    self.editor.move_word_left();
                } else {
                    self.editor.move_left();
                }
            }
            "Right" => {
                if key.has_ctrl() {
                    self.editor.move_word_right();
                } else {
                    self.editor.move_right();
                }
            }
            "Up" => {
                if self.editor.input.contains('\n') {
                    self.editor.move_up();
                } else {
                    self.editor.recall_prev();
                }
            }
            "Down" => {
                if self.editor.input.contains('\n') {
                    self.editor.move_down();
                } else {
                    self.editor.recall_next();
                }
            }
            "Home" => self.editor.move_line_start(),
            "End" => self.editor.move_line_end(),
            "a" if key.has_ctrl() => self.editor.move_line_start(),
            "e" if key.has_ctrl() => self.editor.move_line_end(),
            "w" if key.has_ctrl() => self.editor.delete_word_left(),
            "u" if key.has_ctrl() => self.editor.clear(),
            ch if !key.has_ctrl() && !key.has_alt() && ch.chars().count() == 1 => {
                self.editor.insert(ch);
            }
            _ => return ComposerAction::Ignored,
        }
        ComposerAction::Redraw
    }

    pub fn render(
        &mut self,
        buf: &mut Buffer,
        area: Rect,
        inbox: &[InboxItem],
        busy: bool,
        state_label: Option<&str>,
        slash_matches: &[String],
    ) -> Option<Position> {
        if area.width < 6 || area.height < 3 {
            return None;
        }
        let mut y = area.y;

        if !inbox.is_empty() && y < area.y + area.height {
            let preview = inbox
                .last()
                .map(|i| i.text.lines().next().unwrap_or(""))
                .unwrap_or("");
            let text = format!("  已排队（{}）· Alt+Backspace 撤回：{preview}", inbox.len());
            buf.set_stringn(
                area.x,
                y,
                text,
                area.width as usize,
                Style::new().fg(RIDE_ORANGE).bg(BG),
            );
            y += 1;
        }

        if !slash_matches.is_empty() && y < area.y + area.height {
            let summary: String = slash_matches
                .iter()
                .take(4)
                .cloned()
                .collect::<Vec<_>>()
                .join("  ");
            buf.set_stringn(
                area.x,
                y,
                format!("  指令：{summary}"),
                area.width as usize,
                Style::new().fg(RIDE_ORANGE).bg(BG),
            );
            y += 1;
        }

        let rule_style = Style::new().fg(COMPOSER_FG).bg(BG);
        let top_rule = "─".repeat(area.width as usize);
        buf.set_stringn(area.x, y, top_rule, area.width as usize, rule_style);
        y += 1;

        let remaining = (area.y + area.height).saturating_sub(y);
        let body_rows = remaining.saturating_sub(1).max(1) as usize;
        let text_w = (area.width as usize).saturating_sub(4).max(1);
        self.editor.text_width = text_w;
        self.editor.sync_scroll(body_rows);

        let wrapped = all_wrapped_rows(&self.editor.input, text_w);
        let input_start_y = y;
        for row_idx in 0..body_rows {
            let row_y = y + row_idx as u16;
            if row_y >= area.y + area.height {
                break;
            }
            let prefix = if row_idx == 0 && self.editor.scroll == 0 {
                Span::styled(" › ", Style::new().fg(RIDE_ORANGE).bg(BG).bold())
            } else {
                Span::styled("   ", Style::new().fg(MUTED_FG).bg(BG))
            };
            let content = wrapped
                .get(self.editor.scroll + row_idx)
                .cloned()
                .unwrap_or_default();
            let line = if self.editor.input.is_empty() && row_idx == 0 {
                Line::from(vec![
                    prefix,
                    Span::styled(
                        "给 Ride 发消息（Shift+Enter 换行，/help 查看指令）",
                        Style::new().fg(MUTED_FG).bg(BG),
                    ),
                ])
            } else {
                Line::from(vec![
                    prefix,
                    Span::styled(content, Style::new().fg(TEXT_FG).bg(BG)),
                ])
            };
            buf.set_line(area.x, row_y, &line, area.width);
        }
        y = (y + body_rows as u16).min(area.y + area.height);

        if y < area.y + area.height {
            let status = if busy {
                match state_label {
                    Some("answering") => "正在回复…",
                    Some("compacting") => "正在压缩上下文…",
                    Some(other) => other,
                    None => "正在处理…",
                }
            } else if !self.focused {
                "历史浏览 · 按 i 或 Esc 返回输入"
            } else {
                "Enter 发送 · F2 工作区 · F3 模型 · F4 人设 · Ctrl+T 折叠"
            };
            let label = clip_display_width(&format!("── {status} "), area.width as usize);
            let tail = "─".repeat((area.width as usize).saturating_sub(label.width()));
            buf.set_stringn(
                area.x,
                y,
                format!("{label}{tail}"),
                area.width as usize,
                rule_style,
            );
        }

        if !self.focused {
            return None;
        }
        let (vrow, vcol) = cursor_visual_pos(&self.editor.input, self.editor.cursor, text_w);
        let rel_y = vrow
            .saturating_sub(self.editor.scroll)
            .min(body_rows.saturating_sub(1));
        let cx = area.x + 3 + (vcol as u16).min(text_w as u16);
        let cy = input_start_y + rel_y as u16;
        Some(Position::new(cx, cy))
    }

    pub fn matching_slash_commands(&self, commands: &[SlashCommandItem]) -> Vec<String> {
        let Some(prefix) = self.editor.input.trim_start().strip_prefix('/') else {
            return Vec::new();
        };
        if prefix.contains(' ') {
            return Vec::new();
        }
        commands
            .iter()
            .filter(|c| c.name.starts_with(prefix))
            .take(4)
            .map(|c| format!("/{}", c.name))
            .collect()
    }
}
