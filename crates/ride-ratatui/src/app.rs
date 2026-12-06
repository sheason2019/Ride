use crate::composer::{first_slash_arg, is_slash_line};
use crate::engine::ClientError;
use crate::engine::DaemonClient;
use crate::engine::view::{AgentView, ModelView, SlashCommand};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use futures::StreamExt;
use ride_kernel::{Daemon, is_loopback};
use std::io::Write;
use std::time::Duration;

use super::bus::{
    ActionResult, BusHandle, ClientBus, ClientEvent, InputEvent, ReconnectOutcome, read_rows_of,
};
use super::focus::{self, AppMode};
use super::model_selector::ModelSelector;
use super::terminal::{
    SessionTerminal, ShutdownSignal, WriterGate, draw_splash, enter_terminal, leave_terminal,
};
use super::ui;
use crate::agent_picker::AgentPicker;
use crate::bundle_manager::BundleManager;
use crate::chat::Chat;
use crate::chat::help_card::HelpCard;
use crate::composer::Composer;
use crate::disconnected::Disconnected;
use crate::session::SessionInfo;
use crate::sub_agent_panel::SubAgentPanel;

/// How long a submit keeps the composer's height when nothing confirms
/// it: the echo, a listing change, or this beat, whichever comes first.
/// The beat only exists so a lost echo cannot hold the layout forever.
const EDITOR_HOLD_BEAT: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, Default)]
pub struct Layout {
    pub msg_view_width: usize,
}

pub struct App {
    pub client: DaemonClient,
    pub session: Option<SessionInfo>,
    pub pending_model: Option<String>,

    /// Sends this client is still waiting on the daemon to take. The
    /// listing says busy only once the daemon reports the run back, a
    /// round trip later; this count closes that gap — and covers a first
    /// send from scratch, whose agent does not exist to be listed yet.
    in_flight: usize,

    /// The composer height a submit keeps, with when it lets go. Clearing
    /// the editor collapses it the frame the message leaves, and the echo
    /// lands a moment later: holding the height until the echo, a listing
    /// change, or the beat ends makes both land as one move, not two.
    held_editor: Option<(u16, std::time::Instant)>,

    /// The last size `update_layout` saw, so a submit can freeze the
    /// height the composer stands at.
    term_size: ratatui::layout::Size,

    pub pending_esc: bool,

    pub kitty_keyboard: bool,

    pub chat: Chat,
    pub last_error: Option<String>,

    pub cwd_display: String,

    pub git_branch: Option<String>,

    pub layout: Layout,

    pub composer: Composer,

    pub mode: AppMode,

    pub picker: AgentPicker,
    pub panel: SubAgentPanel,

    pub model_selector: ModelSelector,

    pub disconnected: Disconnected,

    pub bundles: BundleManager,

    /// Set when `client` is replaced so the terminal loop re-subscribes its
    /// watch receivers.
    rebind_streams: bool,
}

impl App {
    fn new(client: DaemonClient, agent: Option<AgentView>) -> Self {
        let local = is_loopback(client.url());
        let pending_model = agent.as_ref().and_then(|a| a.model.clone());
        let chat = Chat::new(client.conversation(), read_rows_of(&client));
        let mut app = Self {
            chat,
            client,
            session: agent.map(SessionInfo),
            pending_model,
            in_flight: 0,
            held_editor: None,
            term_size: ratatui::layout::Size::new(0, 0),
            pending_esc: false,
            kitty_keyboard: false,
            last_error: None,
            cwd_display: if local { cwd_display() } else { String::new() },
            git_branch: if local { git_branch() } else { None },
            layout: Layout::default(),
            composer: Composer::default(),
            mode: AppMode::Chat,
            picker: AgentPicker::default(),
            panel: SubAgentPanel::default(),
            model_selector: ModelSelector::default(),
            disconnected: Disconnected::default(),
            bundles: BundleManager::default(),
            rebind_streams: false,
        };
        if app.session.is_none() {
            show_help_card(&mut app);
        }
        crate::bundle_manager::actions::maybe_bootstrap(&mut app);
        app
    }

    /// The model the composer names: the one chosen, else the config's
    /// default as the listing reports it. What a new agent runs on is the
    /// domain's choice when none was made.
    pub fn current_model(&self) -> Option<String> {
        match &self.session {
            Some(session) => session.model().map(str::to_string),
            None => self.pending_model.clone().or_else(|| {
                self.client
                    .models()
                    .borrow()
                    .as_ref()
                    .and_then(|models| default_model(models))
            }),
        }
    }

    pub fn stick_messages_to_bottom(&mut self) {
        self.chat.stick_to_bottom();
    }

    pub fn scroll_messages_by_lines(&mut self, delta: i32) {
        self.chat.scroll_by_lines(delta);
    }

    pub fn page_up(&mut self) {
        self.chat.page_up();
    }

    pub fn page_down(&mut self) {
        self.chat.page_down();
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent) {
        if let MouseEventKind::Down(MouseButton::Left) = mouse.kind {
            let (column, row) = (mouse.column as usize, mouse.row as usize);
            // A header a reader can fold: a thought's, a tool card's, or a
            // sub-agent's progress report.
            if !self.chat.click_thinking(column, row) && !self.chat.click_tool(column, row) {
                self.chat.click_report(column, row);
            }
        }
    }

    fn resolve_legacy_alt_key(&mut self, mut key: KeyEvent) -> Option<KeyEvent> {
        if key
            .modifiers
            .intersects(KeyModifiers::SUPER | KeyModifiers::HYPER)
        {
            self.kitty_keyboard = true;
        }
        if !self.pending_esc {
            return Some(key);
        }
        self.pending_esc = false;
        if key.code == KeyCode::Esc {
            self.composer.clear();
            return None;
        }
        if !self.kitty_keyboard {
            key.modifiers.insert(KeyModifiers::ALT);
        }
        Some(key)
    }

    pub fn set_client_error(&mut self, text: impl std::fmt::Display) {
        self.last_error = Some(text.to_string());
    }

    pub fn leave_agent_picker(&mut self) {
        self.picker.leave();
        self.mode = AppMode::Chat;
    }

    pub fn update_layout(&mut self, size: ratatui::layout::Size) {
        self.term_size = size;
        let queue_h = self.chat.inbox_height(self.term_size.width as usize) + self.panel.height();
        self.layout.msg_view_width = size.width.max(1) as usize;

        let editor_h = if self.model_selector.is_open() {
            self.model_selector.height()
        } else {
            self.composer_height(size.width, size.height, queue_h, std::time::Instant::now())
        };
        let msg_height = size
            .height
            .saturating_sub(editor_h + ui::status_rows() + queue_h)
            .max(1) as usize;
        self.composer.core.text_width = ui::editor_text_width(size.width);
        let editor_view_rows = (editor_h as usize)
            .saturating_sub(self.composer.slash_menu_height() as usize)
            .saturating_sub(2)
            .max(1);
        self.composer.sync_scroll(editor_view_rows);
        self.chat
            .set_viewport(msg_height, self.layout.msg_view_width);
        self.chat.rebuild_buffer();
    }

    /// Whether a run or a send is in flight: what the spinner and the Esc
    /// interrupt go by. The listing's say-so alone lags the submit by a
    /// round trip, so the sends still on their way count too.
    pub fn is_agent_busy(&self) -> bool {
        self.busy_label().is_some() || self.in_flight > 0
    }

