use std::cell::Cell;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Span;
use ratatui::widgets::Paragraph;
use ride_std_types::DaemonClient;
use ride_std_types::view::ModelView;

use crate::focus::Outcome;
use crate::framed_list::{FramedList, Item, Row};
use crate::theme::{BG, MUTED_FG, TEXT_FG};

/// The most models shown at once; the rest scroll.
const MAX_VISIBLE: usize = 10;

#[derive(Debug, Clone, Default)]
pub struct ModelSelector {
    models: Vec<ModelView>,
    selected: usize,
    open: bool,
    current_model: Option<String>,
    top: Cell<usize>,
}

impl ModelSelector {
    pub fn open(&mut self, models: Vec<ModelView>, current_model: Option<&str>) {
        self.current_model = current_model.map(str::to_owned);
        self.selected = models
            .iter()
            .position(|e| Some(e.name.as_str()) == current_model)
            .unwrap_or(0);
        self.models = models;
        self.open = true;
    }

    pub fn close(&mut self) {
        self.models.clear();
        self.selected = 0;
        self.open = false;
        self.current_model = None;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn selected_model(&self) -> Option<&ModelView> {
        self.models.get(self.selected)
    }

    pub fn height(&self) -> u16 {
        (self.models.len().clamp(1, MAX_VISIBLE) + 3) as u16
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Outcome {
        match key.code {
            KeyCode::Esc => {
                self.close();
                Outcome::Continue
            }
            KeyCode::Up => {
                self.select_prev();
                Outcome::Continue
            }
            KeyCode::Down => {
                self.select_next();
                Outcome::Continue
            }
            KeyCode::Enter => Outcome::ModelSelect,
            _ => Outcome::Continue,
        }
    }

    fn select_prev(&mut self) {
        if self.models.is_empty() {
            return;
        }
        self.selected = if self.selected == 0 {
            self.models.len() - 1
        } else {
            self.selected - 1
        };
    }

    fn select_next(&mut self) {
        if self.models.is_empty() {
            return;
        }
        self.selected = (self.selected + 1) % self.models.len();
    }

    /// The models in a frame filling `area`: each name, the current one
    /// ticked, then its provider and context length.
    pub fn render(&self, frame: &mut Frame, area: Rect) {
        let text = Style::new().fg(TEXT_FG).bg(BG);
        let muted = Style::new().fg(MUTED_FG).bg(BG);
        let items: Vec<Item> = (self.models.iter())
            .map(|entry| {
                let mut name = vec![Span::styled(entry.name.clone(), text)];
                if Some(entry.name.as_str()) == self.current_model.as_deref() {
                    name.push(Span::styled(" ✓", text));
                }
                let ctx = entry
                    .context_length
                    .map_or_else(|| "-".into(), |n| DaemonClient::token_count(n.into()));
                let note = format!("{} · {ctx} ctx", entry.provider);
                vec![Row::new(name).right(vec![Span::styled(note, muted)])]
            })
            .collect();
        let count = if self.models.is_empty() {
            0
        } else {
            self.selected + 1
        };
        let hint = format!(
            "{count}/{}  ↑↓ select  Enter switch  Esc cancel",
            self.models.len()
        );
        let list = FramedList {
            title: "Models",
            items: &items,
            selected: self.selected,
            top: &self.top,
            empty: "No matches",
            hint: &hint,
        };
        let lines = list.lines(area.width.max(1) as usize, area.height as usize);
        frame.render_widget(Paragraph::new(lines), area);
    }
}
