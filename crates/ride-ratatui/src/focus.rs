use crate::app::App;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// The full-screen page the app is on; the chat layout is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppMode {
    Chat,
    AgentPicker,
    BundleManager,
    Disconnected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Disconnected,
    BundleManager,
    AgentPicker,
    ModelSelector,
    SubAgents,
    Editor,
}

/// What the bundle manager is asked to do, as the key that asked it. The
/// component names the operation; `bundle_manager::actions` does the I/O.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleAction {
    Refresh,
    InstallPath { path: String },
    Upgrade(String),
    Enable { name: String, approve: Vec<String> },
    Disable(String),
    Remove { name: String, purge: bool },
}

/// What the sub-agent panel is asked for, as the key that asked it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelAction {
    /// A `Down` on the composer's last row: the panel takes the arrows.
    Focus,
    /// A row's own conversation, the way a screen opens a sub-agent.
    Open(String),
    /// Stop a row that is running.
    Interrupt(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Continue,
    Quit,

    Submit,

    OpenAgentPicker,

    PickerSelect,

    PickerDeleteConfirm,

    /// The picker's name form is done: create the agent it names.
    PickerCreateAgent,

    ScrollUp,
    ScrollDown,

    LeavePicker(AppMode),

    ModelSelect,

    Interrupt,

    /// Take the newest of the inbox back into the composer.
    TakeBack,

    /// The sub-agent panel's own, carrying what it asked for.
    EnterSubAgents(PanelAction),

    /// Reconnect to `url` (after ensuring the local daemon), optionally
    /// signing in with `secret`.
    Reconnect {
        url: String,
        secret: Option<String>,
    },

    /// The bundle manager's own, carrying what it asked for.
    Bundle(BundleAction),

    /// Arm the legacy Esc-prefix merge: the next key may carry Alt.
    ArmEsc,

    /// A failure the component could not handle itself.
    Failed(String),
}

pub fn focus_of(app: &App) -> Focus {
    if app.mode == AppMode::Disconnected {
        return Focus::Disconnected;
    }
    if app.mode == AppMode::BundleManager {
        return Focus::BundleManager;
    }
    if app.mode == AppMode::AgentPicker {
        return Focus::AgentPicker;
    }
    if app.model_selector.is_open() {
        return Focus::ModelSelector;
    }
    if app.panel.is_focused() {
        return Focus::SubAgents;
    }
    Focus::Editor
}

/// The one key that quits from anywhere. `Ctrl+Shift+C` is a copy in the
/// terminals that send it, so SHIFT disqualifies; the letter is matched
/// case-insensitively because a terminal speaking the Kitty keyboard
/// protocol reports `C` with Caps Lock on and no SHIFT modifier.
pub fn is_ctrl_c(key: KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::SHIFT)
        && matches!(key.code, KeyCode::Char(c) if c.eq_ignore_ascii_case(&'c'))
}