    /// What the run is doing: the document's word — the same value the daemon
    /// writes and every screen reads — or, before a copy is open, the
    /// listing's; and the send still on its way, before any frame carries it.
    pub fn busy_label(&self) -> Option<&'static str> {
        self.chat
            .busy_label()
            .or_else(|| {
                self.session
                    .as_ref()
                    .filter(|s| s.busy())
                    .and_then(|s| match s.0.state {
                        crate::engine::view::AgentState::Answering => Some("answering"),
                        crate::engine::view::AgentState::Compacting => Some("compacting"),
                        _ => None,
                    })
            })
            .or((self.in_flight > 0).then_some("answering"))
    }

    /// The composer's height this frame: what it stands at, or the height
    /// a submit still holds. A held height never clips — a resize or new
    /// text needing more rows gets them — it only keeps the collapse from
    /// landing before the echo does.
    pub(crate) fn composer_height(
        &self,
        width: u16,
        height: u16,
        extra_chrome: u16,
        now: std::time::Instant,
    ) -> u16 {
        let natural = self.composer.total_height(width, height, extra_chrome);
        match self.held_editor {
            Some((held, until)) if now < until => held.max(natural),
            _ => natural,
        }
    }

    /// Freezes the composer's height where it stands, for one beat: see
    /// [`App::held_editor`].
    fn hold_editor_height(&mut self, now: std::time::Instant) {
        let queue_h = self.chat.inbox_height(self.term_size.width as usize) + self.panel.height();
        let height =
            self.composer
                .total_height(self.term_size.width, self.term_size.height, queue_h);
        self.held_editor = Some((height, now + EDITOR_HOLD_BEAT));
    }

    /// Lets the held height go: the echo, a listing change, or the beat
    /// ended — the collapse lands with that move instead of before it.
    fn release_held_editor(&mut self) {
        self.held_editor = None;
    }

    pub fn next_animation_at(&self) -> Option<std::time::Instant> {
        let mut at: Option<std::time::Instant> = None;
        let mut sooner = |t: std::time::Instant| {
            at = Some(at.map_or(t, |a| a.min(t)));
        };
        if let Some(t) = self.composer.paste_burst.next_flush_at() {
            sooner(t);
        }
        if let Some((_, until)) = self.held_editor {
            // The beat's end must wake the loop, or nothing lets the
            // held height go.
            sooner(until);
        }
        if self.is_agent_busy()
            || self.panel.is_busy()
            || self.disconnected.is_connecting()
            || self.bundles.is_busy()
        {
            sooner(std::time::Instant::now() + crate::loader::SPINNER_INTERVAL);
        }
        at
    }
}

pub async fn run_connect(
    url: Option<String>,
    token: Option<String>,
    agent_ref: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    // Register the signal listeners before taking the terminal: if they fail,
    // there is no state to hand back yet.
    let mut shutdown = ShutdownSignal::new()?;
    let (mut terminal, gate, writer) = enter_terminal()?;
    // One bus and one signal listener for the whole session — the splash
    // and the event loop read the same keyboard, so no key is lost between
    // them and no second `EventStream` races the first.
    let mut bus = ClientBus::new();
    let run = async {
        draw_splash(&mut terminal)?;
        // The session start compiled inline would block this task while it
        // builds Wasm and connects, leaving no poll for the quit key. On its
        // own task the select below can interrupt it at any await point.
        let start = tokio::spawn(start_session(url, token, agent_ref.map(str::to_string)));
        let started = wait_for_session(start, &mut bus, &mut shutdown).await?;
        match started {
            Some(mut app) => {
                run_terminal(&mut app, &mut terminal, &gate, &mut bus, &mut shutdown).await
            }
            // A quit before the session opened: leave the splash as it is and
            // hand the terminal back.
            None => Ok(()),
        }
    }
    .await;
    let left = leave_terminal(terminal, writer);
    run.and(left)
}

/// Races an opening session against the ways a person can end it before the
/// session opens: Ctrl-C, a closed input, or an OS signal. `Ok(None)` means
/// the session was cancelled — not an error, just a quit that happened while
/// the splash was up. The start task is aborted on every cancelled path.
async fn wait_for_session(
    mut start: tokio::task::JoinHandle<Result<App, String>>,
    bus: &mut ClientBus,
    shutdown: &mut ShutdownSignal,
) -> Result<Option<App>, Box<dyn std::error::Error>> {
    loop {
        tokio::select! {
            done = &mut start => {
                return match done {
                    Ok(Ok(app)) => Ok(Some(app)),
                    Ok(Err(err)) => Err(err.into()),
                    Err(err) if err.is_panic() => Err(err.into()),
                    Err(_) => Ok(None),
                };
            }
            ev = bus.next() => {
                if matches!(ev, Some(ClientEvent::Input(InputEvent::Key(key))) if focus::is_ctrl_c(key))
                    || ev.is_none()
                {
                    start.abort();
                    return Ok(None);
                }
                // Any other key or a resize during the splash is consumed,
                // not left to pollute the editor once the session opens.
            }
            _ = shutdown.wait() => {
                start.abort();
                return Ok(None);
            }
        }
    }
}

/// Connects and picks the agent to open: embedded daemon, agent handshake.
/// What the app shows then comes from the daemon's streams. A `token` the
/// daemon at `url` issued is what reaches it; without one, this machine's
/// key does.
async fn start_session(
    url: Option<String>,
    token: Option<String>,
    agent_ref: Option<String>,
) -> Result<App, String> {
    let empty = url.as_deref().is_none_or(str::is_empty);
    let local = if empty {
        Some(Daemon::embedded().await.map_err(|err| err.to_string())?)
    } else {
        None
    };
    let client = match (url, token) {
        (Some(url), Some(token)) if !url.is_empty() => DaemonClient::with_token(url, token),
        (url, _) => DaemonClient::connect(url.filter(|url| !url.is_empty()).or(local)),
    };
    let agent = resolve_agent(&client, agent_ref.as_deref()).await?;
    Ok(App::new(client, agent))
}

/// The model the domain runs one on when it names none.
fn default_model(models: &[ModelView]) -> Option<String> {
    models
        .iter()
        .find(|model| model.default_model)
        .map(|model| model.name.clone())
}

fn cwd_display() -> String {
    let Ok(cwd) = std::env::current_dir() else {
        return ".".into();
    };
    if let Some(home) = std::env::var_os("HOME") {
        let home = std::path::PathBuf::from(home);
        if let Ok(stripped) = cwd.strip_prefix(&home) {
            return format!("~/{}", stripped.display());
        }
    }
    cwd.display().to_string()
}

fn git_branch() -> Option<String> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if branch.is_empty() || branch == "HEAD" {
        None
    } else {
        Some(branch)
    }
}

/// The agent `agent_ref` names by id or name, or `None` to open on the new
/// session page. Waits for the client's streams to say what agents and models
/// there are, unless one breaks off first.
async fn resolve_agent(
    client: &DaemonClient,
    agent_ref: Option<&str>,
) -> Result<Option<AgentView>, String> {
    let agents = first_told(client, client.agent_list()).await?;
    let _ = first_told(client, client.models()).await?;
    let Some(reference) = agent_ref else {
        return Ok(None);
    };
    Ok(agents
        .into_iter()
        .find(|agent| agent.id == reference || agent.name == reference))
}

/// What `told` holds once the client has heard it, or why its stream, the
/// one `error` reads, broke off before then.
async fn first_told<T: Clone>(
    client: &DaemonClient,
    mut told: tokio::sync::watch::Receiver<Option<T>>,
) -> Result<T, String> {
    let mut errors = client.errors();
    tokio::select! {
        heard = told.wait_for(Option::is_some) => {
            heard.ok().and_then(|value| value.clone()).ok_or_else(|| "the client stopped".into())
        }
        broke = errors.wait_for(Option::is_some) => {
            Err(broke
                .ok()
                .and_then(|errors| errors.clone())
                .map(|failure| failure.to_string())
                .unwrap_or_default())
        }
    }
}

