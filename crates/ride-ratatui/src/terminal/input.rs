//! Input normalization between Crossterm events and `ride:ratatui@0.4.0` protocol events.

use crate::types::{
    KeyEvent as SdkKeyEvent, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_SUPER, MouseEvent as SdkMouseEvent,
};
use crossterm::event::{
    KeyCode, KeyEvent as CtKeyEvent, KeyModifiers, MouseButton, MouseEvent as CtMouseEvent,
    MouseEventKind,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostInput {
    Key(CtKeyEvent),
    Paste(String),
    Mouse(CtMouseEvent),
    Resize(u16, u16),
}

pub fn encode_modifiers(mods: KeyModifiers) -> u8 {
    let mut out = 0u8;
    if mods.contains(KeyModifiers::SHIFT) {
        out |= MOD_SHIFT;
    }
    if mods.contains(KeyModifiers::CONTROL) {
        out |= MOD_CTRL;
    }
    if mods.contains(KeyModifiers::ALT) {
        out |= MOD_ALT;
    }
    if mods.contains(KeyModifiers::SUPER) {
        out |= MOD_SUPER;
    }
    out
}

pub(crate) fn key_code_name(code: KeyCode) -> Option<String> {
    Some(match code {
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "Enter".to_string(),
        KeyCode::Esc => "Esc".to_string(),
        KeyCode::Backspace => "Backspace".to_string(),
        KeyCode::Tab => "Tab".to_string(),
        KeyCode::BackTab => "BackTab".to_string(),
        KeyCode::Up => "Up".to_string(),
        KeyCode::Down => "Down".to_string(),
        KeyCode::Left => "Left".to_string(),
        KeyCode::Right => "Right".to_string(),
        KeyCode::Home => "Home".to_string(),
        KeyCode::End => "End".to_string(),
        KeyCode::PageUp => "PageUp".to_string(),
        KeyCode::PageDown => "PageDown".to_string(),
        KeyCode::Delete => "Delete".to_string(),
        KeyCode::Insert => "Insert".to_string(),
        KeyCode::F(n) => format!("F{n}"),
        _ => return None,
    })
}

pub(crate) fn mouse_names(mouse: &CtMouseEvent) -> (&'static str, &'static str) {
    let (kind, btn) = match mouse.kind {
        MouseEventKind::Down(b) => ("down", Some(b)),
        MouseEventKind::Up(b) => ("up", Some(b)),
        MouseEventKind::Drag(b) => ("drag", Some(b)),
        MouseEventKind::Moved => ("move", None),
        MouseEventKind::ScrollUp => ("scroll-up", None),
        MouseEventKind::ScrollDown => ("scroll-down", None),
        MouseEventKind::ScrollLeft => ("scroll-left", None),
        MouseEventKind::ScrollRight => ("scroll-right", None),
    };
    let button = match btn {
        Some(MouseButton::Left) => "left",
        Some(MouseButton::Right) => "right",
        Some(MouseButton::Middle) => "middle",
        None => "none",
    };
    (kind, button)
}

pub fn to_sdk_key(key: &CtKeyEvent) -> Option<SdkKeyEvent> {
    Some(SdkKeyEvent {
        code: key_code_name(key.code)?,
        modifiers: encode_modifiers(key.modifiers),
    })
}

pub fn to_sdk_mouse(mouse: &CtMouseEvent, rel_x: u16, rel_y: u16) -> Option<SdkMouseEvent> {
    if matches!(
        mouse.kind,
        MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight
    ) {
        return None;
    }
    let (kind, button) = mouse_names(mouse);
    Some(SdkMouseEvent {
        kind: kind.to_string(),
        button: button.to_string(),
        x: rel_x,
        y: rel_y,
        modifiers: encode_modifiers(mouse.modifiers),
        target: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_crossterm_key_and_mouse_to_sdk_protocol() {
        let ct_key = CtKeyEvent::new(
            KeyCode::Char('a'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        );
        let sdk = to_sdk_key(&ct_key).unwrap();
        assert_eq!(sdk.code, "a");
        assert_eq!(sdk.modifiers, MOD_CTRL | MOD_SHIFT);

        let ct_mouse = CtMouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 25,
            row: 12,
            modifiers: KeyModifiers::ALT,
        };
        let sdk_mouse = to_sdk_mouse(&ct_mouse, 5, 2).unwrap();
        assert_eq!(sdk_mouse.kind, "down");
        assert_eq!(sdk_mouse.button, "left");
        assert_eq!((sdk_mouse.x, sdk_mouse.y), (5, 2));
        assert_eq!(sdk_mouse.modifiers, MOD_ALT);
    }
}