pub fn route(app: &mut App, key: KeyEvent) -> Outcome {
    if is_ctrl_c(key) {
        return Outcome::Quit;
    }
    match focus_of(app) {
        Focus::Disconnected => app.disconnected.handle_key(key),
        Focus::BundleManager => app.bundles.handle_key(key),
        Focus::AgentPicker => app.picker.handle_key(key),
        Focus::ModelSelector => app.model_selector.handle_key(key),
        // Up on an empty composer takes back what is queued, before it
        // scrolls or recalls what was sent.
        Focus::Editor
            if key.code == KeyCode::Up
                && key.modifiers.is_empty()
                && app.composer.core.input.is_empty()
                && !app
                    .chat
                    .conversation()
                    .as_ref()
                    .map(|snapshot| snapshot.inbox.as_slice())
                    .unwrap_or_default()
                    .is_empty() =>
        {
            Outcome::TakeBack
        }
        // Down on a composer holding nothing is the panel's: with no draft to
        // walk there is no row for the arrow to cross first, so a bare Down
        // goes straight into the panel rather than dying on a single line.
        // Alt+Down and Ctrl+N stay the recallers for anyone who wants them.
        Focus::Editor
            if key.code == KeyCode::Down
                && key.modifiers.is_empty()
                && app.panel.takes_down(&app.composer) =>
        {
            Outcome::EnterSubAgents(PanelAction::Focus)
        }
        Focus::SubAgents => app.panel.handle_key(key),
        // Otherwise the arrows are the composer's: Up and Down walk the
        // draft's rows or recall history, and the chat never takes them — it
        // scrolls on PageUp / PageDown and on the wheel, which arrives as
        // mouse events rather than as keys. The one exception is the guard
        // above, and it is an empty composer that makes it.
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
    use crate::chat::history_list::fixtures;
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
        app.mode = AppMode::BundleManager;
        assert_eq!(focus_of(&app), Focus::BundleManager);
        app.mode = AppMode::Disconnected;
        assert_eq!(focus_of(&app), Focus::Disconnected);
    }

    fn ctrl_c() -> KeyEvent {
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
    }

    /// An app whose chat holds more lines than its viewport shows.
    fn scrollable_app() -> App {
        let mut app = test_app();
        let (screen, chat) = fixtures::Screen::chat();
        app.chat = chat;
        screen.show(&[
            fixtures::user(1, "first message"),
            fixtures::user(2, "second message"),
            fixtures::user(3, "third message"),
        ]);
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

    fn panel_app(sub: &str) -> App {
        let mut app = test_app();
        let mut row = crate::agent_picker::agent_row::fixtures::agent(sub, "answering");
        row.parent_id = Some("a1".into());
        app.sync_sub_agents(&[row]);
        app
    }

    /// Two sent messages behind the draft, with the older one recalled: a
    /// bare Down would step to the newer one if the composer still had it.
    fn app_recalled_older(app: &mut App) {
        app.composer.push_history("older");
        app.composer.push_history("newer");
        app.composer.core.set_text(String::new());
        app.composer.recall_prev();
        app.composer.recall_prev();
        assert_eq!(app.composer.core.input, "older");
    }

    /// Down on an empty composer hands the arrows to the panel, and there it
    /// must not also be read as history: the recall never steps the editor.
    #[tokio::test]
    async fn down_on_an_empty_composer_enters_the_panel_and_does_not_recall() {
        let mut app = panel_app("s1");
        app.composer.push_history("older");
        app.composer.push_history("newer");
        app.composer.reset_history_nav();
        assert!(app.composer.core.input.is_empty());
        assert_eq!(
            route(&mut app, bare(KeyCode::Down)),
            Outcome::EnterSubAgents(PanelAction::Focus)
        );
        assert_eq!(
            app.composer.core.input, "",
            "the panel took the key, not recall"
        );
    }

    /// A draft holds Down: the panel is for the empty composer, so the arrow
    /// keeps walking the draft's own rows instead of jumping away from them.
    #[tokio::test]
    async fn a_draft_keeps_down_off_the_panel() {
        let mut app = panel_app("s1");
        app.composer.core.set_text("draft".into());
        app.composer.core.cursor = 0;
        assert_eq!(route(&mut app, bare(KeyCode::Down)), Outcome::Continue);
        assert_eq!(focus_of(&app), Focus::Editor, "the panel was not entered");
        assert_eq!(app.composer.core.input, "draft", "the draft stands");
    }

    /// Above the last row the arrow still walks the draft: the panel only
    /// takes the key with no draft at all.
    #[tokio::test]
    async fn down_above_the_last_row_still_walks_the_draft() {
        let mut app = panel_app("s1");
        app.composer.core.set_text("one\ntwo".into());
        app.composer.core.cursor = 3;
        assert_eq!(route(&mut app, bare(KeyCode::Down)), Outcome::Continue);
        assert_eq!(app.composer.core.cursor, 7, "the cursor moved down a row");
    }

    /// With no row to go to, every key stays the composer's — history replay
    /// included, down to stepping back to the newer line.
    #[tokio::test]
    async fn an_empty_panel_leaves_the_arrows_alone() {
        let mut app = test_app();
        app_recalled_older(&mut app);
        assert_eq!(route(&mut app, bare(KeyCode::Down)), Outcome::Continue);
        assert_eq!(
            app.composer.core.input, "newer",
            "recall still reaches the arrow"
        );
    }

    #[tokio::test]
    async fn the_panel_holds_the_arrows_until_esc() {
        let mut app = panel_app("s1");
        assert_eq!(
            route(&mut app, bare(KeyCode::Down)),
            Outcome::EnterSubAgents(PanelAction::Focus)
        );
        app.panel_act(PanelAction::Focus, &crate::bus::BusHandle::for_test());
        assert_eq!(focus_of(&app), Focus::SubAgents);
        assert_eq!(route(&mut app, bare(KeyCode::Esc)), Outcome::Continue);
        assert_eq!(focus_of(&app), Focus::Editor, "Esc gives the arrows back");
    }

    /// Up on the panel's own first row is the way back out: the mirror of the
    /// edge that let Down hand the arrows over, so a panel entered by accident
    /// is never a room without a door.
    #[tokio::test]
    async fn up_on_the_first_row_gives_the_arrows_back_to_the_composer() {
        let mut app = panel_app("s1");
        app.panel_act(PanelAction::Focus, &crate::bus::BusHandle::for_test());
        assert_eq!(focus_of(&app), Focus::SubAgents);
        assert_eq!(route(&mut app, bare(KeyCode::Up)), Outcome::Continue);
        assert_eq!(focus_of(&app), Focus::Editor, "Up at the top leaves");
    }

    /// Below the first row Up still walks the panel's rows, and the composer
    /// stays out of it.
    #[tokio::test]
    async fn up_below_the_first_row_walks_the_panels_rows() {
        let mut app = test_app();
        let rows: Vec<crate::engine::view::AgentView> = (0..2)
            .map(|i| {
                let mut row =
                    crate::agent_picker::agent_row::fixtures::agent(&format!("s{i}"), "answering");
                row.parent_id = Some("a1".into());
                row
            })
            .collect();
        app.sync_sub_agents(&rows);
        app.panel_act(PanelAction::Focus, &crate::bus::BusHandle::for_test());
        assert_eq!(
            route(&mut app, bare(KeyCode::Down)),
            Outcome::Continue,
            "Down steps onto the second row"
        );
        assert_eq!(route(&mut app, bare(KeyCode::Up)), Outcome::Continue);
        assert_eq!(focus_of(&app), Focus::SubAgents, "still on the first row");
        assert_eq!(route(&mut app, bare(KeyCode::Up)), Outcome::Continue);
        assert_eq!(focus_of(&app), Focus::Editor, "the second Up is the door");
    }

    /// Enter on a row opens that conversation, the way a screen opens one.
    #[tokio::test]
    async fn enter_on_a_row_asks_for_its_conversation() {
        let mut app = panel_app("s1");
        app.panel.focus();
        assert_eq!(
            route(&mut app, bare(KeyCode::Enter)),
            Outcome::EnterSubAgents(PanelAction::Open("s1".into()))
        );
    }

    /// `x` stops a running row, and says nothing about a quiet one.
    #[tokio::test]
    async fn x_stops_a_running_row_only() {
        let mut app = panel_app("s1");
        app.panel.focus();
        assert_eq!(
            route(&mut app, bare(KeyCode::Char('x'))),
            Outcome::EnterSubAgents(PanelAction::Interrupt("s1".into()))
        );

        let mut quiet = test_app();
        let mut row = crate::agent_picker::agent_row::fixtures::agent("s1", "idle");
        row.parent_id = Some("a1".into());
        quiet.sync_sub_agents(&[row]);
        quiet.panel.focus();
        assert_eq!(
            route(&mut quiet, bare(KeyCode::Char('x'))),
            Outcome::Continue
        );
    }

    #[tokio::test]
    async fn ctrl_c_quits_globally() {
        for mode in [
            AppMode::Chat,
            AppMode::AgentPicker,
            AppMode::BundleManager,
            AppMode::Disconnected,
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

    /// Caps Lock makes a Kitty-speaking terminal report `C` with CONTROL and
    /// no SHIFT: the quit must still fire.
    #[tokio::test]
    async fn capital_c_with_control_quits() {
        let mut app = test_app();
        let caps_ctrl_c = KeyEvent::new(KeyCode::Char('C'), KeyModifiers::CONTROL);
        assert!(is_ctrl_c(caps_ctrl_c));
        assert_eq!(route(&mut app, caps_ctrl_c), Outcome::Quit);
    }

    /// `Ctrl+Shift+C` is a copy, not a quit.
    #[tokio::test]
    async fn ctrl_shift_c_does_not_quit() {
        let mut app = test_app();
        let ctrl_shift_c = KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        );
        assert!(!is_ctrl_c(ctrl_shift_c));
        assert_ne!(route(&mut app, ctrl_shift_c), Outcome::Quit);
    }
    /// ↑ on an empty editor with something waiting in the inbox takes it
    /// back; it must not fall through to history recall.
    #[tokio::test]
    async fn up_takes_back_a_waiting_message() {
        let mut app = test_app();
        use crate::engine::view::{
            ChatPart, ContentPart, MessageDraft, PromptRole, PromptStatus, PromptView,
        };

        let id = uuid::Uuid::from_u128(1).to_string();
        let row = PromptView {
            id,
            role: PromptRole::User,
            status: PromptStatus::Complete,
            sender: None,
            images: Vec::new(),
            parts: vec![ChatPart::Content(ContentPart {
                text: "sent".into(),
                image_sizes: Vec::new(),
            })],
        };
        let (screen, chat) = fixtures::Screen::chat();
        app.chat = chat;
        screen.tell(fixtures::Held::holding(
            fixtures::snapshot_of(
                1,
                None,
                vec![MessageDraft {
                    text: "waiting".into(),
                    media: Vec::new(),
                    display_text: "waiting".into(),
                }],
            ),
            vec![row],
        ));

        assert_eq!(app.chat.inbox().len(), 1, "the copy holds the entry");
        assert_eq!(route(&mut app, bare(KeyCode::Up)), Outcome::TakeBack);
    }
}