// One event loop: select on every wake, draw, repeat. Its length is the number
// of things that can wake it, and each arm is two lines.
#[allow(
    clippy::too_many_lines,
    reason = "DEBT: one loop over eight wake sources"
)]
async fn run_terminal(
    app: &mut App,
    terminal: &mut SessionTerminal,
    gate: &WriterGate,
    bus: &mut ClientBus,
    shutdown: &mut ShutdownSignal,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut pending = gate.0.subscribe();
    let bus_handle = bus.handle();

    if let Some(session) = &app.session {
        app.client.spawn_select(session.id());
    } else {
        app.client.spawn_unselect();
    }
    let mut agent_list = app.client.agent_list();
    let mut models = app.client.models();
    let mut history = app.client.conversation();
    let mut moves = app.client.take_moves().expect("the screen's feed");
    let mut errors = app.client.errors();
    let mut bundles = app.client.bundles_stream();
    let mut commands = app.client.commands();
    agent_list.mark_changed();
    models.mark_changed();
    history.mark_changed();
    errors.mark_changed();
    bundles.mark_changed();
    commands.mark_changed();

    const FRAME_MIN: Duration = Duration::from_millis(16);
    let mut last_draw = std::time::Instant::now() - FRAME_MIN;
    let mut dirty = true;

    #[allow(
        clippy::large_enum_variant,
        reason = "the wake token is a stack slot inside this loop, made and matched once per turn"
    )]
    enum Wake {
        Event(Option<ClientEvent>),
        Agents,
        Models,
        History,
        Errors,
        Bundles,
        Commands,
        FrameReady,
        Animate,
        Shutdown,
    }

    let mut should_quit = false;

    let mut cached_size = terminal.size()?;

    while !should_quit {
        if app.rebind_streams {
            app.rebind_streams = false;
            agent_list = app.client.agent_list();
            models = app.client.models();
            history = app.client.conversation();
            moves = app.client.take_moves().expect("the screen's feed");
            errors = app.client.errors();
            bundles = app.client.bundles_stream();
            commands = app.client.commands();
            agent_list.mark_changed();
            models.mark_changed();
            history.mark_changed();
            errors.mark_changed();
            bundles.mark_changed();
            commands.mark_changed();
            dirty = true;
        }

        if dirty && last_draw.elapsed() >= FRAME_MIN && *pending.borrow() == 0 {
            app.update_layout(cached_size);
            terminal.backend_mut().write_all(b"\x1b[?2026h")?;
            // The completed frame borrows the terminal; dropping it here
            // frees the begin/end markers and the flush around the draw.
            let drawn = terminal.draw(|frame| ui::draw(frame, app)).map(|_| ());
            terminal.backend_mut().write_all(b"\x1b[?2026l")?;
            terminal.backend_mut().flush()?;
            drawn?;
            last_draw = std::time::Instant::now();
            dirty = false;
        }

        // Snapshot once so the timer and the `FrameReady` guard see the same
        // writer state: if the writer drains to zero right after this read,
        // `wait_for(|count| *count == 0)` resolves immediately instead of
        // both branches skipping the pending redraw.
        let writer_busy = *pending.borrow() > 0;
        let mut deadline = app.next_animation_at();
        if dirty && !writer_busy {
            let frame_slot = last_draw + FRAME_MIN;
            deadline = Some(deadline.map_or(frame_slot, |a| a.min(frame_slot)));
        }
        let anim_sleep = match deadline {
            Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)),
            None => tokio::time::sleep(Duration::from_secs(3600)),
        };
        tokio::pin!(anim_sleep);

        let wake = tokio::select! {
            ev = bus.next() => Wake::Event(ev),
            Ok(()) = agent_list.changed() => Wake::Agents,
            Ok(()) = models.changed() => Wake::Models,
            Ok(()) = history.changed() => Wake::History,
            Ok(()) = errors.changed() => Wake::Errors,
            Ok(()) = bundles.changed() => Wake::Bundles,
            Ok(()) = commands.changed() => Wake::Commands,
            _ = pending.wait_for(|count| *count == 0), if dirty && writer_busy => Wake::FrameReady,
            _ = &mut anim_sleep => Wake::Animate,
            _ = shutdown.wait() => Wake::Shutdown,
        };
        match wake {
            Wake::Animate => {
                if app
                    .held_editor
                    .is_some_and(|(_, until)| std::time::Instant::now() >= until)
                {
                    app.release_held_editor();
                }
                match app
                    .composer
                    .paste_burst
                    .flush_if_due(std::time::Instant::now())
                {
                    crate::paste_burst::FlushResult::Typed(c) => {
                        app.composer.insert(&c.to_string());
                        app.composer.refresh_slash_state();
                    }
                    crate::paste_burst::FlushResult::Paste(s) => {
                        app.composer.paste(&s);
                        app.composer.refresh_slash_state();
                    }
                    crate::paste_burst::FlushResult::None => {}
                }
                // A busy agent carries clocks that read the moment — a
                // thought not yet given way, a call not yet answered — so
                // its list is laid out again on the spinner's frame.
                if app.is_agent_busy() {
                    app.chat.tick_clocks();
                }
                dirty = true;
            }
            Wake::Agents => {
                // A listing change means the daemon has moved; the held
                // height's beat is over.
                app.release_held_editor();
                let listed = agent_list.borrow_and_update().clone();
                if let Some(agents) = listed {
                    show_agents(app, agents);
                }
                dirty = true;
            }
            Wake::Models => {
                models.borrow_and_update();
                if app.session.is_none() && app.chat.row_len() == 0 {
                    show_help_card(app);
                }
                dirty = true;
            }
            Wake::History => {
                // The echo of a submit — or any history move at all, close
                // enough to one beat: the collapse lands in this frame
                // with what arrived, not a jump before it.
                app.release_held_editor();
                // Each move is the engine's word on which rows changed. A
                // move is sent before the handle that follows it, so by this
                // wake every move so far is in the feed.
                while let Ok(moved) = moves.try_recv() {
                    app.chat.hear(moved);
                }
                app.chat.mark_dirty();
                dirty = true;
            }
            Wake::Bundles => {
                if let Some(list) = bundles.borrow_and_update().clone() {
                    app.bundles.sync(&list);
                }
                dirty = true;
            }
            Wake::Commands => {
                show_commands(app, commands.borrow_and_update().clone());
                dirty = true;
            }
            Wake::FrameReady => dirty = true,
            Wake::Errors => {
                let errs = errors.borrow_and_update().clone();
                if let Some(reason) = errs {
                    app.disconnected.open(app.client.url(), reason.to_string());
                    app.mode = AppMode::Disconnected;
                } else if app.mode == AppMode::Disconnected && !app.disconnected.is_busy() {
                    app.disconnected.close();
                    app.mode = AppMode::Chat;
                }
                dirty = true;
            }
            Wake::Shutdown | Wake::Event(None) => break,
            Wake::Event(Some(ev)) => {
                if let ClientEvent::Input(InputEvent::Resize(w, h)) = &ev {
                    cached_size = ratatui::layout::Size::new(*w, *h);
                    app.release_held_editor(); // a held height is frozen to a size
                }
                dirty |= !matches!(&ev, ClientEvent::Input(InputEvent::Mouse(m))
                    if !matches!(m.kind, MouseEventKind::Down(MouseButton::Left)));
                should_quit |= handle_client_event(app, ev, &bus_handle);
            }
        }
    }
    Ok(())
}

fn handle_client_event(app: &mut App, ev: ClientEvent, bus: &BusHandle) -> bool {
    match ev {
        ClientEvent::Input(input) => handle_input(app, input, bus),
        ClientEvent::Action(action) => {
            handle_action(app, action);
            false
        }
    }
}

fn handle_input(app: &mut App, input: InputEvent, bus: &BusHandle) -> bool {
    if app.pending_esc && !matches!(input, InputEvent::Key(_)) {
        app.pending_esc = false;
    }
    match input {
        InputEvent::Key(key) => {
            let Some(key) = app.resolve_legacy_alt_key(key) else {
                return false;
            };
            match focus::route(app, key) {
                focus::Outcome::Quit => return true,
                focus::Outcome::Submit => {
                    if is_slash_line(&app.composer.core.input) {
                        return dispatch_slash(app, bus);
                    }
                    submit_chat(app, bus);
                }
                focus::Outcome::OpenAgentPicker => {
                    app.picker.open(app.session.as_ref().map(SessionInfo::id));
                    app.mode = AppMode::AgentPicker;
                }
                focus::Outcome::PickerSelect => {
                    let selected = app.picker.selected_agent_cloned();
                    app.leave_agent_picker();
                    if let Some(agent) = selected
                        && app.session.as_ref().map(SessionInfo::id) != Some(agent.id.as_str())
                    {
                        switch_to_session(app, SessionInfo(agent));
                    }
                }
                focus::Outcome::PickerDeleteConfirm => handle_picker_delete(app, bus),
                focus::Outcome::PickerCreateAgent => request_create_agent(app, bus),
                focus::Outcome::ScrollUp => app.page_up(),
                focus::Outcome::ScrollDown => app.page_down(),
                focus::Outcome::LeavePicker(to) => app.mode = to,
                focus::Outcome::ModelSelect => handle_model_select(app, bus),
                focus::Outcome::Interrupt => request_interrupt(app, bus),
                focus::Outcome::TakeBack => request_take_back(app, bus),
                focus::Outcome::EnterSubAgents(action) => app.panel_act(action, bus),
                focus::Outcome::Reconnect { url, secret } => {
                    request_reconnect(app, url, secret, bus);
                }
                focus::Outcome::Bundle(action) => {
                    crate::bundle_manager::actions::dispatch(app, action, bus);
                }
                focus::Outcome::ArmEsc => app.pending_esc = true,
                focus::Outcome::Failed(e) => app.set_client_error(e),
                focus::Outcome::Continue => {}
            }
        }
        InputEvent::Paste(text) => match focus::focus_of(app) {
            focus::Focus::Disconnected => app.disconnected.paste(&text),
            focus::Focus::AgentPicker => {}
            focus::Focus::BundleManager => app.bundles.paste(&text),
            _ => {
                if text.is_empty() {
                    let _ = app.composer.attach_from_clipboard();
                } else if let Some(path) = crate::composer::attachments::detect_image_path(&text) {
                    if let Err(e) = app.composer.attach_path(&path) {
                        app.set_client_error(e);
                    }
                } else {
                    app.composer.paste(&text);
                }
                app.composer.paste_burst.clear_after_explicit_paste();
            }
        },
        InputEvent::Mouse(mouse) => {
            if matches!(
                focus::focus_of(app),
                focus::Focus::ModelSelector | focus::Focus::SubAgents | focus::Focus::Editor
            ) {
                app.handle_mouse(mouse);
            }
        }
        InputEvent::LogicScroll(delta) => {
            if matches!(
                focus::focus_of(app),
                focus::Focus::ModelSelector | focus::Focus::SubAgents | focus::Focus::Editor
            ) {
                app.scroll_messages_by_lines(delta);
            }
        }
        InputEvent::Resize(_, _) => {}
    }
    false
}

