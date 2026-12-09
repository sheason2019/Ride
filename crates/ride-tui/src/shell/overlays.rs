//! Host opaque overlays: `CommandPalette`, `ConfirmDialog`, `ToastState`,
//! all clearing underneath via `ratatui::widgets::Clear` + explicit background.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ride_tui_sdk::types::LogLevel;
use ride_tui_widgets::editor::Editor;
use ride_tui_widgets::text::{clip_display_width, truncate_to_display_width};
use ride_tui_widgets::theme::{
    BORDER_FG, CODE_BLOCK_BG, CODE_FG, ERROR_FG, MUTED_FG, RIDE_ORANGE, TEXT_FG, TOOL_WARN_FG,
};
use unicode_width::UnicodeWidthStr;

use super::router::RouteId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteAction {
    Navigate(RouteId),
    OpenModal(RouteId),
    OpenDaemonScreen,
    CloseSplit,
    GoBack,
}

#[derive(Debug, Clone)]
pub struct PaletteEntry {
    pub label: String,
    pub subtitle: String,
    pub shortcut_hint: Option<String>,
    pub action: PaletteAction,
}

#[derive(Debug, Default)]
pub struct CommandPalette {
    open: bool,
    query: Editor,
    entries: Vec<PaletteEntry>,
    selected: usize,
}

impl CommandPalette {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self, entries: Vec<PaletteEntry>) {
        self.open = true;
        self.query.clear();
        self.entries = entries;
        self.selected = 0;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.selected = 0;
    }

    pub fn paste(&mut self, text: &str) {
        if !self.open {
            return;
        }
        let clean: String = text.chars().filter(|c| !matches!(c, '\n' | '\r')).collect();
        self.query.insert(&clean);
        self.selected = 0;
    }

    fn filtered(&self) -> Vec<&PaletteEntry> {
        let needle = self.query.input.trim().to_lowercase();
        if needle.is_empty() {
            return self.entries.iter().collect();
        }
        self.entries
            .iter()
            .filter(|e| {
                e.label.to_lowercase().contains(&needle)
                    || e.subtitle.to_lowercase().contains(&needle)
            })
            .collect()
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Option<PaletteAction> {
        let count = self.filtered().len();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                self.close();
                None
            }
            KeyCode::Up => {
                if count > 0 {
                    self.selected = if self.selected == 0 {
                        count - 1
                    } else {
                        self.selected - 1
                    };
                }
                None
            }
            KeyCode::Down => {
                if count > 0 {
                    self.selected = (self.selected + 1) % count;
                }
                None
            }
            KeyCode::Enter => {
                let chosen = self.filtered().get(self.selected).map(|e| e.action.clone());
                self.close();
                chosen
            }
            KeyCode::Backspace => {
                self.query.backspace();
                self.selected = 0;
                None
            }
            KeyCode::Char('u') if ctrl => {
                self.query.clear();
                self.selected = 0;
                None
            }
            KeyCode::Char(c) if !ctrl => {
                self.query.insert(&c.to_string());
                self.selected = 0;
                None
            }
            _ => None,
        }
    }

    pub fn render(&self, frame: &mut Frame, area: Rect) {
        if !self.open || area.width < 10 || area.height < 6 {
            return;
        }
        let pw = area.width.saturating_sub(4).min(72);
        let ph = area.height.saturating_sub(2).min(16);
        let x = area.x + area.width.saturating_sub(pw) / 2;
        let y = area.y + area.height.saturating_sub(ph) / 2;
        let rect = Rect::new(x, y, pw, ph);

        frame.render_widget(Clear, rect);
        let bg = Style::new().bg(CODE_BLOCK_BG).fg(TEXT_FG);
        let block = Block::default()
            .title(" 命令面板 (Ctrl+K) ")
            .borders(Borders::ALL)
            .border_style(Style::new().fg(RIDE_ORANGE).bg(CODE_BLOCK_BG))
            .style(bg);
        let inner = block.inner(rect);
        frame.render_widget(block, rect);

        let w = inner.width.max(1) as usize;
        let [input_rect, list_rect] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(inner);

        let mut prompt = self.query.input.clone();
        prompt.insert(self.query.cursor_byte(), '▏');
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_to_display_width(&format!("> {prompt}"), w),
                Style::new().fg(TEXT_FG).bg(CODE_BLOCK_BG),
            ))),
            input_rect,
        );

        let items = self.filtered();
        let max_rows = list_rect.height as usize;
        let start = self.selected.saturating_sub(max_rows.saturating_sub(1));
        let mut lines = Vec::new();
        for (idx, entry) in items.iter().enumerate().skip(start).take(max_rows) {
            let picked = idx == self.selected;
            let mark = if picked { "› " } else { "  " };
            let hint = entry
                .shortcut_hint
                .as_deref()
                .map(|h| format!(" [{h}]"))
                .unwrap_or_default();
            let row = format!("{mark}{}  {}{hint}", entry.label, entry.subtitle);
            let style = if picked {
                Style::new().fg(RIDE_ORANGE).bg(CODE_BLOCK_BG).bold()
            } else {
                Style::new().fg(TEXT_FG).bg(CODE_BLOCK_BG)
            };
            lines.push(Line::from(Span::styled(
                truncate_to_display_width(&row, w),
                style,
            )));
        }
        if lines.is_empty() {
            lines.push(Line::from(Span::styled(
                "  没有匹配的命令",
                Style::new().fg(MUTED_FG).bg(CODE_BLOCK_BG),
            )));
        }
        frame.render_widget(Paragraph::new(lines).style(bg), list_rect);
    }
}

