use std::cell::Cell;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::editor::Editor;
use crate::focus::Outcome;
use crate::framed_list::{FramedList, Item, Row};
use crate::text::truncate_to_display_width;
use crate::theme::{BG, MUTED_FG, RIDE_ORANGE, TEXT_FG, TOOL_WARN_FG};

#[derive(Debug, Clone, Default)]
enum Step {
    #[default]
    Menu,
    Url(Editor),
    Secret {
        url: String,
        secret: String,
    },
    Connecting {
        url: String,
    },
}

/// Full-screen view shown when the daemon cannot be reached after an
/// automatic `Daemon::embedded` and reconnect attempt.
#[derive(Debug, Default)]
pub struct Disconnected {
    url: String,
    reason: String,
    selected: usize,
    step: Step,
    input_error: Option<String>,
    top: Cell<usize>,
}

impl Disconnected {
    pub fn open(&mut self, url: impl Into<String>, reason: impl Into<String>) {
        let url = url.into();
        let reason = reason.into();
        if self.url != url {
            self.url = url;
            self.selected = 0;
        }
        self.reason = reason;
        if !matches!(
            self.step,
            Step::Url(_) | Step::Secret { .. } | Step::Connecting { .. }
        ) {
            self.step = Step::Menu;
        }
    }

    pub fn close(&mut self) {
        *self = Self::default();
    }

    pub fn is_busy(&self) -> bool {
        !matches!(self.step, Step::Menu)
    }

    pub fn is_connecting(&self) -> bool {
        matches!(self.step, Step::Connecting { .. })
    }

    pub fn begin_connect(&mut self, url: &str) {
        self.input_error = None;
        self.step = Step::Connecting {
            url: url.to_string(),
        };
    }

    pub fn ask_secret(&mut self, url: String) {
        self.input_error = None;
        self.step = Step::Secret {
            url,
            secret: String::new(),
        };
    }

    pub fn fail(&mut self, url: String, reason: String) {
        self.url = url;
        self.reason = reason;
        self.input_error = None;
        self.step = Step::Menu;
    }

    pub fn paste(&mut self, text: &str) {
        let clean: String = text.chars().filter(|&c| c != '\n' && c != '\r').collect();
        match &mut self.step {
            Step::Url(editor) => {
                editor.insert(&clean);
                self.input_error = None;
            }
            Step::Secret { secret, .. } => {
                secret.push_str(&clean);
                self.input_error = None;
            }
            _ => {}
        }
    }

    fn open_url_prompt(&mut self) {
        let mut editor = Editor::new();
        let local = ride_kernel::local_url(ride_kernel::DEFAULT_PORT);
        if self.url != local {
            editor.set_text(local);
        }
        self.input_error = None;
        self.step = Step::Url(editor);
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Outcome {
        match &mut self.step {
            Step::Connecting { .. } => Outcome::Continue,
            Step::Menu => self.handle_menu_key(key),
            Step::Url(_) => self.handle_url_key(key),
            Step::Secret { .. } => self.handle_secret_key(key),
        }
    }

    fn handle_menu_key(&mut self, key: KeyEvent) -> Outcome {
        match key.code {
            KeyCode::Up => {
                self.selected = if self.selected == 0 {
                    2
                } else {
                    self.selected - 1
                };
                Outcome::Continue
            }
            KeyCode::Down => {
                self.selected = (self.selected + 1) % 3;
                Outcome::Continue
            }
            KeyCode::Enter => match self.selected {
                0 => Outcome::Reconnect {
                    url: self.url.clone(),
                    secret: None,
                },
                1 => {
                    self.open_url_prompt();
                    Outcome::Continue
                }
                _ => Outcome::Quit,
            },
            KeyCode::Char('r') | KeyCode::Char('R') => Outcome::Reconnect {
                url: self.url.clone(),
                secret: None,
            },
            KeyCode::Char('s') | KeyCode::Char('S') => {
                self.open_url_prompt();
                Outcome::Continue
            }
            KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => Outcome::Quit,
            _ => Outcome::Continue,
        }
    }

    fn handle_url_key(&mut self, key: KeyEvent) -> Outcome {
        let Step::Url(editor) = &mut self.step else {
            return Outcome::Continue;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                self.input_error = None;
                self.step = Step::Menu;
            }
            KeyCode::Enter => {
                let typed = editor.input.clone();
                match ride_kernel::daemon_url(&typed) {
                    Ok(url) => {
                        return Outcome::Reconnect { url, secret: None };
                    }
                    Err(err) => self.input_error = Some(err),
                }
            }
            KeyCode::Backspace => {
                editor.backspace();
                self.input_error = None;
            }
            KeyCode::Left => editor.move_left(),
            KeyCode::Right => editor.move_right(),
            KeyCode::Home => editor.move_line_start(),
            KeyCode::End => editor.move_line_end(),
            KeyCode::Char('a') if ctrl => editor.move_line_start(),
            KeyCode::Char('e') if ctrl => editor.move_line_end(),
            KeyCode::Char('u') if ctrl => {
                editor.clear();
                self.input_error = None;
            }
            KeyCode::Char('w') if ctrl => {
                editor.delete_word_left();
                self.input_error = None;
            }
            KeyCode::Char(c) if !ctrl => {
                editor.insert(&c.to_string());
                self.input_error = None;
            }
            _ => {}
        }
        Outcome::Continue
    }