/// The slash catalog as the engine last pushed it: what the menu offers
/// and the help card lists.
fn show_commands(app: &mut App, commands: Vec<SlashCommand>) {
    app.composer.menu.items = commands;
}

/// The workspace's agents as they now are: the current one follows its
/// changes, or is left for another once it is gone.
///
/// The listing carries the sub-agents whose runtime stands open beside the
/// top-level agents — the ones a screen watches while they work. The picker is
/// a list of the workspace's own conversations, so only the top-level rows
/// reach it; the current conversation is looked for in the whole listing, so a
/// sub-agent a screen opened is followed rather than left for another.
fn show_agents(app: &mut App, agents: Vec<AgentView>) {
    let top: Vec<AgentView> = agents
        .iter()
        .filter(|agent| agent.parent_id.is_none())
        .cloned()
        .collect();
    app.picker.sync(&top);
    if let Some(session) = &app.session {
        let current_id = session.id().to_string();
        match agents.iter().find(|agent| agent.id == current_id) {
            Some(current) => app.session = Some(SessionInfo(current.clone())),
            None => {
                let next = app
                    .picker
                    .selected_agent_cloned()
                    .or_else(|| app.picker.rows().first().map(|row| row.agent.clone()));
                match next {
                    Some(next) => switch_to_session(app, SessionInfo(next)),
                    None => enter_new_agent(app),
                }
            }
        }
    }
    app.sync_sub_agents(&agents);
}

fn handle_action(app: &mut App, act: ActionResult) {
    match act {
        ActionResult::Bundle(result) => crate::bundle_manager::actions::handle(app, result),
        ActionResult::Chat {
            agent_id,
            created,
            result,
        } => {
            // The send this answers is over, whichever session it lands
            // on — the spinner reads the count, not the session.
            app.in_flight = app.in_flight.saturating_sub(1);
            if let Some(agent) = created
                && app.session.is_none()
            {
                let latest = app.picker.agent(&agent.id).cloned().unwrap_or(agent);
                switch_to_session(app, SessionInfo(latest));
            }
            // A post to the agent switched away from was dropped from the count.
            if !agent_id.is_empty()
                && app.session.as_ref().map(SessionInfo::id) != Some(agent_id.as_str())
            {
                return;
            }
            // The inbox learns of the prompt from the agent stream: this
            // answer may land after the prompt was already taken in.
            match result {
                Ok(_) => app.last_error = None,
                Err(err) => app.set_client_error(format!("chat: {err}")),
            }
        }
        ActionResult::Interrupt { session_id, result } => {
            let mine = app.session.as_ref().map(SessionInfo::id) == Some(session_id.as_str())
                || app.panel.shows(&session_id);
            if mine && let Err(err) = result {
                app.set_client_error(format!("interrupt failed: {}", err.message()));
            }
        }
        ActionResult::Withdrew { session_id, result } => {
            if app.session.as_ref().map(SessionInfo::id) == Some(session_id.as_str()) {
                match result {
                    Ok(Some(item)) => {
                        if let Err(err) = app.composer.take_back(item) {
                            app.set_client_error(format!("take back: {err}"));
                        }
                    }
                    Ok(None) => {}
                    Err(err) => app.set_client_error(format!("take back failed: {err}")),
                }
            }
        }
        ActionResult::Slashed { session_id, result } => {
            if app
                .session
                .as_ref()
                .is_some_and(|session| session.id() == session_id)
            {
                handle_slashed(app, result);
            }
        }
        ActionResult::ModelSet { session_id, result } => {
            if app.session.as_ref().map(SessionInfo::id) == Some(session_id.as_str()) {
                match result {
                    Ok(()) => app.last_error = None,
                    Err(err) => app.set_client_error(format!("/models failed: {err}")),
                }
            }
        }
        ActionResult::Reloaded(result) => match result {
            Ok(summary) => {
                app.last_error = Some(format!("reloaded config.json: {summary}"));
            }
            Err(err) => app.set_client_error(format!("/reload failed: {err}")),
        },
        ActionResult::DeleteAgent(Ok(_)) => app.picker.cancel_delete_confirm(),
        ActionResult::DeleteAgent(Err(err)) => {
            if !app.picker.apply_delete_error(&err) {
                app.set_client_error(format!("delete failed: {err}"));
            }
        }
        ActionResult::AgentCreated(Ok(agent)) => {
            // The empty conversation is what the form was after: no first
            // message waits, unlike the one a submit from scratch sends.
            app.leave_agent_picker();
            let latest = app.picker.agent(&agent.id).cloned().unwrap_or(agent);
            switch_to_session(app, SessionInfo(latest));
        }
        ActionResult::AgentCreated(Err(err)) => {
            if !app.picker.apply_create_error(&err) {
                app.set_client_error(format!("create failed: {err}"));
            }
        }
        ActionResult::Reconnected(outcome) => match outcome {
            ReconnectOutcome::Connected { client, session } => {
                if let Some(ref current) = session {
                    client.spawn_select(current.id());
                    if let Some(model) = current.model() {
                        app.pending_model = Some(model.to_string());
                    }
                } else {
                    client.spawn_unselect();
                    app.pending_model = None;
                }
                app.chat = Chat::new(client.conversation(), read_rows_of(&client));
                app.client = client;
                app.session = session;
                // The machine's cwd and branch are only the local daemon's.
                let local = is_loopback(app.client.url());
                app.cwd_display = if local { cwd_display() } else { String::new() };
                app.git_branch = if local { git_branch() } else { None };
                app.picker = AgentPicker::default();
                app.model_selector = Default::default();
                app.rebind_streams = true;
                app.last_error = None;
                // The sends of the dropped client never answer here.
                app.in_flight = 0;
                app.release_held_editor();
                app.disconnected.close();
                app.mode = AppMode::Chat;
                if app.session.is_none() {
                    show_help_card(app);
                }
            }
            ReconnectOutcome::NeedSecret { url } => {
                app.disconnected.ask_secret(url);
                app.mode = AppMode::Disconnected;
            }
            ReconnectOutcome::Failed { url, reason } => {
                app.disconnected.fail(url, reason);
                app.mode = AppMode::Disconnected;
            }
        },
    }
}

