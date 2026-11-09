use crate::app::App;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// The full-screen page the app is on; the chat layout is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppMode {
    Chat,
    AgentPicker,
    NarratorPicker,
    Disconnected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Disconnected,
    AgentPicker,
    NarratorPicker,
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
        Focus::ModelSelector => app.model_selector.handle_key(key),
        Focus::Ask => app.ask.handle_key(key),
        // Up on an empty composer takes back what is queued, before it
        // scrolls or recalls what was sent.
        Focus::Editor
            if key.code == KeyCode::Up
                && key.modifiers.is_empty()
                && app.composer.core.input.is_empty()
                && !app
                    .chat
                    .replica()
                    .as_ref()
                    .map(|r| r.inbox())
                    .unwrap_or_default()
                    .is_empty() =>
        {
            Outcome::TakeBack
        }
        // The arrows are the composer's, always: Up and Down walk the
        // draft's rows or recall history, and the chat never takes them —
        // it scrolls on PageUp / PageDown and on the wheel, which arrives
        // as mouse events rather than as keys.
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

        let mut app = test_app();
        let history = ride_daemon::prompts::history_of(&[
            fixtures::user(1, "first message"),
            fixtures::user(2, "second message"),
            fixtures::user(3, "third message"),
        ]);
        let (_, rx) = tokio::sync::watch::channel(Some(history));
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
    async fn bare_arrows_belong_to_the_editor_even_on_empty_input() {
        // The chat never takes the arrows — not even with nothing typed.
        let mut app = scrollable_app();
        assert_eq!(route(&mut app, bare(KeyCode::Up)), Outcome::Continue);
        assert_eq!(route(&mut app, bare(KeyCode::Down)), Outcome::Continue);
    }

    /// A standing draft keeps its arrows: they walk the draft's rows, not
    /// the chat. The chat keeps PageUp / PageDown and the wheel.
    #[tokio::test]
    async fn a_standing_draft_keeps_the_bare_arrows() {
        let mut app = scrollable_app();
        app.composer.core.input = "draft".into();
        app.composer.core.cursor = 5;
        assert_eq!(route(&mut app, bare(KeyCode::Up)), Outcome::Continue);
        assert_eq!(route(&mut app, bare(KeyCode::Down)), Outcome::Continue);
    }

    #[tokio::test]
    async fn a_multiline_draft_walks_its_rows_with_the_arrows() {
        let mut app = scrollable_app();
        app.composer.core.input = "one\ntwo\nthree".into();
        app.composer.core.cursor = 13; // the draft's end: its last row
        assert_eq!(route(&mut app, bare(KeyCode::Up)), Outcome::Continue);
        assert_eq!(route(&mut app, bare(KeyCode::Down)), Outcome::Continue);
        // And the cursor really moved: Up from the last row lands on the
        // end of the row above it.
        assert_eq!(app.composer.core.cursor, 11);
    }

    /// A scrollable chat is still reachable from a draft: PageUp / PageDown
    /// are its own, whatever the composer holds.
    #[tokio::test]
    async fn page_keys_scroll_the_chat_while_a_draft_stands() {
        let mut app = scrollable_app();
        app.composer.core.input = "one\ntwo\nthree".into();
        assert_eq!(route(&mut app, bare(KeyCode::PageUp)), Outcome::ScrollUp);
        assert_eq!(
            route(&mut app, bare(KeyCode::PageDown)),
            Outcome::ScrollDown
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
        for mode in [AppMode::Chat, AppMode::AgentPicker, AppMode::NarratorPicker] {
            let mut app = test_app();
            app.mode = mode;
            assert_eq!(
                route(&mut app, ctrl_c()),
                Outcome::Quit,
                "Ctrl+C must quit from any focus ({mode:?})"
            );
        }
    }
    /// ↑ on an empty editor with something waiting in the inbox takes it
    /// back; it must not fall through to history recall.
    #[tokio::test]
    async fn up_takes_back_a_waiting_message() {
        use crate::chat::history_list::fixtures;

        let mut app = test_app();
        let replica = ride_daemon::prompts::history_of(&[fixtures::user(1, "sent")]);
        let view = replica.view().clone();
        view.inbox_append(&ride_runtime::InboxEntry {
            id: uuid::Uuid::from_u128(9),
            role: ride_ai::Role::User,
            control: None,
            content: vec![ride_ai::ContentBlock::Text {
                text: "waiting".into(),
            }],
            sent_at: chrono::Utc::now(),
            taken: None,
        })
        .expect("the inbox takes the entry");
        let (_, rx) = tokio::sync::watch::channel(Some(replica));
        app.chat = crate::chat::Chat::new(rx);

        assert_eq!(app.chat.inbox().len(), 1, "the copy holds the entry");
        assert_eq!(route(&mut app, bare(KeyCode::Up)), Outcome::TakeBack);
    }
}
