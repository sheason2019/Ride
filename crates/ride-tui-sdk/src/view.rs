//! Ergonomic [`TuiView`] trait and [`TuiApp`] runner pairing a view with
//! a [`VirtualBackend`]-backed `ratatui::Terminal`.

use ratatui::{Frame, Terminal};

use crate::backend::VirtualBackend;
use crate::types::{FramePatch, TuiEvent};

/// Per-frame metadata passed into [`TuiView::render`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderContext {
    pub width: u16,
    pub height: u16,
    pub force_full: bool,
    pub capturing_text_input: bool,
}

/// Pure-Rust view trait implemented by `ride:tui-view@0.1.0` WASM modules.
pub trait TuiView: Default {
    fn handle_event(&mut self, event: TuiEvent) -> Result<bool, String>;
    fn render(&mut self, frame: &mut Frame, ctx: &mut RenderContext) -> Result<(), String>;
}

/// Stateful host-callable runner wrapping a [`TuiView`] and [`Terminal<VirtualBackend>`].
pub struct TuiApp<V: TuiView> {
    view: V,
    terminal: Terminal<VirtualBackend>,
}

impl<V: TuiView> Default for TuiApp<V> {
    fn default() -> Self {
        Self::new(V::default(), 80, 24)
    }
}

impl<V: TuiView> TuiApp<V> {
    pub fn new(view: V, width: u16, height: u16) -> Self {
        let terminal = Terminal::new(VirtualBackend::new(width, height))
            .expect("VirtualBackend Terminal::new is infallible");
        Self { view, terminal }
    }

    pub fn view(&self) -> &V {
        &self.view
    }

    pub fn view_mut(&mut self) -> &mut V {
        &mut self.view
    }

    pub fn handle_event(&mut self, event: TuiEvent) -> Result<bool, String> {
        match &event {
            TuiEvent::Mount { size, .. } | TuiEvent::Resize(size) => {
                self.terminal.backend_mut().resize(size.width, size.height);
            }
            _ => {}
        }
        self.view.handle_event(event)
    }

    pub fn render_frame(
        &mut self,
        width: u16,
        height: u16,
        force_full: bool,
    ) -> Result<FramePatch, String> {
        if self.terminal.backend().size_tuple() != (width, height) {
            self.terminal.backend_mut().resize(width, height);
        }
        let mut ctx = RenderContext {
            width,
            height,
            force_full,
            capturing_text_input: false,
        };
        let mut render_err: Option<String> = None;
        self.terminal
            .draw(|frame| {
                if let Err(err) = self.view.render(frame, &mut ctx) {
                    render_err = Some(err);
                }
            })
            .map_err(|err| err.to_string())?;
        if let Some(err) = render_err {
            return Err(err);
        }
        Ok(self
            .terminal
            .backend_mut()
            .take_patch(force_full, ctx.capturing_text_input))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{KeyEvent, RouteMode, Size, ThemePalette};
    use ratatui::widgets::Paragraph;

    #[derive(Default)]
    struct CounterView {
        count: u32,
        editing: bool,
    }

    impl TuiView for CounterView {
        fn handle_event(&mut self, event: TuiEvent) -> Result<bool, String> {
            match event {
                TuiEvent::Key(KeyEvent { code, .. }) if code == "+" => {
                    self.count += 1;
                    Ok(true)
                }
                TuiEvent::Key(KeyEvent { code, .. }) if code == "i" => {
                    self.editing = !self.editing;
                    Ok(true)
                }
                TuiEvent::Mount { .. } | TuiEvent::Resize(_) => Ok(true),
                _ => Ok(false),
            }
        }

        fn render(&mut self, frame: &mut Frame, ctx: &mut RenderContext) -> Result<(), String> {
            ctx.capturing_text_input = self.editing;
            let text = format!("count={}", self.count);
            frame.render_widget(Paragraph::new(text), frame.area());
            Ok(())
        }
    }

    #[test]
    fn tui_app_handles_mount_events_and_incremental_frames() {
        let mut app = TuiApp::<CounterView>::default();
        let dirty = app
            .handle_event(TuiEvent::Mount {
                route_path: "/counter".into(),
                params_json: None,
                mode: RouteMode::Page,
                size: Size {
                    width: 16,
                    height: 2,
                },
                theme: ThemePalette::default(),
            })
            .unwrap();
        assert!(dirty);

        let p1 = app.render_frame(16, 2, false).unwrap();
        assert!(p1.full_redraw);
        assert!(!p1.capturing_text_input);

        app.handle_event(TuiEvent::Key(KeyEvent {
            code: "+".into(),
            modifiers: 0,
        }))
        .unwrap();
        app.handle_event(TuiEvent::Key(KeyEvent {
            code: "i".into(),
            modifiers: 0,
        }))
        .unwrap();

        let p2 = app.render_frame(16, 2, false).unwrap();
        assert!(!p2.full_redraw);
        assert!(p2.capturing_text_input);
        assert_eq!(p2.cells.len(), 1);
        assert_eq!((p2.cells[0].x, p2.cells[0].symbol.as_str()), (6, "1"));
    }
}