fn request_reconnect(app: &mut App, url: String, secret: Option<String>, bus: &BusHandle) {
    app.disconnected.begin_connect(&url);
    let preferred = app.session.as_ref().map(|s| s.id().to_string());
    bus.push_action(async move {
        let client = match secret {
            Some(secret) => match DaemonClient::login(&url, &secret).await {
                Ok(token) => DaemonClient::with_token(url.clone(), token),
                Err(err) => {
                    return ActionResult::Reconnected(ReconnectOutcome::Failed {
                        url,
                        reason: err.message(),
                    });
                }
            },
            None => match DaemonClient::probe(&url, None).await {
                Ok(()) => DaemonClient::new(url.clone()),
                Err(err) if err.is_unauthorized() => {
                    return ActionResult::Reconnected(ReconnectOutcome::NeedSecret { url });
                }
                Err(err) => {
                    return ActionResult::Reconnected(ReconnectOutcome::Failed {
                        url,
                        reason: err.message(),
                    });
                }
            },
        };
        let session = resolve_session(&client, preferred).await;
        let outcome = match session {
            Ok(session) => ReconnectOutcome::Connected { client, session },
            Err(err) => ReconnectOutcome::Failed {
                url,
                reason: err.to_string(),
            },
        };
        ActionResult::Reconnected(outcome)
    });
}

async fn resolve_session(
    client: &DaemonClient,
    preferred: Option<String>,
) -> Result<Option<SessionInfo>, String> {
    match preferred {
        Some(id) => Ok(resolve_agent(client, Some(&id)).await?.map(SessionInfo)),
        None => Ok(resolve_agent(client, None).await?.map(SessionInfo)),
    }
}

/// A slash command has left this client. What it did — an agent made, a
/// conversation rolled back — shows in the listings and the history as the
/// document moves; nothing here says it twice.
fn handle_slashed(app: &mut App, result: Result<(), ClientError>) {
    match result {
        Ok(()) => app.last_error = None,
        Err(err) => app.set_client_error(err.message()),
    }
}

fn prepare_chat_submit(
    app: &mut App,
) -> Option<(String, Vec<crate::composer::attachments::StagedAttachment>)> {
    let submitted = std::mem::take(&mut app.composer.core.input);
    let staged = std::mem::take(&mut app.composer.attachments).take();
    if submitted.trim().is_empty() && staged.is_empty() {
        app.composer.clear();
        return None;
    }
    app.composer.push_history(&submitted);
    app.composer.clear();
    app.last_error = None;
    Some((submitted, staged))
}

fn submit_chat(app: &mut App, bus: &BusHandle) {
    let Some((submitted, staged)) = prepare_chat_submit(app) else {
        return;
    };
    // The send is in the air from here: the spinner starts now, not a
    // round trip later when the listing agrees. The editor keeps its
    // height one beat — the echo, a listing change, or the beat's end
    // lets it go.
    let now = std::time::Instant::now();
    app.in_flight += 1;
    app.hold_editor_height(now);
    app.stick_messages_to_bottom();
    let client = app.client.clone();
    match &app.session {
        Some(session) => {
            let agent_id = session.id().to_string();
            bus.push_action(async move {
                let result = post_chat(&client, &agent_id, submitted, &staged).await;
                ActionResult::Chat {
                    agent_id,
                    created: None,
                    result,
                }
            });
        }
        None => {
            let model = app.pending_model.clone();
            bus.push_action(async move {
                let attachments = match attachments_of(&staged) {
                    Ok(attachments) => attachments,
                    Err(err) => {
                        return ActionResult::Chat {
                            agent_id: String::new(),
                            created: None,
                            result: Err(err),
                        };
                    }
                };
                // One move: the domain names an agent that names none, and
                // takes it back if the first message cannot be sent.
                let created = match client
                    .start_agent("", model.as_deref(), None, &submitted, &attachments)
                    .await
                {
                    Ok(created) => created,
                    Err(err) => {
                        return ActionResult::Chat {
                            agent_id: String::new(),
                            created: None,
                            result: Err(err.to_string()),
                        };
                    }
                };
                let agent_id = created.id.clone();
                crate::composer::attachments::cleanup_temps(&staged);
                ActionResult::Chat {
                    agent_id,
                    created: Some(created),
                    result: Ok(()),
                }
            });
        }
    }
}

/// Posts the user's message — text plus every staged image — and reclaims the
/// clipboard temp files only once the daemon has accepted it.
async fn post_chat(
    client: &DaemonClient,
    agent_id: &str,
    submitted: String,
    staged: &[crate::composer::attachments::StagedAttachment],
) -> Result<(), String> {
    let attachments = attachments_of(staged)?;
    client
        .send_chat(agent_id, &submitted, &attachments)
        .await
        .map_err(|e| e.to_string())?;
    crate::composer::attachments::cleanup_temps(staged);
    Ok(())
}

/// The user's message's staged images, as the daemon reads them.
fn attachments_of(
    staged: &[crate::composer::attachments::StagedAttachment],
) -> Result<Vec<std::path::PathBuf>, String> {
    Ok(staged
        .iter()
        .map(|attachment| attachment.path.clone())
        .collect())
}

fn request_interrupt(app: &App, bus: &BusHandle) {
    if let Some(session) = &app.session {
        interrupt_agent(app.client.clone(), session.id().to_string(), bus);
    }
}

/// Stops one agent, whoever asked: Esc for the open conversation, `x` for a row
/// of the panel. The answer comes back under the same result, either way.
pub(crate) fn interrupt_agent(client: DaemonClient, agent_id: String, bus: &BusHandle) {
    let result_for = agent_id.clone();
    let call = async move { client.interrupt(&agent_id).await };
    bus.push_call(call, move |result| ActionResult::Interrupt {
        session_id: result_for,
        result,
    });
}

/// Takes the newest of the current agent's inbox back, into the composer.
fn request_take_back(app: &App, bus: &BusHandle) {
    let Some(session) = &app.session else {
        return;
    };
    let client = app.client.clone();
    let agent_id = session.id().to_string();
    let result_for = agent_id.clone();
    bus.push_call(
        async move { client.withdraw(&agent_id).await },
        move |result| ActionResult::Withdrew {
            session_id: result_for,
            result,
        },
    );
}

/// Runs `line` as a command on the current agent, here: a slash line names
/// what a client does to its agent, so the client is what runs it. The
/// commands ride the live state — a menu is read from it — and what each one
/// asks is the agent's own, reached by its own request.
fn send_slash(app: &App, line: String, bus: &BusHandle) {
    let Some(session) = &app.session else {
        return;
    };
    let client = app.client.clone();
    let agent_id = session.id().to_string();
    bus.push_action(async move {
        // The catalog's action decided who answers; the shell never matches
        // on a command's display name.
        let result = client.run_slash(&agent_id, &line).await;
        ActionResult::Slashed {
            session_id: agent_id,
            result,
        }
    });
}

fn handle_model_select(app: &mut App, bus: &BusHandle) {
    let picked = app.model_selector.selected_model().map(|m| m.name.clone());
    app.model_selector.close();
    let Some(model) = picked else {
        return;
    };
    match &app.session {
        Some(session) => {
            if session.model() != Some(model.as_str()) {
                let client = app.client.clone();
                let agent_id = session.id().to_string();
                bus.push_action(async move {
                    let result = client.set_model(&agent_id, &model).await;
                    ActionResult::ModelSet {
                        session_id: agent_id,
                        result,
                    }
                });
            }
        }
        None => {
            app.pending_model = Some(model);
            if app.chat.row_len() == 0 {
                show_help_card(app);
            }
        }
    }
}

fn show_help_card(app: &mut App) {
    let (agent_name, agent_model) = match &app.session {
        Some(session) => (
            session.name().to_string(),
            session.model().unwrap_or_default().to_string(),
        ),
        None => ("new".into(), app.pending_model.clone().unwrap_or_default()),
    };
    let help = HelpCard {
        workspace: app.cwd_display.clone(),
        agent_name,
        agent_model,
        commands: app
            .composer
            .menu
            .items
            .iter()
            .map(|c| (c.usage.clone(), c.description.clone()))
            .collect(),
    };
    app.chat.show_help(help);
}

