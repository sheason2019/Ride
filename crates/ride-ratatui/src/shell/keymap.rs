//! Two-tier keymap: L0 host-reserved shortcuts (never preempted) and
//! L1 non-capturing convenience shortcuts.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum L0Action {
    Quit,
    ToggleCentralScreen,
    CloseActiveTab,
    NextRoute,
    PrevRoute,
    SelectRouteIndex(usize),
    Escape,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum L1HostShortcut {
    ReloadFaulted,
    CloseActiveTab,
    ToggleSplitFocus,
    NextTab,
    PrevTab,
}

/// Evaluates L0 host-reserved keybindings. These always preempt modules even
/// when `capturing_text_input` is true.
pub fn match_l0(key: &KeyEvent) -> Option<L0Action> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let super_key = key.modifiers.contains(KeyModifiers::SUPER);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);

    match key.code {
        KeyCode::Char('c' | 'C') if ctrl => Some(L0Action::Quit),
        KeyCode::Char('d' | 'D') if ctrl => Some(L0Action::ToggleCentralScreen),
        KeyCode::Char('w' | 'W') if alt || super_key => Some(L0Action::CloseActiveTab),
        KeyCode::Tab if ctrl && shift => Some(L0Action::PrevRoute),
        KeyCode::BackTab | KeyCode::PageUp if ctrl => Some(L0Action::PrevRoute),
        KeyCode::Tab | KeyCode::PageDown if ctrl => Some(L0Action::NextRoute),
        KeyCode::Right if alt => Some(L0Action::NextRoute),
        KeyCode::Left if alt => Some(L0Action::PrevRoute),
        KeyCode::Char('0') if alt => Some(L0Action::ToggleCentralScreen),
        KeyCode::Char(c @ '1'..='9') if alt => {
            Some(L0Action::SelectRouteIndex((c as usize) - ('1' as usize)))
        }
        KeyCode::Esc => Some(L0Action::Escape),
        _ => None,
    }
}

/// Evaluates L1 host shortcuts when no modal/overlay is consuming input and
/// the active module is NOT capturing text input (or is faulted/busy).
pub fn match_l1_shortcut(
    key: &KeyEvent,
    capturing_text_input: bool,
    active_faulted: bool,
    active_busy: bool,
    split_active: bool,
    has_modal: bool,
) -> Option<L1HostShortcut> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if active_faulted && key.modifiers.is_empty() && matches!(key.code, KeyCode::Char('r' | 'R')) {
        return Some(L1HostShortcut::ReloadFaulted);
    }
    if ctrl
        && matches!(key.code, KeyCode::Char('w' | 'W'))
        && (!capturing_text_input || active_faulted || active_busy)
    {
        return Some(L1HostShortcut::CloseActiveTab);
    }
    if capturing_text_input {
        return None;
    }
    if split_active && key.code == KeyCode::Tab && key.modifiers.is_empty() {
        return Some(L1HostShortcut::ToggleSplitFocus);
    }
    if !has_modal && key.modifiers.is_empty() {
        match key.code {
            KeyCode::Char(']') => return Some(L1HostShortcut::NextTab),
            KeyCode::Char('[') => return Some(L1HostShortcut::PrevTab),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l0_preempts_text_capture_while_l1_shortcuts_respect_focus_guard() {
        let ctrl_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
        assert_eq!(match_l0(&ctrl_d), Some(L0Action::ToggleCentralScreen));

        let alt_w = KeyEvent::new(KeyCode::Char('w'), KeyModifiers::ALT);
        assert_eq!(match_l0(&alt_w), Some(L0Action::CloseActiveTab));

        let alt_0 = KeyEvent::new(KeyCode::Char('0'), KeyModifiers::ALT);
        assert_eq!(match_l0(&alt_0), Some(L0Action::ToggleCentralScreen));

        let ctrl_pgdn = KeyEvent::new(KeyCode::PageDown, KeyModifiers::CONTROL);
        assert_eq!(match_l0(&ctrl_pgdn), Some(L0Action::NextRoute));

        let ctrl_pgup = KeyEvent::new(KeyCode::PageUp, KeyModifiers::CONTROL);
        assert_eq!(match_l0(&ctrl_pgup), Some(L0Action::PrevRoute));

        let ctrl_w = KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert_eq!(
            match_l1_shortcut(&ctrl_w, true, false, false, false, false),
            None
        );
        assert_eq!(
            match_l1_shortcut(&ctrl_w, true, false, true, false, false),
            Some(L1HostShortcut::CloseActiveTab)
        );
        assert_eq!(
            match_l1_shortcut(&ctrl_w, true, true, false, false, false),
            Some(L1HostShortcut::CloseActiveTab)
        );

        let bracket = KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE);
        assert_eq!(
            match_l1_shortcut(&bracket, true, false, false, false, false),
            None
        );
        assert_eq!(
            match_l1_shortcut(&bracket, false, false, false, false, false),
            Some(L1HostShortcut::NextTab)
        );
    }
}
