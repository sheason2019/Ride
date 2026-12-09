//! Borderless elevated host overlays: `CommandPalette`, `ConfirmDialog`, `ToastState`,
//! with backdrop scrims, soft outer drop shadows, and opaque surface fills.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::Span;
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Widget};
use ride_tui_sdk::types::LogLevel;
use ride_tui_widgets::editor::Editor;
use ride_tui_widgets::text::{clip_display_width, truncate_to_display_width};
use unicode_width::UnicodeWidthStr;

use crate::screens::kit::{
    SurfaceTheme, apply_backdrop_scrim, fit_ellipsis, paint_card_shadow, paint_two_tone_card,
    rail_span, row_lr_bg, styled_line_bg,
};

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
        apply_backdrop_scrim(frame.buffer_mut(), area, theme);

        let pw = area.width.saturating_sub(6).clamp(10, 72).min(area.width);
        let ph = area.height.saturating_sub(3).clamp(6, 17).min(area.height);
        let x = area.x + area.width.saturating_sub(pw) / 2;
        let y = area.y + area.height.saturating_sub(ph) / 2;
        let rect = Rect::new(x, y, pw, ph);

        let header_h = if ph >= 9 { 2 } else { 1 };
        let (header_inner, body_inner) =
            paint_two_tone_card(frame.buffer_mut(), rect, header_h, theme.modal_bg, theme);

        if header_inner.width > 0 && header_inner.height > 0 {
            let hw = header_inner.width as usize;
            let hdr_line = row_lr_bg(
                vec![Span::styled(
                    "命令面板 (Ctrl+K)",
                    Style::new()
                        .fg(theme.fg_primary)
                        .bg(theme.card_header_bg)
                        .bold(),
                )],
                vec![Span::styled(
                    "Esc",
                    Style::new().fg(theme.fg_muted).bg(theme.card_header_bg),
                )],
                hw,
                theme.card_header_bg,
            );
            frame.render_widget(
                Paragraph::new(hdr_line).style(Style::new().bg(theme.card_header_bg)),
                Rect::new(header_inner.x, header_inner.y, header_inner.width, 1),
            );
        }

        if body_inner.width == 0 || body_inner.height == 0 {
            return;
        }
        let w = body_inner.width as usize;
        let gap_h = u16::from(body_inner.height >= 4);
        let [input_rect, _gap, list_rect] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(gap_h),
            Constraint::Fill(1),
        ])
        .areas(body_inner);

        let mut prompt = self.query.input.clone();
        prompt.insert(self.query.cursor_byte(), '▏');
        let input_line = styled_line_bg(
            vec![
                rail_span(true, theme.input_bg, theme),
                Span::styled(
                    truncate_to_display_width(&format!("> {prompt}"), w.saturating_sub(2)),
                    Style::new().fg(theme.fg_primary).bg(theme.input_bg),
                ),
            ],
            w,
            theme.input_bg,
        );
        frame.render_widget(
            Paragraph::new(input_line).style(Style::new().bg(theme.input_bg)),
            input_rect,
        );

        let items = self.filtered();
        let max_rows = list_rect.height as usize;
        let start = self.selected.saturating_sub(max_rows.saturating_sub(1));
        let mut lines = Vec::new();
        for (idx, entry) in items.iter().enumerate().skip(start).take(max_rows) {
            let picked = idx == self.selected;
            let row_bg = if picked {
                theme.row_focus_bg
            } else {
                theme.modal_bg
            };
            let hint = entry
                .shortcut_hint
                .as_deref()
                .map(|h| format!("[{h}]"))
                .unwrap_or_default();
            let left_style = if picked {
                Style::new().fg(theme.fg_primary).bg(row_bg).bold()
            } else {
                Style::new().fg(theme.fg_primary).bg(row_bg)
            };
            let mut left_spans = vec![
                rail_span(picked, row_bg, theme),
                Span::styled(entry.label.clone(), left_style),
            ];
            if !entry.subtitle.is_empty() {
                left_spans.push(Span::styled(
                    format!("  {}", entry.subtitle),
                    Style::new().fg(theme.fg_muted).bg(row_bg),
                ));
            }
            let right_spans = if hint.is_empty() {
                Vec::new()
            } else {
                vec![Span::styled(hint, Style::new().fg(theme.accent).bg(row_bg))]
            };
            lines.push(row_lr_bg(left_spans, right_spans, w, row_bg));
        }
        if lines.is_empty() {
            lines.push(styled_line_bg(
                vec![Span::styled(
                    "  没有匹配的命令",
                    Style::new().fg(theme.fg_muted).bg(theme.modal_bg),
                )],
                w,
                theme.modal_bg,
            ));
        }
        frame.render_widget(
            Paragraph::new(lines).style(Style::new().bg(theme.modal_bg)),
            list_rect,
        );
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
        apply_backdrop_scrim(frame.buffer_mut(), area, theme);

        let w = area.width.saturating_sub(4).clamp(16, 58).min(area.width);
        let header_h = if area.height >= 10 { 2 } else { 1 };
        let h = (header_h + 4).min(area.height.saturating_sub(1)).max(5);
        let rect = Rect::new(
            area.x + area.width.saturating_sub(w) / 2,
            area.y + area.height.saturating_sub(h) / 2,
            w,
            h,
        );

        let (header_inner, body_inner) =
            paint_two_tone_card(frame.buffer_mut(), rect, header_h, theme.modal_bg, theme);

        if header_inner.width > 0 && header_inner.height > 0 {
            let hw = header_inner.width as usize;
            let hdr_line = styled_line_bg(
                vec![
                    Span::styled(
                        "⚠ ",
                        Style::new()
                            .fg(theme.status_warn)
                            .bg(theme.card_header_bg)
                            .bold(),
                    ),
                    Span::styled(
                        fit_ellipsis(&self.title, hw.saturating_sub(2)),
                        Style::new()
                            .fg(theme.fg_primary)
                            .bg(theme.card_header_bg)
                            .bold(),
                    ),
                ],
                hw,
                theme.card_header_bg,
            );
            frame.render_widget(
                Paragraph::new(hdr_line).style(Style::new().bg(theme.card_header_bg)),
                Rect::new(header_inner.x, header_inner.y, header_inner.width, 1),
            );
        }

        if body_inner.width == 0 || body_inner.height == 0 {
            return;
        }
        let bw = body_inner.width as usize;
        let (no_style, yes_style) = if self.confirmed {
            (
                Style::new().fg(theme.fg_muted).bg(theme.modal_bg),
                Style::new().fg(theme.cta_fg).bg(theme.cta_bg).bold(),
            )
        } else {
            (
                Style::new().fg(theme.cta_fg).bg(theme.cta_bg).bold(),
                Style::new().fg(theme.fg_muted).bg(theme.modal_bg),
            )
        };
        let (no_lbl, yes_lbl) = if self.confirmed {
            ("[否]", "> 是 <")
        } else {
            ("> 否 <", "[是]")
        };
        let btn_line = styled_line_bg(
            vec![
                Span::styled("  ", Style::new().bg(theme.modal_bg)),
                Span::styled(no_lbl, no_style),
                Span::styled("   ", Style::new().bg(theme.modal_bg)),
                Span::styled(yes_lbl, yes_style),
            ],
            bw,
            theme.modal_bg,
        );
        let lines = vec![
            styled_line_bg(
                vec![Span::styled(
                    clip_display_width(&self.message, bw),
                    Style::new().fg(theme.fg_primary).bg(theme.modal_bg),
                )],
                bw,
                theme.modal_bg,
            ),
            styled_line_bg(Vec::new(), bw, theme.modal_bg),
            btn_line,
        ];
        frame.render_widget(
            Paragraph::new(lines).style(Style::new().bg(theme.modal_bg)),
            body_inner,
        );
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
        let color = match level {
            LogLevel::Error => theme.status_err,
            LogLevel::Warn => theme.status_warn,
            LogLevel::Info => theme.status_ok,
            LogLevel::Debug => theme.fg_muted,
        };
        let max_w = area.width.saturating_sub(4).min(56);
        let tw = (msg.width() as u16 + 6).clamp(16, max_w);
        let rect = Rect::new(
            area.x + area.width.saturating_sub(tw + 2),
            area.y + area.height.saturating_sub(3),
            tw,
            1,
        );
        let buf = frame.buffer_mut();
        paint_card_shadow(buf, rect, theme);
        Clear.render(rect, buf);
        Block::default()
            .borders(Borders::NONE)
            .style(Style::new().bg(theme.modal_bg).fg(theme.fg_primary))
            .render(rect, buf);
        let inner_w = tw as usize;
        let line = styled_line_bg(
            vec![
                Span::styled("┃ ", Style::new().fg(color).bg(theme.modal_bg).bold()),
                Span::styled(
                    truncate_to_display_width(msg, inner_w.saturating_sub(3)),
                    Style::new().fg(theme.fg_primary).bg(theme.modal_bg),
                ),
            ],
            inner_w,
            theme.modal_bg,
        );
        frame.render_widget(
            Paragraph::new(line).style(Style::new().bg(theme.modal_bg)),
            rect,
        );
    }
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;

    use crate::screens::kit::ThemeBrightness;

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
            // Corner cell outside dialog must be scrim-dimmed (not Reset!).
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