/// Runs the line in the composer as a command. Whether the client quits.
fn dispatch_slash(app: &mut App, bus: &BusHandle) -> bool {
    let raw = app.composer.core.input.clone();
    let Some((_, answer)) = app.client.resolve_slash(&raw, app.composer.slash_selected) else {
        app.set_client_error("Unknown command. Type /help for the list.");
        app.composer.clear();
        return false;
    };
    if answer.scope.is_none() {
        app.set_client_error("Unknown command. Type /help for the list.");
        app.composer.clear();
        return false;
    }
    let line = answer.line.clone();
    app.composer.push_history(&line);
    app.composer.clear();
    // A command's submit collapses the editor the same way a message's
    // does; its height holds the same beat.
    app.hold_editor_height(std::time::Instant::now());

    use crate::engine::view::CommandAction;
    match answer.action {
        CommandAction::Exit => return true,
        CommandAction::Help => show_help_card(app),
        CommandAction::Bundles => crate::bundle_manager::actions::open(app, bus),
        CommandAction::Reload => {
            let client = app.client.clone();
            bus.push_call(
                async move { client.reload_config().await.map(|outcome| outcome.summary) },
                ActionResult::Reloaded,
            );
        }
        CommandAction::NewAgent if answer.args.is_empty() => enter_new_agent(app),
        CommandAction::Models if answer.args.is_empty() => {
            match app.client.models().borrow().clone() {
                Some(models) => {
                    app.last_error = None;
                    let current = app.current_model();
                    app.model_selector.open(models, current.as_deref());
                }
                None => app.set_client_error("The models are not read yet."),
            }
        }
        CommandAction::Models if app.session.is_none() => {
            if let Some(model) = first_slash_arg(&answer.args) {
                app.pending_model = Some(model.to_string());
                if app.chat.row_len() == 0 {
                    show_help_card(app);
                }
            }
        }
        _ if app.session.is_none() => {
            app.set_client_error(format!(
                "/{} needs an agent. Send a message to start one first.",
                answer.name
            ));
        }
        _ => send_slash(app, line, bus),
    }
    false
}

fn handle_picker_delete(app: &mut App, bus: &BusHandle) {
    let Some(agent_id) = app.picker.begin_delete() else {
        return;
    };
    let client = app.client.clone();
    bus.push_call(
        async move { client.delete_agent(&agent_id).await },
        ActionResult::DeleteAgent,
    );
}

/// Creates the agent the picker's name form holds — an empty name has the
/// daemon generate one — and opens its empty conversation once it answers.
/// The model is the one the composer names, as `/new` leaves it: a new agent
/// starts from where the workspace stands.
fn request_create_agent(app: &mut App, bus: &BusHandle) {
    let Some(name) = app.picker.begin_create() else {
        return;
    };
    let model = app.pending_model.clone();
    let client = app.client.clone();
    bus.push_action(async move {
        let result = client.create_agent(&name, model.as_deref(), None).await;
        ActionResult::AgentCreated(result)
    });
}

/// What opening a conversation leaves behind in the view — the draft, the
/// history walk, the last failure, the sends the old view still owed — and the
/// panel rebuilt for the tree now open: the listing is already in hand, and
/// waiting for it to change would leave the new tree out of sight.
fn start_view(app: &mut App) {
    app.chat.reset();
    app.composer.core.history.clear();
    app.composer.reset_history_nav();
    app.last_error = None;
    app.in_flight = 0;
    match app.client.agent_list().borrow().clone() {
        Some(agents) => app.sync_sub_agents(&agents),
        None => app.panel.clear(),
    }
}

fn enter_new_agent(app: &mut App) {
    if let Some(model) = app.session.as_ref().and_then(SessionInfo::model) {
        app.pending_model = Some(model.to_string());
    }
    app.client.spawn_unselect();
    app.session = None;
    start_view(app);
    show_help_card(app);
}

pub(crate) fn switch_to_session(app: &mut App, session: SessionInfo) {
    app.client.spawn_select(session.id());
    if let Some(model) = session.model() {
        app.pending_model = Some(model.to_string());
    }
    app.session = Some(session);
    start_view(app);
}

