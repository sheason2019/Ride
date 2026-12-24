//! Borderless elevated host overlays (`CommandPalette`, `ToastState`)
//! rendered declaratively via `crate::engine`.

use std::time::{Duration, Instant};

use crate::types::LogLevel;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

use crate::engine::widgets::editor::Editor;
use crate::engine::widgets::list::ListItemData;
use crate::engine::widgets::text::clip_display_width;
use crate::engine::{ModalProps, Style, SurfaceTheme, SurfaceTone, TextSpan, Tone, vnode as h};

use crate::types::RouteId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteAction {
    Navigate(RouteId),
    OpenModal(RouteId),
    OpenCentralScreen,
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

    pub fn refresh_entries(&mut self, entries: Vec<PaletteEntry>) {
        self.entries = entries;
        let count = self.filtered().len();
        if count == 0 {
            self.selected = 0;
        } else if self.selected >= count {
            self.selected = count - 1;
        }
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

    pub fn render(&self, frame: &mut Frame, area: Rect, theme: &SurfaceTheme) {
        if !self.open || area.width < 10 || area.height < 6 {
            return;
        }
        let ph = area.height.saturating_sub(3).clamp(6, 17).min(area.height);
        let mut prompt = self.query.input.clone();
        prompt.insert(self.query.cursor_byte(), '▏');

        let input_row = h::row(
            Style::row().h(1).bg(SurfaceTone::Input),
            vec![h::rich_text_trunc(
                vec![
                    TextSpan::styled("┃ ", Tone::Accent).bold(),
                    TextSpan::styled(format!("> {prompt}"), Tone::Default),
                ],
                Style::row().grow(1.0).h(1),
            )],
        );
        let items: Vec<ListItemData> = self
            .filtered()
            .into_iter()
            .map(|e| ListItemData {
                id: e.subtitle.clone(),
                label: e.label.clone(),
                subtitle: (!e.subtitle.is_empty()).then(|| e.subtitle.clone()),
                badge: e.shortcut_hint.as_ref().map(|h| format!("[{h}]")),
                badge_tone: Tone::Accent,
                disabled: false,
            })
            .collect();
        let list_node = h::list(
            items,
            Some(self.selected as u32),
            Some("没有匹配的命令".to_string()),
            Style::col().grow(1.0),
        );
        let gap = if ph >= 9 { 1 } else { 0 };
        let tree = h::modal(
            ModalProps {
                title: "命令面板 (Ctrl+K)".to_string(),
                subtitle: None,
                width_pct: 0,
                height_pct: 0,
                dismissible: true,
            },
            Style::col().max_w(72).h(ph).gap(gap),
            vec![input_row, list_node],
        );
        h::render_vnode(frame, area, theme, tree);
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

    pub fn render(&self, frame: &mut Frame, area: Rect, theme: &SurfaceTheme) {
        let Some((level, msg, _)) = &self.active else {
            return;
        };
        if area.width < 12 || area.height < 4 {
            return;
        }
        let tone = match level {
            LogLevel::Error => Tone::Error,
            LogLevel::Warn => Tone::Warning,
            LogLevel::Info => Tone::Success,
            LogLevel::Debug => Tone::Muted,
        };
        let max_w = area.width.saturating_sub(4).min(56);
        let tw = (msg.width() as u16 + 6).clamp(16, max_w);
        let rect = Rect::new(
            area.x + area.width.saturating_sub(tw + 2),
            area.y + area.height.saturating_sub(3),
            tw,
            1,
        );
        let clipped = clip_display_width(msg, tw.saturating_sub(3) as usize);
        let tree = h::row(
            Style::row().w(tw).h(1).bg(SurfaceTone::Modal).shadow(true),
            vec![h::rich_text_trunc(
                vec![
                    TextSpan::styled("┃ ", tone).bold(),
                    TextSpan::styled(clipped, Tone::Default),
                ],
                Style::row().w(tw).h(1),
            )],
        );
        h::render_vnode(frame, rect, theme, tree);
    }
}