    fn handle_secret_key(&mut self, key: KeyEvent) -> Outcome {
        let Step::Secret { url, secret } = &mut self.step else {
            return Outcome::Continue;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                self.input_error = None;
                self.step = Step::Menu;
            }
            KeyCode::Enter => {
                if !secret.is_empty() {
                    return Outcome::Reconnect {
                        url: url.clone(),
                        secret: Some(secret.clone()),
                    };
                }
            }
            KeyCode::Backspace => {
                secret.pop();
            }
            KeyCode::Char('u' | 'w') if ctrl => {
                secret.clear();
            }
            KeyCode::Char(c) if !ctrl => {
                secret.push(c);
            }
            _ => {}
        }
        Outcome::Continue
    }

    pub fn render(&self, frame: &mut Frame, area: Rect) {
        let width = area.width.max(1) as usize;
        let height = area.height.max(1) as usize;
        let text = Style::new().fg(TEXT_FG).bg(BG);
        let muted = Style::new().fg(MUTED_FG).bg(BG);
        let warn = Style::new().fg(TOOL_WARN_FG).bg(BG);

        let local = ride_kernel::local_url(ride_kernel::DEFAULT_PORT);
        let switch_note = if self.url != local {
            format!("default: {local}")
        } else {
            "enter another URL".to_string()
        };

        let reason_line = self
            .reason
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or(&self.reason);
        let items: Vec<Item> = vec![
            vec![
                Row::new(vec![Span::styled("Reconnect", text)])
                    .right(vec![Span::styled(self.url.clone(), muted)]),
                Row::new(vec![Span::styled(format!("  {reason_line}"), warn)]),
            ],
            vec![
                Row::new(vec![Span::styled("Switch daemon", text)])
                    .right(vec![Span::styled(switch_note, muted)]),
            ],
            vec![
                Row::new(vec![Span::styled("Quit", text)])
                    .right(vec![Span::styled("exit ride", muted)]),
            ],
        ];

        let hint = "↑↓ select  Enter confirm  r reconnect  s switch  q/Esc quit";
        let list = FramedList {
            title: "Daemon Disconnected",
            items: &items,
            selected: self.selected,
            top: &self.top,
            empty: "",
            hint,
        };

        let block = self.prompt_lines(width);
        let mut lines = if block.is_empty() {
            list.lines(width, height)
        } else {
            let mut lines = list.lines(width, (height + 1).saturating_sub(block.len()));
            lines.pop();
            lines.extend(block);
            lines
        };
        let bg = Style::new().bg(BG);
        while lines.len() < height {
            lines.push(Line::from(Span::styled(" ".repeat(width), bg)));
        }
        frame.render_widget(Paragraph::new(lines), area);
    }

    fn prompt_lines(&self, width: usize) -> Vec<Line<'static>> {
        let w = width.max(1);
        let accent_bold = Style::new().fg(RIDE_ORANGE).bg(BG).bold();
        let warn = Style::new().fg(TOOL_WARN_FG).bg(BG);
        let text = Style::new().fg(TEXT_FG).bg(BG);
        let muted = Style::new().fg(MUTED_FG).bg(BG);

        match &self.step {
            Step::Menu => Vec::new(),
            Step::Connecting { url } => {
                let spinner = crate::loader::frame_now();
                let line = format!(" {spinner} Connecting to {url}…");
                vec![Line::from(Span::styled(
                    pad(&truncate_to_display_width(&line, w), w),
                    muted,
                ))]
            }
            Step::Url(editor) => {
                let mut lines = Vec::new();
                if let Some(err) = &self.input_error {
                    let msg = truncate_to_display_width(&format!(" {err}"), w);
                    lines.push(Line::from(Span::styled(pad(&msg, w), warn)));
                }
                let title = "Switch daemon";
                lines.push(Line::from(Span::styled(
                    format!(
                        "─ {title} {}",
                        "─".repeat(w.saturating_sub(title.width() + 3))
                    ),
                    accent_bold,
                )));
                let (before, after) = split_at_char(&editor.input, editor.cursor);
                let field = format!("  URL: {before}█{after}");
                lines.push(Line::from(Span::styled(
                    pad(&truncate_to_display_width(&field, w), w),
                    text,
                )));
                lines.push(Line::from(Span::styled(
                    pad(" Enter connect · Ctrl+U clear · Esc cancel", w),
                    muted,
                )));
                lines
            }
            Step::Secret { url, secret } => {
                let mut lines = Vec::new();
                let title =
                    truncate_to_display_width(&format!("Secret for {url}"), w.saturating_sub(4));
                lines.push(Line::from(Span::styled(
                    format!(
                        "─ {title} {}",
                        "─".repeat(w.saturating_sub(title.width() + 3))
                    ),
                    accent_bold,
                )));
                let masked = "•".repeat(secret.chars().count());
                let field = format!("  Secret: {masked}█");
                lines.push(Line::from(Span::styled(
                    pad(&truncate_to_display_width(&field, w), w),
                    text,
                )));
                lines.push(Line::from(Span::styled(
                    pad(" Enter sign in · Ctrl+U clear · Esc cancel", w),
                    muted,
                )));
                lines
            }
        }
    }
}

