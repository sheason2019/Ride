//! Borderless elevated host overlay (`ToastState`) rendered declaratively via `crate::engine`.

use std::time::{Duration, Instant};

use crate::types::LogLevel;
use ratatui::Frame;
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

use crate::engine::widgets::text::clip_display_width;
use crate::engine::{Style, SurfaceTheme, SurfaceTone, TextSpan, Tone, vnode as h};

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