#[cfg(test)]
pub(crate) fn test_app() -> App {
    let mut agent = crate::agent_picker::agent_row::fixtures::agent("a1", "idle");
    agent.name = "alice".into();
    let mut app = App::new(DaemonClient::new("http://127.0.0.1:9"), Some(agent));
    app.cwd_display = String::new();
    app.git_branch = None;
    app
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_picker::agent_row::fixtures::agent;

    #[tokio::test]
    async fn legacy_esc_prefix_merges_into_alt() {
        let mut app = test_app();
        app.pending_esc = true;

        let merged = app
            .resolve_legacy_alt_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE))
            .expect("an Esc-prefixed key is routable");

        assert!(merged.modifiers.contains(KeyModifiers::ALT));
        assert!(!app.pending_esc, "the pending Esc is consumed");
    }

    #[tokio::test]
    async fn kitty_keyboard_disables_the_legacy_merge() {
        let mut app = test_app();
        app.pending_esc = true;
        app.kitty_keyboard = true;

        let key = app
            .resolve_legacy_alt_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE))
            .expect("an Esc-prefixed key is routable");

        assert!(!key.modifiers.contains(KeyModifiers::ALT));
        assert!(!app.pending_esc);
    }

    #[tokio::test]
    async fn second_esc_clears_the_editor_and_routes_nothing() {
        let mut app = test_app();
        app.composer.core.input = "draft".into();
        app.pending_esc = true;

        assert!(
            app.resolve_legacy_alt_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
                .is_none()
        );
        assert!(app.composer.core.input.is_empty());
        assert!(!app.pending_esc);
    }

    #[tokio::test]
    async fn prepare_chat_submit_works_while_agent_busy() {
        let mut app = test_app();
        let Some(SessionInfo(agent)) = app.session.as_mut() else {
            panic!("expected agent")
        };
        agent.state = crate::engine::view::AgentState::Answering;
        assert!(app.is_agent_busy());

        app.composer.core.input = "follow-up while working".into();
        let (text, staged) = prepare_chat_submit(&mut app).expect("enqueue allowed while busy");
        assert!(staged.is_empty());
        assert_eq!(text, "follow-up while working");
        assert!(app.composer.core.input.is_empty());
    }

    #[tokio::test]
    async fn prepare_chat_submit_rejects_empty() {
        let mut app = test_app();
        app.composer.core.input = "   ".into();
        assert!(prepare_chat_submit(&mut app).is_none());
    }

    #[tokio::test]
    async fn a_send_spins_before_the_listing_agrees() {
        let mut app = test_app();
        assert!(!app.is_agent_busy());

        app.composer.core.input = "one".into();
        submit_chat(&mut app, &BusHandle::for_test());
        assert!(app.is_agent_busy(), "the spinner starts at the submit");
        assert_eq!(app.busy_label(), Some("answering"));

        // An answer naming another session still retires the send.
        handle_action(
            &mut app,
            ActionResult::Chat {
                agent_id: "other".into(),
                created: None,
                result: Err("down".into()),
            },
        );
        assert!(!app.is_agent_busy());
    }

    #[tokio::test]
    async fn a_first_send_from_scratch_spins_before_the_agent_exists() {
        let mut app = App::new(DaemonClient::new("http://127.0.0.1:9"), None);
        app.composer.core.input = "first".into();
        submit_chat(&mut app, &BusHandle::for_test());
        assert!(app.is_agent_busy());
        assert_eq!(app.busy_label(), Some("answering"));
    }

    // The app holds a client, and a client spawns its streams: one cannot be
    // made outside a runtime.
    #[tokio::test]
    async fn a_submit_holds_the_editor_height_one_beat() {
        let mut app = test_app();
        app.update_layout(ratatui::layout::Size::new(80, 40));
        app.composer.set_text("one\ntwo\nthree".into());
        let tall = app.composer_height(80, 40, 0, std::time::Instant::now());
        app.hold_editor_height(std::time::Instant::now());
        app.composer.clear();

        let now = std::time::Instant::now();
        assert_eq!(
            app.composer_height(80, 40, 0, now),
            tall,
            "the cleared editor keeps its height for the beat"
        );
        app.release_held_editor();
        assert_eq!(
            app.composer_height(80, 40, 0, now),
            app.composer.total_height(80, 40, 0),
            "letting go collapses it"
        );

        app.hold_editor_height(now);
        assert_eq!(
            app.composer_height(80, 40, 0, now + EDITOR_HOLD_BEAT),
            app.composer.total_height(80, 40, 0),
            "the beat's end collapses it too"
        );
    }

    #[tokio::test]
    async fn a_failed_post_goes_to_the_footer() {
        let mut app = test_app();
        app.composer.core.input = "one".into();
        prepare_chat_submit(&mut app).unwrap();

        let answer = ActionResult::Chat {
            agent_id: app.session.as_ref().unwrap().id().to_string(),
            created: None,
            result: Err("down".into()),
        };
        handle_action(&mut app, answer);
        assert_eq!(app.last_error.as_deref(), Some("chat: down"));
    }

    #[tokio::test]
    async fn client_errors_go_to_the_footer() {
        let mut app = test_app();

        let session_id = app.session.as_ref().unwrap().id().to_string();
        handle_action(
            &mut app,
            ActionResult::Slashed {
                session_id,
                result: Err(ClientError::InvalidRequest("boom".into())),
            },
        );
        assert_eq!(app.last_error.as_deref(), Some("boom"));

        let session_id = app.session.as_ref().unwrap().id().to_string();
        handle_action(
            &mut app,
            ActionResult::Interrupt {
                session_id,
                result: Err(ClientError::InvalidRequest("timeout".into())),
            },
        );
        assert_eq!(app.last_error.as_deref(), Some("interrupt failed: timeout"));
    }

    #[tokio::test]
    async fn exit_quits_without_asking_the_daemon() {
        let mut app = test_app();
        let bus = BusHandle::for_test();
        app.composer.core.input = "/exit".into();

        assert!(dispatch_slash(&mut app, &bus));
        assert!(app.composer.core.input.is_empty());
        assert_eq!(bus.pending_actions(), 0);
    }

    #[tokio::test]
    async fn help_is_answered_here() {
        let mut app = test_app();
        let bus = BusHandle::for_test();
        app.composer.core.input = "/help".into();

        assert!(!dispatch_slash(&mut app, &bus));
        assert_eq!(bus.pending_actions(), 0);
        app.update_layout(ratatui::layout::Size::new(80, 40));
        assert!(app.chat.history_list().total_lines() > 0);
    }

    #[tokio::test]
    async fn an_unknown_command_is_refused_here() {
        let mut app = test_app();
        let bus = BusHandle::for_test();
        app.composer.core.input = "/nosuch".into();

        assert!(!dispatch_slash(&mut app, &bus));
        assert!(
            app.last_error
                .as_ref()
                .is_some_and(|e| e.contains("Unknown command"))
        );
        assert_eq!(bus.pending_actions(), 0);
    }

    /// A command the agent answers is resolved by the engine and handed to
    /// it, not refused here.
    #[tokio::test]
    async fn an_agents_command_is_run_on_the_agent() {
        let mut app = test_app();
        let bus = BusHandle::for_test();
        app.composer.core.input = "/compact".into();

        assert!(!dispatch_slash(&mut app, &bus));
        assert_eq!(app.last_error, None);
        assert_eq!(bus.pending_actions(), 1, "the one action is the run");
    }

    /// The menu holds what the engine pushes, and nothing of this shell's own.
    #[tokio::test]
    async fn the_menu_holds_the_commands_the_engine_pushes() {
        let mut app = test_app();
        let mut commands = app.client.commands();
        let pushed = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            commands.wait_for(|list| !list.is_empty()),
        )
        .await
        .expect("the engine pushes its catalog")
        .expect("the catalog's feed is open");

        show_commands(&mut app, pushed.clone());
        let names: Vec<&str> = app
            .composer
            .menu
            .items
            .iter()
            .map(|command| command.name.as_str())
            .collect();
        assert!(names.contains(&"exit"), "this shell's own: {names:?}");
        assert!(names.contains(&"compact"), "the agent's own: {names:?}");
    }

    #[tokio::test]
    async fn a_picker_created_agent_opens_its_empty_conversation() {
        let mut app = test_app();
        app.mode = AppMode::AgentPicker;
        app.picker.open(Some("a1"));
        app.picker.open_create();

        handle_action(
            &mut app,
            ActionResult::AgentCreated(Ok(agent("b1", "idle"))),
        );
        assert_eq!(app.mode, AppMode::Chat, "the picker is left");
        assert_eq!(app.session.as_ref().unwrap().id(), "b1");
        assert!(app.picker.creating().is_none());
    }

    #[tokio::test]
    async fn a_failed_picker_create_keeps_the_form_for_another_try() {
        let mut app = test_app();
        app.mode = AppMode::AgentPicker;
        app.picker.open_create();
        app.picker.begin_create();

        handle_action(
            &mut app,
            ActionResult::AgentCreated(Err(ClientError::InvalidRequest("name taken".into()))),
        );
        assert_eq!(app.mode, AppMode::AgentPicker, "the view stands");
        assert!(app.picker.creating().is_some_and(|f| f.error.is_some()));
    }

    #[tokio::test]
    async fn the_picker_form_queues_one_create_with_the_standing_model() {
        let mut app = test_app();
        let bus = BusHandle::for_test();
        app.mode = AppMode::AgentPicker;
        app.picker.open_create();
        for c in "anna".chars() {
            app.picker
                .handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }

        assert_eq!(
            app.picker
                .handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            focus::Outcome::PickerCreateAgent
        );
        request_create_agent(&mut app, &bus);
        assert_eq!(bus.pending_actions(), 1);

        request_create_agent(&mut app, &bus);
        assert_eq!(bus.pending_actions(), 1, "a pending create is not re-sent");
    }

    #[tokio::test]
    async fn a_snapshot_without_the_current_agent_switches_away() {
        let mut app = test_app();
        let others = vec![agent("b1", "idle")];
        show_agents(&mut app, others);
        assert_eq!(app.session.as_ref().unwrap().id(), "b1");
    }

    /// The listing carries the sub-agents a screen watches running; the picker
    /// is a list of the workspace's own conversations, so none of them may
    /// reach it — while the sub-agent a screen opened is still followed.
    #[tokio::test]
    async fn the_picker_lists_the_workspace_but_not_its_sub_agents() {
        let mut app = test_app();
        let mut sub = agent("s1", "answering");
        sub.name = "scout".into();
        sub.parent_id = Some("a1".into());

        show_agents(&mut app, vec![agent("a1", "idle"), sub.clone()]);

        let listed: Vec<&str> = app
            .picker
            .rows()
            .iter()
            .map(|r| r.agent.id.as_str())
            .collect();
        assert_eq!(listed, vec!["a1"], "the picker holds the workspace alone");
        assert!(
            app.picker.agent("s1").is_none(),
            "a sub-agent is not one of the workspace's conversations"
        );

        // A screen that opened the sub-agent keeps following it: the row is in
        // the listing, even though the picker does not carry it.
        switch_to_session(&mut app, crate::session::SessionInfo(sub));
        let mut moved = agent("s1", "idle");
        moved.name = "scout".into();
        moved.parent_id = Some("a1".into());
        show_agents(&mut app, vec![agent("a1", "idle"), moved]);
        assert_eq!(
            app.session.as_ref().unwrap().id(),
            "s1",
            "the opened sub-agent is followed, not left for another"
        );
        assert_eq!(app.session.as_ref().unwrap().state_label(), "idle");
    }

    /// The panel is the whole tree, not the branch the open conversation stands
    /// on: a screen that opened a sub-agent still lists the agent that spawned
    /// it first, so Enter there is the way back up.
    #[tokio::test]
    async fn a_screen_inside_a_sub_agent_still_sees_the_whole_tree() {
        fn rows(app: &App) -> Vec<String> {
            app.panel
                .visible_rows()
                .iter()
                .map(|row| match row {
                    crate::sub_agent_panel::TaskRow::Agent { agent } => agent.id.clone(),
                })
                .collect()
        }

        let mut app = test_app();
        let mut sub = agent("s1", "answering");
        sub.parent_id = Some("a1".into());
        let listing = vec![agent("a1", "answering"), sub.clone()];
        show_agents(&mut app, listing.clone());
        assert_eq!(app.session.as_ref().unwrap().id(), "a1");
        assert_eq!(rows(&app), ["a1", "s1"]);

        switch_to_session(&mut app, crate::session::SessionInfo(sub));
        show_agents(&mut app, listing);
        assert_eq!(app.session.as_ref().unwrap().id(), "s1");
        assert_eq!(
            rows(&app),
            ["a1", "s1"],
            "the top agent is still the first row, from inside the sub-agent"
        );
    }

    /// The filled circle follows the conversation through the real path: a
    /// switch moves it in the same listing pass, so it is never a frame behind
    /// the row it is meant to mark.
    #[tokio::test]
    async fn a_switch_moves_the_filled_circle_in_the_same_pass() {
        /// The circle each row opens on, read off the drawn screen: the panel
        /// is the last band, so its lines are the last `height` rows.
        fn circles(app: &App) -> Vec<Option<char>> {
            let height = app.panel.height() as usize;
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 24)).unwrap();
            terminal.draw(|frame| ui::draw(frame, app)).unwrap();
            let buffer = terminal.backend().buffer();
            (0..height)
                .map(|row| {
                    let y = 24 - height as u16 + row as u16;
                    let line: String = (0..60)
                        .map(|x| buffer[(x, y)].symbol().to_string())
                        .collect();
                    line.chars().nth(1)
                })
                .collect()
        }

        let mut app = test_app();
        let mut sub = agent("s1", "answering");
        sub.parent_id = Some("a1".into());
        let listing = vec![agent("a1", "answering"), sub.clone()];
        show_agents(&mut app, listing.clone());
        assert_eq!(app.session.as_ref().unwrap().id(), "a1");
        assert_eq!(
            circles(&app),
            [Some('●'), Some('○')],
            "the top agent's conversation is the one open"
        );

        switch_to_session(&mut app, crate::session::SessionInfo(sub));
        show_agents(&mut app, listing);
        assert_eq!(app.session.as_ref().unwrap().id(), "s1");
        assert_eq!(
            circles(&app),
            [Some('○'), Some('●')],
            "the circle moved to the sub-agent, in the pass that switched"
        );
    }

    /// The panel's band comes out of the conversation's viewport, not out of
    /// the composer's room alone: `update_layout` is what the terminal lays the
    /// screen out from, and a chat that fit in the lines above the composer has
    /// to start scrolling once five rows of sub-agents stand under it.
    #[tokio::test]
    async fn the_panels_rows_come_out_of_the_conversation_viewport() {
        let mut app = test_app();
        let (screen, chat) = crate::chat::history_list::fixtures::Screen::chat();
        app.chat = chat;
        screen.show(
            &(1..=4)
                .map(|i| crate::chat::history_list::fixtures::user(i, "a message"))
                .collect::<Vec<_>>(),
        );
        app.update_layout(ratatui::layout::Size::new(80, 16));
        assert!(!app.chat.scrollable(), "four messages fit the viewport");

        let mut subs: Vec<AgentView> = vec![agent("a1", "answering")];
        subs.extend((0..5).map(|i| {
            let mut row = agent(&format!("s{i}"), "answering");
            row.parent_id = Some("a1".into());
            row
        }));
        app.sync_sub_agents(&subs);
        assert_eq!(app.panel.height(), 5);
        app.update_layout(ratatui::layout::Size::new(80, 16));
        assert!(app.chat.scrollable(), "five rows of panel took the room");
    }

    #[tokio::test]
    async fn a_change_to_the_current_agent_updates_it() {
        let mut app = test_app();
        let mut renamed = agent("a1", "answering");
        renamed.name = "alicia".into();

        show_agents(&mut app, vec![renamed]);
        assert_eq!(app.session.as_ref().unwrap().name(), "alicia");
        assert!(app.is_agent_busy());
        assert!(app.picker.agent("a1").is_some());
    }

    #[tokio::test]
    async fn new_session_stays_unattached_until_prompt_or_pick() {
        let mut app = App::new(DaemonClient::new("http://127.0.0.1:9"), None);
        assert!(app.session.is_none());

        let others = vec![agent("b1", "idle")];
        show_agents(&mut app, others);
        assert!(
            app.session.is_none(),
            "agent list snapshot does not auto-open the first agent on new session page"
        );
    }

    #[tokio::test]
    async fn the_badge_reads_the_run_off_the_document() {
        use crate::chat::history_list::fixtures;

        // The listing row still says idle; the document says a run is on.
        let mut app = test_app();
        let (screen, chat) = fixtures::Screen::chat();
        app.chat = chat;
        let one = [fixtures::user(1, "one")];
        screen.tell(fixtures::Held::with(
            &one,
            Some(crate::engine::view::AgentState::Answering),
            Vec::new(),
        ));
        assert!(app.is_agent_busy());
        assert_eq!(app.busy_label(), Some("answering"));

        // The run ends in the document, and the badge follows it there.
        screen.tell(fixtures::Held::with(
            &one,
            Some(crate::engine::view::AgentState::Idle),
            Vec::new(),
        ));
        assert!(!app.is_agent_busy());
        assert_eq!(app.busy_label(), None);
    }

    /// An app whose chat holds more lines than its viewport shows, with the
    /// sub-agent panel focused: the two scrollables share one screen, and the
    /// wheel must keep serving the conversation behind the panel. One message
    /// long enough to wrap carries the overflow.
    fn scrollable_panel_app() -> App {
        use crate::chat::history_list::fixtures;

        let mut app = test_app();
        let wrapped = "word ".repeat(60);
        let (screen, chat) = fixtures::Screen::chat();
        app.chat = chat;
        screen.show(&[
            fixtures::user(1, &wrapped),
            fixtures::user(2, "and a follow-up below it"),
        ]);
        app.chat.set_viewport(3, 80);
        app.chat.rebuild_buffer();
        assert!(app.chat.scrollable(), "the wrapped history overflows");

        let mut sub = crate::agent_picker::agent_row::fixtures::agent("s1", "answering");
        sub.parent_id = Some("a1".into());
        app.sync_sub_agents(&[sub]);
        app.panel.focus();
        assert_eq!(focus::focus_of(&app), focus::Focus::SubAgents);
        app
    }

    /// The wheel scrolls the conversation while the panel holds the arrows:
    /// focus in the panel is not a reason for the chat to go inert, and the
    /// scroll back puts the viewport where it was.
    #[tokio::test]
    async fn the_wheel_scrolls_the_chat_while_the_panel_is_focused() {
        let mut app = scrollable_panel_app();
        let before = app.chat.chat_scroll().top_line();

        handle_input(&mut app, InputEvent::LogicScroll(1), &BusHandle::for_test());
        let scrolled = app.chat.chat_scroll().top_line();
        assert_ne!(scrolled, before, "the wheel moved the viewport");

        handle_input(
            &mut app,
            InputEvent::LogicScroll(-1),
            &BusHandle::for_test(),
        );
        assert_eq!(
            app.chat.chat_scroll().top_line(),
            before,
            "scrolling back restores the viewport"
        );
    }

    /// A session stuck on `starting ride…` (its start future never
    /// resolves) is cancelled the instant Ctrl-C arrives, without waiting on
    /// the daemon.
    #[tokio::test]
    async fn ctrl_c_cancels_a_session_that_never_opens() {
        let start = tokio::spawn(std::future::pending::<Result<App, String>>());
        let ctrl_c = ClientEvent::Input(InputEvent::Key(KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        )));
        let input: std::pin::Pin<Box<dyn futures::Stream<Item = ClientEvent> + Send>> =
            Box::pin(futures::stream::iter(vec![ctrl_c]));
        let mut bus = ClientBus::with_input(input);
        let mut shutdown = ShutdownSignal::new().expect("a signal listener");

        let ended = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            wait_for_session(start, &mut bus, &mut shutdown),
        )
        .await
        .expect("the splash stalled on a quit")
        .expect("a cancelled session is not an error");
        assert!(ended.is_none(), "Ctrl-C quits without a session");
    }

    /// A closed keyboard ends the splash just as Ctrl-C does.
    #[tokio::test]
    async fn a_closed_input_cancels_a_session_that_never_opens() {
        let start = tokio::spawn(std::future::pending::<Result<App, String>>());
        let empty: std::pin::Pin<Box<dyn futures::Stream<Item = ClientEvent> + Send>> =
            Box::pin(futures::stream::empty());
        let mut bus = ClientBus::with_input(empty);
        let mut shutdown = ShutdownSignal::new().expect("a signal listener");

        let ended = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            wait_for_session(start, &mut bus, &mut shutdown),
        )
        .await
        .expect("the splash stalled on a closed input")
        .expect("a cancelled session is not an error");
        assert!(ended.is_none(), "a closed input quits without a session");
    }
}