#[derive(Debug, Clone)]
pub struct ConfirmDialog {
    pub title: String,
    pub message: String,
    pub confirmed: bool,
}

impl ConfirmDialog {
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<bool> {
        match key.code {
            KeyCode::Left | KeyCode::Right | KeyCode::Tab => {
                self.confirmed = !self.confirmed;
                None
            }
            KeyCode::Enter => Some(self.confirmed),
            KeyCode::Char('y' | 'Y') => Some(true),
            KeyCode::Esc | KeyCode::Char('n' | 'N') => Some(false),
            _ => None,
        }
    }

    pub fn render(&self, frame: &mut Frame, area: Rect) {
        if area.width < 16 || area.height < 6 {
            return;
        }
        let w = area.width.saturating_sub(4).min(56);
        let h = 6u16.min(area.height);
        let rect = Rect::new(
            area.x + area.width.saturating_sub(w) / 2,
            area.y + area.height.saturating_sub(h) / 2,
            w,
            h,
        );
        frame.render_widget(Clear, rect);
        let bg = Style::new().bg(CODE_BLOCK_BG).fg(TEXT_FG);
        let buttons = if self.confirmed {
            "  [否]   > 是 <"
        } else {
            "  > 否 <   [是]"
        };
        let block = Block::default()
            .title(clip_display_width(
                &format!(" {} ", self.title),
                w.saturating_sub(2) as usize,
            ))
            .borders(Borders::ALL)
            .border_style(Style::new().fg(TOOL_WARN_FG).bg(CODE_BLOCK_BG))
            .style(bg);
        let inner_w = w.saturating_sub(2) as usize;
        let lines = vec![
            Line::from(Span::styled(clip_display_width(&self.message, inner_w), bg)),
            Line::from(""),
            Line::from(Span::styled(
                buttons,
                Style::new().fg(RIDE_ORANGE).bg(CODE_BLOCK_BG),
            )),
        ];
        frame.render_widget(Paragraph::new(lines).block(block), rect);
    }
}

#[derive(Debug, Default)]
pub struct ToastState {
    active: Option<(LogLevel, String, Instant)>,
}

impl ToastState {
    pub fn push(&mut self, level: LogLevel, msg: String, now: Instant) {
        self.active = Some((level, msg, now + Duration::from_secs(4)));
    }

    pub fn prune(&mut self, now: Instant) {
        if self.active.as_ref().is_some_and(|(_, _, exp)| now >= *exp) {
            self.active = None;
        }
    }

    pub fn current(&self) -> Option<(LogLevel, &str)> {
        self.active.as_ref().map(|(l, m, _)| (*l, m.as_str()))
    }

    pub fn render(&self, frame: &mut Frame, area: Rect) {
        let Some((level, msg, _)) = &self.active else {
            return;
        };
        if area.width < 12 || area.height < 4 {
            return;
        }
        let color = match level {
            LogLevel::Error => ERROR_FG,
            LogLevel::Warn => TOOL_WARN_FG,
            LogLevel::Info => CODE_FG,
            LogLevel::Debug => BORDER_FG,
        };
        let max_w = area.width.saturating_sub(4).min(56);
        let tw = (msg.width() as u16 + 4).clamp(16, max_w);
        let rect = Rect::new(
            area.x + area.width.saturating_sub(tw + 1),
            area.y + area.height.saturating_sub(4),
            tw,
            3,
        );
        frame.render_widget(Clear, rect);
        let bg = Style::new().bg(CODE_BLOCK_BG).fg(TEXT_FG);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::new().fg(color).bg(CODE_BLOCK_BG))
            .style(bg);
        let inner_w = tw.saturating_sub(2) as usize;
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_to_display_width(msg, inner_w),
                bg,
            )))
            .block(block),
            rect,
        );
    }
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    fn dump(buf: &ratatui::buffer::Buffer) -> String {
        let mut out = String::new();
        for y in 0..buf.area.height {
            let mut x = 0u16;
            while x < buf.area.width {
                let sym = buf[(x, y)].symbol();
                out.push_str(sym);
                x = x.saturating_add(sym.width().max(1) as u16);
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn toast_and_confirm_dialog_size_and_clip_by_cjk_display_width() {
        let mut toast = ToastState::default();
        toast.push(
            LogLevel::Info,
            "已切换模型为测试模型".to_string(),
            Instant::now(),
        );
        let backend = TestBackend::new(60, 12);
        let mut term = Terminal::new(backend).unwrap();
        let completed = term.draw(|f| toast.render(f, f.area())).unwrap();
        let text = dump(completed.buffer);
        assert!(text.contains("已切换模型为测试模型"), "{text}");

        let dlg = ConfirmDialog {
            title: "确认卸载核心扩展包".to_string(),
            message: "确定要移除这个包含中文描述的扩展包吗？".to_string(),
            confirmed: true,
        };
        let backend2 = TestBackend::new(35, 10);
        let mut term2 = Terminal::new(backend2).unwrap();
        let c2 = term2.draw(|f| dlg.render(f, f.area())).unwrap();
        let t2 = dump(c2.buffer);
        assert!(t2.contains("[否]   > 是 <"), "{t2}");
        for y in 0..10 {
            assert!(c2.buffer[(34, y)].symbol().width() <= 1);
        }
    }
}
