use crate::app::App;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// The full-screen page the app is on; the chat layout is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppMode {
    Chat,
    AgentPicker,
    NarratorPicker,
    RewindPicker { fork: bool },
    Disconnected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Disconnected,
    AgentPicker,
    NarratorPicker,
    RewindPicker,
    ModelSelector,
    /// A question the run waits on, answered in the composer's place: the
    /// answer is the higher-priority input.
    Ask,
    Editor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Continue,
    Quit,

    Submit,

    OpenAgentPicker,

    PickerSelect,

    NarratorSelect,

    ToggleSessionPicker,

    PickerDeleteConfirm,

    /// The picker's name form is done: create the agent it names.
    PickerCreateAgent,

    ScrollUp,
    ScrollDown,

    /// Scroll the chat list by whole lines: positive is up.
    ScrollLines(i32),

    ToggleThinking,

    /// Fold or unfold every tool card in the chat.
    ToggleTools,

    RewindSelect,

    LeavePicker(AppMode),

    ModelSelect,

    /// Send the ask panel's answers for the question it holds.
    SubmitAnswer,

    Interrupt,

    /// Take the newest of the inbox back into the composer.
    TakeBack,

    /// Reconnect to `url` (after ensuring the local daemon), optionally
    /// signing in with `secret`.
    Reconnect {
        url: String,
        secret: Option<String>,
    },

    /// Arm the legacy Esc-prefix merge: the next key may carry Alt.
    ArmEsc,

    /// A failure the component could not handle itself.
    Failed(String),
}

pub fn focus_of(app: &App) -> Focus {
    if app.mode == AppMode::Disconnected {
        return Focus::Disconnected;
    }
    if app.mode == AppMode::AgentPicker {
        return Focus::AgentPicker;
    }
    if app.mode == AppMode::NarratorPicker {
        return Focus::NarratorPicker;
    }
    if matches!(app.mode, AppMode::RewindPicker { .. }) {
        return Focus::RewindPicker;
    }
    if app.model_selector.is_open() {
        return Focus::ModelSelector;
    }
    // The model selector is a passing overlay; a waiting question is the
    // input itself, so it takes the editor's place rather than sitting over
    // it.
    if app.ask.is_open() {
        return Focus::Ask;
    }
    Focus::Editor
}

