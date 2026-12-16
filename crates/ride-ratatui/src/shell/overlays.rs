//! Borderless elevated host overlays (`CommandPalette`, `ConfirmDialog`, `ToastState`)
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

    pub fn render(&self, frame: &mut Frame, area: Rect, theme: &SurfaceTheme) {
        if area.width < 16 || area.height < 6 {
            return;
        }
        let (no_span, yes_span) = if self.confirmed {
            (
                TextSpan::styled("[否]", Tone::Muted),
                TextSpan::styled("> 是 <", Tone::Inverse)
                    .with_bg(SurfaceTone::Cta)
                    .bold(),
            )
        } else {
            (
                TextSpan::styled("> 否 <", Tone::Inverse)
                    .with_bg(SurfaceTone::Cta)
                    .bold(),
                TextSpan::styled("[是]", Tone::Muted),
            )
        };
        let tree = h::modal(
            ModalProps {
                title: format!("⚠ {}", self.title),
                subtitle: None,
                width_pct: 0,
                height_pct: 0,
                dismissible: true,
            },
            Style::col().max_w(58).max_h(10).gap(1),
            vec![
                h::text_trunc(self.message.clone(), Style::default().h(1)),
                h::rich_text(
                    vec![TextSpan::raw("  "), no_span, TextSpan::raw("   "), yes_span],
                    Style::default().h(1),
                ),
            ],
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

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;

    use crate::engine::ThemeBrightness;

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
    fn toast_confirm_and_palette_render_borderless_with_scrim_and_shadow() {
        for theme in [SurfaceTheme::dark(None), SurfaceTheme::light(None)] {
            let mut toast = ToastState::default();
            toast.push(
                LogLevel::Info,
                "已切换模型为测试模型".to_string(),
                Instant::now(),
            );
            let backend = TestBackend::new(60, 12);
            let mut term = Terminal::new(backend).unwrap();
            let completed = term.draw(|f| toast.render(f, f.area(), &theme)).unwrap();
            let text = dump(completed.buffer);
            assert!(text.contains("已切换模型为测试模型"), "{text}");
            assert!(!text.contains('┌') && !text.contains('┘'), "{text}");

            let dlg = ConfirmDialog {
                title: "确认卸载核心扩展包".to_string(),
                message: "确定要移除这个包含中文描述的扩展包吗？".to_string(),
                confirmed: true,
            };
            let backend2 = TestBackend::new(35, 10);
            let mut term2 = Terminal::new(backend2).unwrap();
            let c2 = term2.draw(|f| dlg.render(f, f.area(), &theme)).unwrap();
            let t2 = dump(c2.buffer);
            assert!(t2.contains("[否]   > 是 <"), "{t2}");
            assert!(!t2.contains('┌') && !t2.contains('┘'), "{t2}");
            assert!(t2.contains('▀'), "missing bottom half-block shadow: {t2}");
            assert_ne!(c2.buffer[(0, 0)].bg, Color::Reset);
            for y in 0..10 {
                assert!(c2.buffer[(34, y)].symbol().width() <= 1);
            }

            let mut pal = CommandPalette::default();
            pal.open(vec![PaletteEntry {
                label: "选择模型".to_string(),
                subtitle: "/m/ride-std/models".to_string(),
                shortcut_hint: Some("F3".to_string()),
                action: PaletteAction::OpenDaemonScreen,
            }]);
            let backend3 = TestBackend::new(76, 16);
            let mut term3 = Terminal::new(backend3).unwrap();
            let c3 = term3.draw(|f| pal.render(f, f.area(), &theme)).unwrap();
            let t3 = dump(c3.buffer);
            assert!(t3.contains("命令面板 (Ctrl+K)"), "{t3}");
            assert!(t3.contains("选择模型"), "{t3}");
            assert!(!t3.contains('┌') && !t3.contains('┘'), "{t3}");
            assert_ne!(c3.buffer[(0, 0)].bg, Color::Reset);
            if theme.brightness == ThemeBrightness::Light {
                assert_ne!(c3.buffer[(0, 0)].bg, Color::Rgb(0, 0, 0));
            }
        }
    }
}