fn split_at_char(s: &str, char_idx: usize) -> (&str, &str) {
    match s.char_indices().nth(char_idx) {
        Some((byte_idx, _)) => s.split_at(byte_idx),
        None => (s, ""),
    }
}

fn pad(s: &str, width: usize) -> String {
    format!("{s}{}", " ".repeat(width.saturating_sub(s.width())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn enter_on_reconnect_emits_reconnect_for_current_url() {
        let mut d = Disconnected::default();
        d.open("http://10.0.0.2:17433", "connection refused");
        assert_eq!(
            d.handle_key(key(KeyCode::Enter)),
            Outcome::Reconnect {
                url: "http://10.0.0.2:17433".into(),
                secret: None,
            }
        );
    }

    #[test]
    fn switching_daemon_validates_and_emits_new_url() {
        let mut d = Disconnected::default();
        d.open("http://127.0.0.1:17433", "connection refused");
        d.handle_key(key(KeyCode::Down));
        assert_eq!(d.handle_key(key(KeyCode::Enter)), Outcome::Continue);

        d.paste("http://10.0.0.5:17433/");
        assert_eq!(
            d.handle_key(key(KeyCode::Enter)),
            Outcome::Reconnect {
                url: "http://10.0.0.5:17433".into(),
                secret: None,
            }
        );
    }

    #[test]
    fn secret_prompt_submits_entered_secret() {
        let mut d = Disconnected::default();
        d.open("http://10.0.0.5:17433", "unauthorized");
        d.ask_secret("http://10.0.0.5:17433".into());
        d.paste("correct-horse-battery");
        assert_eq!(
            d.handle_key(key(KeyCode::Enter)),
            Outcome::Reconnect {
                url: "http://10.0.0.5:17433".into(),
                secret: Some("correct-horse-battery".into()),
            }
        );
    }
}