pub fn route(app: &mut App, key: KeyEvent) -> Outcome {
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::SHIFT)
        && key.code == KeyCode::Char('c')
    {
        return Outcome::Quit;
    }
    match focus_of(app) {
        Focus::Disconnected => app.disconnected.handle_key(key),
        Focus::AgentPicker => app.picker.handle_key(key),
        Focus::NarratorPicker => app.narrator_picker.handle_key(key),
        Focus::RewindPicker => app.rewind_picker.handle_key(key),
        Focus::ModelSelector => app.model_selector.handle_key(key),
        Focus::Ask => app.ask.handle_key(key),
        // Up on an empty composer takes back what is queued, before it
        // scrolls or recalls what was sent.
        Focus::Editor
            if key.code == KeyCode::Up
                && key.modifiers.is_empty()
                && app.composer.core.input.is_empty()
                && !app.chat.history().inbox().is_empty() =>
        {
            Outcome::TakeBack
        }
        // Bare arrows hand the chat the scrolling, always. A wheel that
        // arrives as mouse events is already routed to the chat, but a
        // wheel some terminals translate into bare arrows is not
        // distinguishable from pressed arrow keys, so the composer keeps
        // none of the bare arrows either. Why: the composer never
        // depends on the mouse — every scroll lands on the chat. A
        // multi-line draft moves its cursor with Ctrl+P / Ctrl+N (see
        // composer). An open slash menu keeps them for picking a
        // command, a recalled draft for walking history.
        Focus::Editor
            if key.modifiers.is_empty()
                && matches!(key.code, KeyCode::Up | KeyCode::Down)
                && app.chat.scrollable()
                && !app.composer.slash_menu_open()
                && !app.composer.matches_recalled() =>
        {
            match key.code {
                KeyCode::Up => Outcome::ScrollLines(1),
                _ => Outcome::ScrollLines(-1),
            }
        }
        Focus::Editor => {
            let busy = app.is_agent_busy();
            app.composer.handle_key(key, busy)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_app;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[tokio::test]
    async fn focus_priority_fullscreen_then_overlays_then_editor() {
        let mut app = test_app();
        assert_eq!(focus_of(&app), Focus::Editor);
        app.model_selector.open(Vec::new(), None);
        assert_eq!(focus_of(&app), Focus::ModelSelector);
        app.model_selector.close();
        app.mode = AppMode::RewindPicker { fork: false };
        assert_eq!(
            focus_of(&app),
            Focus::RewindPicker,
            "fullscreen mode wins over overlays"
        );
        app.mode = AppMode::AgentPicker;
        assert_eq!(focus_of(&app), Focus::AgentPicker);
        app.mode = AppMode::NarratorPicker;
        assert_eq!(focus_of(&app), Focus::NarratorPicker);
    }

    fn ctrl_c() -> KeyEvent {
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
    }

    /// An app whose chat holds more lines than its viewport shows.
    fn scrollable_app() -> App {
        use crate::chat::history_list::fixtures;
        use ride_daemon::prompts::History;

        let mut app = test_app();
        let mut history = History::default();
        history.absorb(
            vec![
                fixtures::user(1, "first message"),
                fixtures::user(2, "second message"),
                fixtures::user(3, "third message"),
            ],
            Default::default(),
        );
        let (_, rx) = tokio::sync::watch::channel(history);
        app.chat = crate::chat::Chat::new(rx);
        app.chat.set_viewport(2, 80);
        app.chat.rebuild_buffer();
        assert!(app.chat.scrollable());
        app
    }

    fn bare(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[tokio::test]
    async fn bare_arrows_scroll_a_scrollable_chat_on_empty_input() {
        let mut app = scrollable_app();
        assert_eq!(route(&mut app, bare(KeyCode::Up)), Outcome::ScrollLines(1));
        assert_eq!(
            route(&mut app, bare(KeyCode::Down)),
            Outcome::ScrollLines(-1)
        );
    }

    /// A wheel some terminals translate into bare arrows must keep the
    /// chat scrolling while a single-line draft stands.
    #[tokio::test]
    async fn a_standing_single_line_draft_scrolls_a_scrollable_chat() {
        let mut app = scrollable_app();
        app.composer.core.input = "draft".into();
        app.composer.core.cursor = 5;
        assert_eq!(route(&mut app, bare(KeyCode::Up)), Outcome::ScrollLines(1));
        assert_eq!(
            route(&mut app, bare(KeyCode::Down)),
            Outcome::ScrollLines(-1)
        );
    }

    #[tokio::test]
    async fn an_arrow_at_the_drafts_far_edge_scrolls_the_chat() {
        let mut app = scrollable_app();
        app.composer.core.input = "one\ntwo\nthree".into();
        app.composer.core.cursor = 13; // the draft's end: its last row
        assert_eq!(
            route(&mut app, bare(KeyCode::Down)),
            Outcome::ScrollLines(-1)
        );
    }

    /// A wheel some terminals translate into bare arrows is not
    /// distinguishable from pressed arrow keys, so even a multi-line
    /// draft's middle hands the arrows to the chat; the cursor moves
    /// with Ctrl+P / Ctrl+N instead.
    #[tokio::test]
    async fn a_multiline_drafts_middle_scrolls_the_chat_too() {
        let mut app = scrollable_app();
        app.composer.core.input = "one\ntwo\nthree".into();
        app.composer.core.cursor = 7; // end of the middle row
        assert_eq!(route(&mut app, bare(KeyCode::Up)), Outcome::ScrollLines(1));
        assert_eq!(
            route(&mut app, bare(KeyCode::Down)),
            Outcome::ScrollLines(-1)
        );
    }

    #[tokio::test]
    async fn alt_arrows_still_reach_the_composer_for_recall() {
        let mut app = scrollable_app();
        let alt_up = KeyEvent::new(KeyCode::Up, KeyModifiers::ALT);
        let alt_down = KeyEvent::new(KeyCode::Down, KeyModifiers::ALT);
        assert_eq!(route(&mut app, alt_up), Outcome::Continue);
        assert_eq!(route(&mut app, alt_down), Outcome::Continue);
    }

    #[tokio::test]
    async fn arrows_stay_with_the_editor_when_nothing_can_scroll() {
        let mut app = test_app();
        assert!(!app.chat.scrollable());
        assert_eq!(route(&mut app, bare(KeyCode::Up)), Outcome::Continue);
        assert_eq!(route(&mut app, bare(KeyCode::Down)), Outcome::Continue);
    }

    #[tokio::test]
    async fn ctrl_c_quits_globally() {
        for mode in [
            AppMode::Chat,
            AppMode::AgentPicker,
            AppMode::NarratorPicker,
            AppMode::RewindPicker { fork: false },
            AppMode::RewindPicker { fork: true },
        ] {
            let mut app = test_app();
            app.mode = mode;
            assert_eq!(
                route(&mut app, ctrl_c()),
                Outcome::Quit,
                "Ctrl+C must quit from any focus ({mode:?})"
            );
        }
    }
}
