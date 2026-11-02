use crossterm::ExecutableCommand;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, KeyCode,
    KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use futures::StreamExt;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint};
use ratatui::widgets::Paragraph;
use ride_ai::ContentBlock;
use ride_daemon::agents::{AgentInfo, ModelEntry};
use ride_daemon::commands::{self, MenuKind};
use ride_daemon::http::ApiError;
use ride_daemon::narrators::NarratorInfo;
use ride_daemon::{DaemonClient, Failure, StreamErrors};
use ride_runtime::slash::Slashed;
use std::io::stdout;
use std::time::Duration;

use super::bus::{ActionResult, BusHandle, ClientBus, ClientEvent, InputEvent, ReconnectOutcome};
use super::focus::{self, AppMode};
use super::model_selector::ModelSelector;
use super::resource_monitor::ResourceMonitor;
use super::rewind_picker::RewindPicker;
use super::ui;
use crate::agent_picker::AgentPicker;
use crate::ask::AskPanel;
use crate::channel_writer::ChannelWriter;
use crate::chat::Chat;
use crate::chat::help_card::HelpCard;
use crate::chat::mcp_card::McpCard;
use crate::composer::Composer;
use crate::disconnected::Disconnected;
use crate::inbox;
use crate::narrator_picker::NarratorPicker;
use crate::session::{SessionInfo, SessionKind};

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

    pub resources: ResourceMonitor,

    pub mode: AppMode,

    pub picker: AgentPicker,

    pub narrator_picker: NarratorPicker,

    pub rewind_picker: RewindPicker,

    pub model_selector: ModelSelector,

    pub ask: AskPanel,

    pub disconnected: Disconnected,

    /// Set when `client` is replaced so the terminal loop re-subscribes its
    /// watch receivers.
    rebind_streams: bool,

    /// The prompt a rewind in flight gives back to the composer once it lands.
    rewind_draft: Option<String>,

    /// The agent a command created, to switch to once the agent stream lists
    /// it.
    created: Option<(SessionKind, String)>,
}

impl App {
    fn new(client: DaemonClient, agent: Option<AgentInfo>) -> Self {
        // The working directory and branch are this machine's only: a remote
        // daemon's are not known here.
        let local = ride_daemon::is_loopback(client.url());
        let pending_model = agent.as_ref().and_then(|a| a.record.model.clone());
        let mut app = Self {
            chat: Chat::new(client.history()),
            client,
            session: agent.map(SessionInfo::Agent),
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
            resources: ResourceMonitor::new(),
            mode: AppMode::Chat,
            picker: AgentPicker::default(),
            narrator_picker: NarratorPicker::default(),
            rewind_picker: RewindPicker::default(),
            model_selector: ModelSelector::default(),
            ask: AskPanel::default(),
            disconnected: Disconnected::default(),
            rebind_streams: false,
            rewind_draft: None,
            created: None,
        };
        if app.session.is_none() {
            show_help_card(&mut app);
        }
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
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let (column, row) = (mouse.column as usize, mouse.row as usize);
                // A header a reader can fold: a thought's, or a tool card's.
                if !self.chat.click_thinking(column, row) {
                    self.chat.click_tool(column, row);
                }
            }
            _ => {}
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

    pub fn leave_rewind_picker(&mut self) {
        self.rewind_picker.close();
        self.mode = AppMode::Chat;
    }

    pub fn update_layout(&mut self, size: ratatui::layout::Size) {
        self.term_size = size;
        self.chat.set_story(
            self.session
                .as_ref()
                .is_some_and(|s| s.kind() == SessionKind::Narrator),
        );
        let queue_h = inbox::height(&self.chat.history().inbox());
        self.layout.msg_view_width = size.width.max(1) as usize;

        // A waiting question is answered where the composer stands: the
        // answer is the higher-priority input, so the panel takes its rows.
        let editor_h = if self.model_selector.is_open() {
            self.model_selector.height()
        } else if self.ask.is_open() {
            let cap = size
                .height
                .saturating_sub(ui::status_rows() + queue_h + 3)
                .max(3);
            self.ask.height(self.layout.msg_view_width, cap)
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
        self.client
            .set_following(self.chat.chat_scroll().is_following());
        self.chat.rebuild_buffer();
    }

    /// Whether a run or a send is in flight: what the spinner and the Esc
    /// interrupt go by. The listing's say-so alone lags the submit by a
    /// round trip, so the sends still on their way count too.
    pub fn is_agent_busy(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.busy()) || self.in_flight > 0
    }

    /// What the composer's badge says it is doing: the run the listing
    /// reports, else the send still on its way — "answering" from the
    /// moment the message leaves, before any listing agrees.
    pub fn busy_label(&self) -> Option<&'static str> {
        match &self.session {
            Some(session) if session.busy() => Some(session.state_label()),
            _ if self.in_flight > 0 => Some("answering"),
            _ => None,
        }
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
        let queue_h = inbox::height(&self.chat.history().inbox());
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
        let mut at = self.resources.next_refresh_at();
        if let Some(t) = self.composer.paste_burst.next_flush_at() {
            at = at.min(t);
        }
        if let Some((_, until)) = self.held_editor {
            // The beat's end must wake the loop, or nothing lets the
            // held height go.
            at = at.min(until);
        }
        if self.is_agent_busy() || self.disconnected.is_connecting() {
            at = at.min(std::time::Instant::now() + crate::loader::SPINNER_INTERVAL);
        }
        Some(at)
    }
}

/// The terminal the client session renders into.
type SessionTerminal = Terminal<CrosstermBackend<ChannelWriter>>;

/// The client's first waits — daemon ensure, agent handshake, history —
/// render as a splash view instead of a blank screen.
fn draw_splash(terminal: &mut SessionTerminal) -> Result<(), Box<dyn std::error::Error>> {
    terminal.draw(|frame| {
        let [_, mid, _] = ratatui::layout::Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(frame.area());
        frame.render_widget(
            Paragraph::new("starting ride…").alignment(Alignment::Center),
            mid,
        );
    })?;
    Ok(())
}

pub async fn run_connect(
    url: Option<String>,
    token: Option<String>,
    agent_ref: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut terminal, writer) = enter_terminal()?;
    let run = async {
        draw_splash(&mut terminal)?;
        let mut app = start_session(url, token, agent_ref).await?;
        run_terminal(&mut app, &mut terminal).await
    }
    .await;
    let left = leave_terminal(terminal, writer);
    run.and(left)
}

/// Connects and picks the agent to open: embedded daemon, agent handshake.
/// What the app shows then comes from the daemon's streams. A `token` the
/// daemon at `url` issued is what reaches it; without one, this machine's
/// key does.
async fn start_session(
    url: Option<String>,
    token: Option<String>,
    agent_ref: Option<&str>,
) -> Result<App, Box<dyn std::error::Error>> {
    // A URL is a complete destination; only no URL at all means this
    // machine's embedded daemon.
    let empty = url.as_deref().is_none_or(str::is_empty);
    let local = if empty {
        Some(ride_daemon::Daemon::embedded().await?)
    } else {
        None
    };
    let client = match (url, token) {
        (Some(url), Some(token)) if !url.is_empty() => DaemonClient::with_token(url, token),
        (url, _) => DaemonClient::connect(url.filter(|url| !url.is_empty()).or(local)),
    };
    let agent = resolve_agent(&client, agent_ref).await?;
    Ok(App::new(client, agent))
}

/// The model the domain runs one on when it names none.
fn default_model(models: &[ModelEntry]) -> Option<String> {
    models
        .iter()
        .find(|model| model.default)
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
) -> Result<Option<AgentInfo>, String> {
    let agents = first_told(client, client.agent_list(), |e| &e.agents).await?;
    let _ = first_told(client, client.models(), |e| &e.models).await?;
    let Some(reference) = agent_ref else {
        return Ok(None);
    };
    Ok(agents
        .into_iter()
        .find(|agent| agent.record.id == reference || agent.record.name == reference))
}

/// What `told` holds once the client has heard it, or why its stream, the
/// one `error` reads, broke off before then.
async fn first_told<T: Clone>(
    client: &DaemonClient,
    mut told: tokio::sync::watch::Receiver<Option<T>>,
    error: fn(&StreamErrors) -> &Option<Failure>,
) -> Result<T, String> {
    let mut errors = client.errors();
    tokio::select! {
        heard = told.wait_for(Option::is_some) => {
            heard.ok().and_then(|value| value.clone()).ok_or_else(|| "the client stopped".into())
        }
        broke = errors.wait_for(|errors| error(errors).is_some()) => {
            Err(broke
                .ok()
                .and_then(|errors| error(&errors).clone())
                .map(|failure| failure.to_string())
                .unwrap_or_default())
        }
    }
}

/// Takes the terminal: raw mode, alternate screen, the writer thread.
/// Every caller owes the paired `leave_terminal`, on every exit path.
fn enter_terminal()
-> Result<(SessionTerminal, std::thread::JoinHandle<()>), Box<dyn std::error::Error>> {
    let mut stdout = stdout();

    stdout.execute(EnableBracketedPaste)?;
    enable_raw_mode()?;

    stdout.execute(EnterAlternateScreen)?;
    // Keyboard flags stack per screen (kitty protocol, enforced by Ghostty):
    // push them on the alternate screen, where `leave_terminal` pops them.
    {
        use std::io::Write;
        stdout.write_all(b"\x1b[>4;0m")?;

        let push = stdout.execute(crossterm::event::PushKeyboardEnhancementFlags(
            crossterm::event::KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                | crossterm::event::KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
                | crossterm::event::KeyboardEnhancementFlags::REPORT_EVENT_TYPES,
        ));
        if let Err(e) = push
            && e.kind() != std::io::ErrorKind::Unsupported
        {
            return Err(e.into());
        }
    }
    stdout.execute(EnableMouseCapture)?;

    stdout.execute(crossterm::cursor::SetCursorStyle::SteadyBlock)?;
    {
        use std::io::Write;
        stdout.flush()?;
    }

    let (draw_tx, draw_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let writer_handle = std::thread::Builder::new()
        .name("tui-writer".into())
        .spawn(move || {
            use std::io::Write;
            let mut stdout = std::io::stdout();
            while let Ok(bytes) = draw_rx.recv() {
                let _ = stdout.write_all(&bytes);
                let _ = stdout.flush();
            }
        })?;

    let backend = CrosstermBackend::new(ChannelWriter::new(draw_tx));
    Ok((Terminal::new(backend)?, writer_handle))
}

/// Hands the terminal back: pops flags, leaves the alternate screen.
fn leave_terminal(
    mut terminal: SessionTerminal,
    writer_handle: std::thread::JoinHandle<()>,
) -> Result<(), Box<dyn std::error::Error>> {
    {
        use std::io::Write;

        if let Err(e) = terminal
            .backend_mut()
            .execute(crossterm::event::PopKeyboardEnhancementFlags)
            && e.kind() != std::io::ErrorKind::Unsupported
        {
            return Err(e.into());
        }
        terminal.backend_mut().write_all(b"\x1b[>4;0m")?;
        terminal.backend_mut().execute(DisableBracketedPaste)?;
        terminal.backend_mut().execute(DisableMouseCapture)?;
        terminal
            .backend_mut()
            .execute(crossterm::cursor::SetCursorStyle::DefaultUserShape)?;
        terminal.backend_mut().execute(LeaveAlternateScreen)?;
        terminal.show_cursor()?;
        terminal.backend_mut().flush()?;
    }
    drop(terminal);
    writer_handle.join().map_err(|_| "writer thread panicked")?;
    disable_raw_mode()?;
    Ok(())
}

async fn run_terminal(
    app: &mut App,
    terminal: &mut SessionTerminal,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut bus = ClientBus::new();
    let bus_handle = bus.handle();

    if let Some(session) = &app.session {
        app.client.select(session.id());
    } else {
        app.client.unselect();
    }
    let mut agent_list = app.client.agent_list();
    let mut narrator_list = app.client.narrator_list();
    let mut models = app.client.models();
    let mut menu = app.client.menu();
    let mut resources = app.client.resources();
    let mut history = app.client.history();
    let mut errors = app.client.errors();
    agent_list.mark_changed();
    narrator_list.mark_changed();
    models.mark_changed();
    menu.mark_changed();
    resources.mark_changed();
    history.mark_changed();
    errors.mark_changed();

    const FRAME_MIN: Duration = Duration::from_millis(16);
    let mut last_draw = std::time::Instant::now() - FRAME_MIN;
    let mut dirty = true;

    enum Wake {
        Event(Option<ClientEvent>),
        Agents,
        Narrators,
        Models,
        Menu,
        Resources,
        History,
        Errors,
        Animate,
    }

    let mut should_quit = false;

    let mut cached_size = terminal.size()?;

    while !should_quit {
        if app.rebind_streams {
            app.rebind_streams = false;
            agent_list = app.client.agent_list();
            narrator_list = app.client.narrator_list();
            models = app.client.models();
            menu = app.client.menu();
            resources = app.client.resources();
            history = app.client.history();
            errors = app.client.errors();
            agent_list.mark_changed();
            narrator_list.mark_changed();
            models.mark_changed();
            menu.mark_changed();
            resources.mark_changed();
            history.mark_changed();
            errors.mark_changed();
            dirty = true;
        }

        app.update_layout(cached_size);

        if dirty && last_draw.elapsed() >= FRAME_MIN {
            if ui::cursor_visible(app) {
                terminal.show_cursor()?;
            } else {
                terminal.hide_cursor()?;
            }
            terminal.draw(|frame| ui::draw(frame, app))?;
            last_draw = std::time::Instant::now();
            dirty = false;
        }

        let mut deadline = app.next_animation_at();
        if dirty {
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
            Ok(()) = narrator_list.changed() => Wake::Narrators,
            Ok(()) = models.changed() => Wake::Models,
            Ok(()) = menu.changed() => Wake::Menu,
            Ok(()) = resources.changed() => Wake::Resources,
            Ok(()) = history.changed() => Wake::History,
            Ok(()) = errors.changed() => Wake::Errors,
            _ = &mut anim_sleep => Wake::Animate,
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
                app.resources.maybe_refresh_local();
                // A busy agent carries clocks that read the moment — a
                // thought not yet given way, a call not yet answered — so
                // its list is laid out again on the spinner's frame.
                if app.is_agent_busy() {
                    app.chat.mark_dirty();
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
            Wake::Narrators => {
                app.release_held_editor();
                if let Some(narrators) = narrator_list.borrow_and_update().clone() {
                    show_narrators(app, narrators);
                }
                dirty = true;
            }
            Wake::Models => {
                models.borrow_and_update();
                if app.session.is_none() && app.chat.history().records().is_empty() {
                    show_help_card(app);
                }
                dirty = true;
            }
            Wake::Menu => {
                app.composer.menu = menu.borrow_and_update().clone();
                if app.session.is_none() && app.chat.history().records().is_empty() {
                    show_help_card(app);
                }
                dirty = true;
            }
            Wake::Resources => {
                if let Some(snapshot) = *resources.borrow_and_update() {
                    app.resources.apply_server(snapshot);
                }
                dirty = true;
            }
            Wake::History => {
                // The echo of a submit — or any history move at all, close
                // enough to one beat: the collapse lands in this frame
                // with what arrived, not a jump before it.
                app.release_held_editor();
                if let Some(generation) = app.client.take_latest_request() {
                    app.client.load_latest(generation);
                }
                if matches!(app.mode, AppMode::RewindPicker { .. }) {
                    show_rewind_targets(app);
                }
                sync_ask(app);
                dirty = true;
            }
            Wake::Errors => {
                let errs = errors.borrow_and_update().clone();
                if let Some(reason) = errs.daemon() {
                    app.disconnected.open(app.client.url(), reason.to_string());
                    app.mode = AppMode::Disconnected;
                } else if app.mode == AppMode::Disconnected && !app.disconnected.is_busy() {
                    app.disconnected.close();
                    app.mode = AppMode::Chat;
                }
                dirty = true;
            }
            Wake::Event(None) => break,
            Wake::Event(Some(ev)) => {
                if let ClientEvent::Input(InputEvent::Resize(w, h)) = &ev {
                    cached_size = ratatui::layout::Size::new(*w, *h);
                    // A held height belongs to the size it was frozen at.
                    app.release_held_editor();
                }

                let is_noop_mouse = matches!(&ev, ClientEvent::Input(InputEvent::Mouse(m))
                    if !matches!(m.kind, MouseEventKind::Down(MouseButton::Left)));
                if handle_client_event(app, ev, &bus_handle) {
                    should_quit = true;
                }
                dirty = !is_noop_mouse;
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
                    if commands::is_slash_line(&app.composer.core.input) {
                        return dispatch_slash(app, bus);
                    }
                    submit_chat(app, bus);
                }
                focus::Outcome::OpenAgentPicker => {
                    let current = app.session.as_ref();
                    app.picker.open(
                        current
                            .filter(|s| s.kind() == SessionKind::Agent)
                            .map(SessionInfo::id),
                    );
                    app.narrator_picker
                        .open(current.and_then(SessionInfo::narrator_id));
                    app.mode = if current.is_some_and(|s| s.kind().is_narrator()) {
                        AppMode::NarratorPicker
                    } else {
                        AppMode::AgentPicker
                    };
                }
                focus::Outcome::PickerSelect => {
                    let selected = app.picker.selected_agent_cloned();
                    app.leave_agent_picker();
                    if let Some(agent) = selected
                        && app.session.as_ref().map(SessionInfo::id)
                            != Some(agent.record.id.as_str())
                    {
                        switch_to_session(app, SessionInfo::Agent(agent));
                    }
                }
                focus::Outcome::NarratorSelect => {
                    let selected = app.narrator_picker.selected_narrator().cloned();
                    app.mode = AppMode::Chat;
                    if let Some(narrator) = selected
                        && app.session.as_ref().and_then(SessionInfo::narrator_id)
                            != Some(narrator.record.id.as_str())
                    {
                        switch_to_session(app, SessionInfo::Narrator(narrator));
                    }
                }
                focus::Outcome::ToggleSessionPicker => {
                    app.mode = match app.mode {
                        AppMode::AgentPicker => AppMode::NarratorPicker,
                        AppMode::NarratorPicker => AppMode::AgentPicker,
                        _ => app.mode,
                    };
                }
                focus::Outcome::PickerDeleteConfirm => handle_picker_delete(app, bus),
                focus::Outcome::PickerCreateAgent => request_create_agent(app, bus),
                focus::Outcome::ScrollUp => {
                    app.page_up();
                    load_older(app);
                }
                focus::Outcome::ScrollDown => {
                    app.page_down();
                    load_older(app);
                }
                focus::Outcome::ScrollLines(delta) => {
                    app.scroll_messages_by_lines(delta);
                    load_older(app);
                }
                focus::Outcome::ToggleThinking => app.chat.toggle_thinking(),
                focus::Outcome::ToggleTools => app.chat.toggle_tool(),
                focus::Outcome::RewindSelect => handle_rewind_confirm(app, bus),
                focus::Outcome::LeavePicker(to) => app.mode = to,
                focus::Outcome::ModelSelect => handle_model_select(app, bus),
                focus::Outcome::SubmitAnswer => submit_answer(app, bus),
                focus::Outcome::Interrupt => request_interrupt(app, bus),
                focus::Outcome::TakeBack => request_take_back(app, bus),
                focus::Outcome::Reconnect { url, secret } => {
                    request_reconnect(app, url, secret, bus);
                }
                focus::Outcome::ArmEsc => app.pending_esc = true,
                focus::Outcome::Failed(e) => app.set_client_error(e),
                focus::Outcome::Continue => {}
            }
        }
        InputEvent::Paste(text) => match focus::focus_of(app) {
            focus::Focus::Disconnected => app.disconnected.paste(&text),
            focus::Focus::AgentPicker | focus::Focus::NarratorPicker => {}
            focus::Focus::Ask => app.ask.paste(&text),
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
                focus::Focus::ModelSelector | focus::Focus::Editor | focus::Focus::Ask
            ) {
                app.handle_mouse(mouse);
                load_older(app);
            }
        }
        InputEvent::LogicScroll(delta) => {
            if matches!(
                focus::focus_of(app),
                focus::Focus::ModelSelector | focus::Focus::Editor | focus::Focus::Ask
            ) {
                app.scroll_messages_by_lines(delta);
                load_older(app);
            }
        }
        InputEvent::Resize(_, _) => {}
    }
    false
}

/// The workspace's agents as they now are: the current one follows its
/// changes, or is left for another once it is gone.
fn show_agents(app: &mut App, agents: Vec<AgentInfo>) {
    app.picker.sync(&agents);
    if let Some(SessionInfo::Agent(agent)) = &app.session {
        let current_id = agent.record.id.clone();
        match app.picker.agent(&current_id) {
            Some(current) => app.session = Some(SessionInfo::Agent(current.clone())),
            None if app.created.as_ref() != Some(&(SessionKind::Agent, current_id.clone())) => {
                let next = app
                    .picker
                    .selected_agent_cloned()
                    .or_else(|| app.picker.rows().first().map(|row| row.agent.clone()));
                match next {
                    Some(next) => switch_to_session(app, SessionInfo::Agent(next)),
                    None => enter_new_agent(app),
                }
            }
            None => {}
        }
    }
    switch_to_created(app);
}

/// Narrators follow their own listing; agent updates never replace it.
fn show_narrators(app: &mut App, narrators: Vec<NarratorInfo>) {
    app.narrator_picker.sync(&narrators);
    if let Some(session) = &app.session
        && session.kind().is_narrator()
    {
        let current_id = session.narrator_id().unwrap_or_default().to_string();
        let kind = session.kind();
        let created_here = app.created.as_ref() == Some(&(kind, current_id.clone()));
        match app.narrator_picker.narrator(&current_id) {
            Some(current) => app.session = Some(SessionInfo::Narrator(current.clone())),
            None if !created_here => match app.narrator_picker.selected_narrator().cloned() {
                Some(next) => switch_to_session(app, SessionInfo::Narrator(next)),
                None => {
                    enter_new_agent(app);
                    app.mode = AppMode::NarratorPicker;
                }
            },
            None => {}
        }
    }
    switch_to_created(app);
}

fn handle_action(app: &mut App, act: ActionResult) {
    match act {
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
                let latest = app.picker.agent(&agent.record.id).cloned().unwrap_or(agent);
                switch_to_session(app, SessionInfo::Agent(latest));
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
            if app.session.as_ref().map(SessionInfo::id) == Some(session_id.as_str())
                && let Err(err) = result
            {
                app.set_client_error(format!("interrupt failed: {err}"));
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
        ActionResult::SessionSlashed { session_id, result } => {
            if let Some(session) = app
                .session
                .as_ref()
                .filter(|session| session.id() == session_id)
            {
                let kind = session.kind();
                handle_slashed(app, kind, result);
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
        ActionResult::Answered { session_id, result } => {
            // The answer is off this client's hands, whatever the daemon
            // said about it.
            app.in_flight = app.in_flight.saturating_sub(1);
            if app.session.as_ref().map(SessionInfo::id) == Some(session_id.as_str()) {
                if let Err(err) = result {
                    // The question can still be waiting — answered nowhere
                    // else, or dropped between the send and this — so the
                    // panel lets the user try again.
                    app.set_client_error(format!("answer failed: {err}"));
                    app.ask.retry();
                }
            }
        }
        ActionResult::Reloaded(result) => match result {
            Ok(models) => {
                let summary = ModelEntry::summary(&models);
                app.last_error = Some(format!("reloaded config.json: {summary}"));
            }
            Err(err) => app.set_client_error(format!("/reload failed: {err}")),
        },
        ActionResult::Mcp(result) => match result {
            Ok(config) => {
                app.last_error = None;
                app.chat.show_mcp(McpCard::of(&config.mcp));
            }
            Err(err) => app.set_client_error(format!("/mcp failed: {err}")),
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
            let latest = app.picker.agent(&agent.record.id).cloned().unwrap_or(agent);
            switch_to_session(app, SessionInfo::Agent(latest));
        }
        ActionResult::AgentCreated(Err(err)) => {
            if !app.picker.apply_create_error(&err) {
                app.set_client_error(format!("create failed: {err}"));
            }
        }
        ActionResult::Reconnected(outcome) => match outcome {
            ReconnectOutcome::Connected { client, session } => {
                if let Some(ref current) = session {
                    client.select(current.id());
                    if let Some(model) = current.model() {
                        app.pending_model = Some(model.to_string());
                    }
                } else {
                    client.unselect();
                    app.pending_model = None;
                }
                app.chat = Chat::new(client.history());
                app.client = client;
                app.session = session;
                // The machine's cwd and branch are only the local daemon's.
                let local = ride_daemon::is_loopback(app.client.url());
                app.cwd_display = if local { cwd_display() } else { String::new() };
                app.git_branch = if local { git_branch() } else { None };
                app.picker = AgentPicker::default();
                app.narrator_picker = NarratorPicker::default();
                app.model_selector = Default::default();
                app.ask = AskPanel::default();
                app.rewind_picker = Default::default();
                app.rebind_streams = true;
                app.rewind_draft = None;
                app.last_error = None;
                app.created = None;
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
    let preferred = app.session.as_ref().map(|s| (s.kind(), s.id().to_string()));
    bus.push_action(async move {
        let client = match secret {
            Some(secret) => match DaemonClient::login(&url, &secret).await {
                Ok(token) => DaemonClient::with_token(url.clone(), token),
                Err(err) => {
                    return ActionResult::Reconnected(ReconnectOutcome::Failed {
                        url,
                        reason: err.to_string(),
                    });
                }
            },
            None => match DaemonClient::probe(&url, None).await {
                Ok(()) => DaemonClient::new(url.clone()),
                Err(err) if err.status() == Some(401) => {
                    return ActionResult::Reconnected(ReconnectOutcome::NeedSecret { url });
                }
                Err(err) => {
                    return ActionResult::Reconnected(ReconnectOutcome::Failed {
                        url,
                        reason: err.to_string(),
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
    preferred: Option<(SessionKind, String)>,
) -> Result<Option<SessionInfo>, String> {
    match preferred {
        Some((SessionKind::Narrator, id)) => {
            let _ = first_told(client, client.models(), |e| &e.models).await?;
            let narrators = first_told(client, client.narrator_list(), |e| &e.narrators).await?;
            Ok(narrators
                .into_iter()
                .find(|c| c.record.id == id)
                .map(SessionInfo::Narrator))
        }
        Some((SessionKind::Agent, id)) => Ok(resolve_agent(client, Some(&id))
            .await?
            .map(SessionInfo::Agent)),
        None => Ok(resolve_agent(client, None).await?.map(SessionInfo::Agent)),
    }
}

fn handle_slashed(app: &mut App, kind: SessionKind, result: Result<Slashed, ApiError>) {
    let draft = app.rewind_draft.take();
    match result {
        Ok(Slashed::Sent) => app.last_error = None,
        Ok(Slashed::Created(id)) => {
            app.last_error = None;
            app.created = Some((kind, id));
            switch_to_created(app);
        }
        Ok(Slashed::Done) => {
            app.last_error = None;
            if let Some(draft) = draft {
                app.composer.set_text(draft);
            }
        }
        Err(err) => app.set_client_error(err),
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
                let content = match content_of(&submitted, &staged) {
                    Ok(content) => content,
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
                    .start_agent("", model.as_deref(), None, content)
                    .await
                {
                    Ok(agent) => agent,
                    Err(err) => {
                        return ActionResult::Chat {
                            agent_id: String::new(),
                            created: None,
                            result: Err(err.to_string()),
                        };
                    }
                };
                let agent_id = created.record.id.clone();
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
    let content = content_of(&submitted, staged)?;
    client
        .prompts
        .chat(agent_id, &content)
        .await
        .map_err(|e| e.to_string())?;
    // The append the send made stands in this client's copy of the
    // conversation: the inbox shows it now, not when the daemon first
    // speaks of it.
    client.refresh_pending(agent_id);
    crate::composer::attachments::cleanup_temps(staged);
    Ok(())
}

/// The user's message as the blocks the daemon reads: its words, then each
/// staged image.
fn content_of(
    submitted: &str,
    staged: &[crate::composer::attachments::StagedAttachment],
) -> Result<Vec<ContentBlock>, String> {
    let images = crate::composer::attachments::payloads(staged).map_err(|e| e.to_string())?;
    Ok(ride_runtime::prompt_blocks(submitted, &images))
}

fn request_interrupt(app: &App, bus: &BusHandle) {
    let Some(session) = &app.session else {
        return;
    };
    let client = app.client.clone();
    let agent_id = session.id().to_string();
    let result_for = agent_id.clone();
    bus.push_call(
        async move { client.prompts.interrupt(&agent_id).await },
        move |result| ActionResult::Interrupt {
            session_id: result_for,
            result,
        },
    );
}

/// Sends the ask panel's answers for the question it holds, the same command
/// path every client action takes. The panel keeps its question — with the
/// answer on its way — until the live state moves on from it.
fn submit_answer(app: &mut App, bus: &BusHandle) {
    let Some(session) = &app.session else {
        return;
    };
    let question = app.ask.id().to_string();
    let answers = app.ask.answers();
    let client = app.client.clone();
    let agent_id = session.id().to_string();
    let result_for = agent_id.clone();
    app.ask.sent();
    app.last_error = None;
    // An answer is a send too: it spins from the submit until the daemon
    // takes it.
    app.in_flight += 1;
    bus.push_call(
        async move { client.prompts.answer(&agent_id, &question, &answers).await },
        move |result| ActionResult::Answered {
            session_id: result_for,
            result,
        },
    );
}

/// Follows the waiting question: the panel opens when the live state names
/// one and the row that asked it has arrived, keeps its place while the same
/// one waits, and closes when it is answered, skipped or gone.
fn sync_ask(app: &mut App) {
    let history = app.chat.history();
    let waiting = crate::ask::waiting(&history);
    app.ask.sync(waiting);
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
        async move {
            let result = client.prompts.withdraw(&agent_id).await;
            // The removal the withdraw made stands in this client's copy of
            // the conversation: the inbox loses the line now.
            client.refresh_pending(&agent_id);
            result
        },
        move |result| ActionResult::Withdrew {
            session_id: result_for,
            result,
        },
    );
}

/// Runs `line` as a command on the current agent.
fn send_slash(app: &App, line: String, bus: &BusHandle) {
    let Some(session) = &app.session else {
        return;
    };
    let client = app.client.clone();
    let agent_id = session.id().to_string();
    bus.push_action(async move {
        let result = client.prompts.slash(&agent_id, &line).await;
        ActionResult::SessionSlashed {
            session_id: agent_id,
            result,
        }
    });
}

fn handle_rewind_confirm(app: &mut App, bus: &BusHandle) {
    let fork = matches!(app.mode, AppMode::RewindPicker { fork: true });
    let picked = app.rewind_picker.selected_id();
    let draft = app.rewind_picker.selected_body();
    app.leave_rewind_picker();
    let Some(record) = picked else {
        return;
    };
    if fork {
        send_slash(app, format!("/fork {record}"), bus);
    } else {
        app.rewind_draft = draft;
        send_slash(app, format!("/rewind {record}"), bus);
    }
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
                    let result = client.prompts.set_model(&agent_id, &model).await;
                    ActionResult::ModelSet {
                        session_id: agent_id,
                        result,
                    }
                });
            }
        }
        None => {
            app.pending_model = Some(model);
            if app.chat.history().records().is_empty() {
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
    let Some(answer) = app.composer.menu.answer(&raw, app.composer.slash_selected) else {
        app.set_client_error("Unknown command. Type /help for the list.");
        app.composer.clear();
        return false;
    };
    let Some(kind) = answer.kind else {
        app.set_client_error("Unknown command. Type /help for the list.");
        app.composer.clear();
        return false;
    };
    let line = answer.line.clone();
    app.composer.push_history(&line);
    app.composer.clear();
    // A command's submit collapses the editor the same way a message's
    // does; its height holds the same beat.
    app.hold_editor_height(std::time::Instant::now());

    match kind {
        MenuKind::Exit => return true,
        MenuKind::Help => show_help_card(app),
        MenuKind::Reload => {
            let client = app.client.clone();
            bus.push_call(
                async move { client.agents.reload().await },
                ActionResult::Reloaded,
            );
        }
        MenuKind::Mcp => {
            let client = app.client.clone();
            bus.push_call(
                async move { client.agents.config().await },
                ActionResult::Mcp,
            );
        }
        MenuKind::New if app.session.as_ref().is_some_and(|s| s.kind().is_narrator()) => {
            app.set_client_error("Story creation is not available in the TUI yet. Use the GUI.");
        }
        MenuKind::New if answer.args.is_empty() => enter_new_agent(app),
        MenuKind::Rewind | MenuKind::Fork if answer.args.is_empty() && app.session.is_some() => {
            app.mode = AppMode::RewindPicker {
                fork: kind == MenuKind::Fork,
            };
            show_rewind_targets(app);
        }
        MenuKind::Models if answer.args.is_empty() => match app.client.models().borrow().clone() {
            Some(models) => {
                app.last_error = None;
                let current = app.current_model();
                app.model_selector.open(models, current.as_deref());
            }
            None => app.set_client_error("The models are not read yet."),
        },
        MenuKind::Models if app.session.is_none() => {
            if let Some(model) = ride_runtime::slash::first_arg(&answer.args) {
                app.pending_model = Some(model.to_string());
                if app.chat.history().records().is_empty() {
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
        async move { client.agents.delete(&agent_id).await },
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
        ActionResult::AgentCreated(client.agents.create(&name, model.as_deref(), None).await)
    });
}

fn enter_new_agent(app: &mut App) {
    if let Some(current) = &app.session
        && let Some(model) = current.model()
    {
        app.pending_model = Some(model.to_string());
    }
    app.client.unselect();
    app.session = None;
    app.chat.reset();
    app.ask.close();
    app.rewind_draft = None;

    app.composer.core.history.clear();
    app.composer.reset_history_nav();
    app.last_error = None;
    app.created = None;
    // What this view's sends still owe the daemon does not follow it into
    // another conversation.
    app.in_flight = 0;
    show_help_card(app);
}

fn switch_to_session(app: &mut App, session: SessionInfo) {
    app.client.select(session.id());
    if let Some(model) = session.model() {
        app.pending_model = Some(model.to_string());
    }
    app.session = Some(session);
    app.chat.reset();
    // The next session's own waiting question opens with its history; this
    // one's must not linger over it.
    app.ask.close();
    app.rewind_draft = None;

    app.composer.core.history.clear();
    app.composer.reset_history_nav();
    app.last_error = None;
    app.created = None;
    app.in_flight = 0;
}

/// Switches to the agent a command created, once the agent stream lists it.
fn switch_to_created(app: &mut App) {
    let listed = app.created.as_ref().and_then(|(kind, id)| match kind {
        SessionKind::Agent => app.picker.agent(id).cloned().map(SessionInfo::Agent),
        SessionKind::Narrator => app
            .narrator_picker
            .narrator(id)
            .cloned()
            .map(SessionInfo::Narrator),
    });
    if let Some(session) = listed {
        switch_to_session(app, session);
    }
}

/// Offers the targets the domain says a cut may begin at.
fn show_rewind_targets(app: &mut App) {
    let Some(id) = app.session.as_ref().map(|session| session.id().to_string()) else {
        app.leave_rewind_picker();
        return;
    };
    let targets = app.client.prompts.rewind_targets(&id);
    if targets.is_empty() {
        app.leave_rewind_picker();
        app.set_client_error("No user messages to go back to.");
        return;
    }
    app.rewind_picker.open_targets(&targets);
}

/// Asks for the records before the first one held, once the chat is
/// scrolled to the top of them.
fn load_older(app: &App) {
    if app.chat.at_top() {
        app.client.load_older();
    }
}

#[cfg(test)]
pub(crate) fn test_app() -> App {
    let mut agent =
        crate::agent_picker::agent_row::fixtures::agent("a1", ride_runtime::Status::Idle);
    agent.record.name = "alice".into();
    let mut app = App::new(DaemonClient::new("http://127.0.0.1:9"), Some(agent));
    app.cwd_display = String::new();
    app.git_branch = None;
    app
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_picker::agent_row::fixtures::agent;
    use ride_runtime::Status;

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
        let Some(SessionInfo::Agent(agent)) = app.session.as_mut() else {
            panic!("expected agent")
        };
        agent.status = Status::Answering;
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

    #[test]
    fn a_submit_holds_the_editor_height_one_beat() {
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
            ActionResult::SessionSlashed {
                session_id,
                result: Err(ApiError::Other("boom".into())),
            },
        );
        assert_eq!(app.last_error.as_deref(), Some("boom"));

        app.mode = AppMode::RewindPicker { fork: false };
        show_rewind_targets(&mut app);
        assert_eq!(
            app.last_error.as_deref(),
            Some("No user messages to go back to.")
        );
        assert_eq!(app.mode, AppMode::Chat);

        let session_id = app.session.as_ref().unwrap().id().to_string();
        handle_action(
            &mut app,
            ActionResult::Interrupt {
                session_id,
                result: Err(ApiError::Other("timeout".into())),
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
    async fn mcp_is_answered_here_from_the_config() {
        let mut app = test_app();
        let bus = BusHandle::for_test();
        app.composer.core.input = "/mcp".into();

        assert!(!dispatch_slash(&mut app, &bus));
        assert_eq!(bus.pending_actions(), 1);

        let mut config = ride_runtime::RideConfig::default();
        config.mcp.servers.insert(
            "fs".into(),
            ride_runtime::config::McpServer {
                enabled: true,
                transport: ride_runtime::config::McpTransport::Stdio {
                    command: "npx".into(),
                    args: vec!["-y".into(), "@mcp/fs".into()],
                    env: Default::default(),
                },
            },
        );
        handle_action(&mut app, ActionResult::Mcp(Ok(config)));
        assert!(app.last_error.is_none());
        app.update_layout(ratatui::layout::Size::new(80, 40));
        assert!(app.chat.history_list().total_lines() > 0);

        handle_action(
            &mut app,
            ActionResult::Mcp(Err(ApiError::Other("offline".into()))),
        );
        assert_eq!(app.last_error.as_deref(), Some("/mcp failed: offline"));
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

    #[tokio::test]
    async fn a_landed_rewind_gives_its_prompt_back_to_the_editor() {
        let mut app = test_app();
        let bus = BusHandle::for_test();
        app.rewind_draft = Some("try again".into());

        let session_id = app.session.as_ref().unwrap().id().to_string();
        handle_action(
            &mut app,
            ActionResult::SessionSlashed {
                session_id,
                result: Ok(Slashed::Done),
            },
        );
        assert_eq!(app.composer.core.input, "try again");
        assert_eq!(
            bus.pending_actions(),
            0,
            "the agent stream brings the history"
        );
    }

    #[tokio::test]
    async fn a_created_agent_is_switched_to_once_the_stream_lists_it() {
        let mut app = test_app();
        let Some(SessionInfo::Agent(current)) = app.session.clone() else {
            panic!("expected agent")
        };
        let listed = vec![current];
        show_agents(&mut app, listed.clone());
        let created = Ok(Slashed::Created("b1".into()));
        let session_id = app.session.as_ref().unwrap().id().to_string();
        handle_action(
            &mut app,
            ActionResult::SessionSlashed {
                session_id,
                result: created,
            },
        );
        assert_eq!(app.session.as_ref().unwrap().id(), "a1", "not listed yet");

        let b1 = agent("b1", Status::Idle);
        show_agents(&mut app, [listed, vec![b1]].concat());
        assert_eq!(app.session.as_ref().unwrap().id(), "b1");
    }

    #[tokio::test]
    async fn a_picker_created_agent_opens_its_empty_conversation() {
        let mut app = test_app();
        app.mode = AppMode::AgentPicker;
        app.picker.open(Some("a1"));
        app.picker.open_create();

        handle_action(
            &mut app,
            ActionResult::AgentCreated(Ok(agent("b1", Status::Idle))),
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
            ActionResult::AgentCreated(Err(ApiError::Other("name taken".into()))),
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
        let others = vec![agent("b1", Status::Idle)];
        show_agents(&mut app, others);
        assert_eq!(app.session.as_ref().unwrap().id(), "b1");
    }

    #[tokio::test]
    async fn a_change_to_the_current_agent_updates_it() {
        let mut app = test_app();
        let mut renamed = agent("a1", Status::Answering);
        renamed.record.name = "alicia".into();

        show_agents(&mut app, vec![renamed]);
        assert_eq!(app.session.as_ref().unwrap().name(), "alicia");
        assert!(app.is_agent_busy());
        assert!(app.picker.agent("a1").is_some());
    }

    #[tokio::test]
    async fn new_session_stays_unattached_until_prompt_or_pick() {
        let mut app = App::new(DaemonClient::new("http://127.0.0.1:9"), None);
        assert!(app.session.is_none());

        let others = vec![agent("b1", Status::Idle)];
        show_agents(&mut app, others);
        assert!(
            app.session.is_none(),
            "agent list snapshot does not auto-open the first agent on new session page"
        );
    }

    #[tokio::test]
    async fn tab_switches_selectors_and_opens_an_existing_narrator() {
        use crate::narrator_picker::fixtures::narrator;
        let mut app = test_app();
        let bus = BusHandle::for_test();
        show_agents(&mut app, vec![agent("a1", Status::Idle)]);
        show_narrators(&mut app, vec![narrator("c1")]);
        let press = |app: &mut App, code| {
            handle_input(
                app,
                InputEvent::Key(KeyEvent::new(code, KeyModifiers::NONE)),
                &bus,
            )
        };
        press(&mut app, KeyCode::Left);
        assert_eq!(app.mode, AppMode::AgentPicker);
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.mode, AppMode::NarratorPicker);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.mode, AppMode::Chat);
        assert!(matches!(&app.session, Some(SessionInfo::Narrator(c)) if c.record.id == "c1"));
        assert_eq!(app.current_model().as_deref(), Some("test-model"));
        press(&mut app, KeyCode::Left);
        assert_eq!(app.mode, AppMode::NarratorPicker);
        press(&mut app, KeyCode::BackTab);
        assert_eq!(app.mode, AppMode::AgentPicker);
        press(&mut app, KeyCode::Enter);
        assert!(matches!(&app.session, Some(SessionInfo::Agent(a)) if a.record.id == "a1"));
        assert_eq!(
            bus.pending_actions(),
            0,
            "selecting does not create anything"
        );
    }

    #[tokio::test]
    async fn narrator_updates_are_independent_and_removal_leaves_its_history() {
        use crate::narrator_picker::fixtures::narrator;
        let mut app = test_app();
        switch_to_session(&mut app, SessionInfo::Narrator(narrator("c1")));
        show_agents(&mut app, vec![]);
        assert_eq!(app.session.as_ref().unwrap().id(), "c1");
        let mut renamed = narrator("c1");
        renamed.record.name = "Sophy".into();
        renamed.status = Status::Answering;
        show_narrators(&mut app, vec![renamed]);
        assert_eq!(app.session.as_ref().unwrap().name(), "Sophy");
        assert!(app.is_agent_busy());
        show_narrators(&mut app, vec![]);
        assert!(app.session.is_none());
        assert_eq!(app.mode, AppMode::NarratorPicker);
        assert!(!app.is_agent_busy());
    }

    #[tokio::test]
    async fn narrator_commands_use_the_current_runtime_but_new_is_not_offered() {
        use crate::narrator_picker::fixtures::narrator;
        let mut app = test_app();
        let bus = BusHandle::for_test();
        app.composer.menu.items.push(commands::MenuItem {
            name: "new".into(),
            usage: "/new [name]".into(),
            description: "Create a new agent".into(),
            kind: commands::MenuKind::New,
        });
        switch_to_session(&mut app, SessionInfo::Narrator(narrator("c1")));
        for line in ["/new", "/new other"] {
            app.composer.core.input = line.into();
            dispatch_slash(&mut app, &bus);
            assert!(app.last_error.as_deref().unwrap().contains("GUI"));
            assert_eq!(bus.pending_actions(), 0);
            assert_eq!(app.session.as_ref().unwrap().id(), "c1");
        }
        request_interrupt(&app, &bus);
        request_take_back(&app, &bus);
        send_slash(&app, "/models other-model".into(), &bus);
        app.composer.core.input = "hello".into();
        submit_chat(&mut app, &bus);
        assert_eq!(
            bus.pending_actions(),
            4,
            "all existing runtime operations are queued"
        );
    }

    #[tokio::test]
    async fn a_narrator_fork_follows_its_listing_and_stale_commands_are_ignored() {
        use crate::narrator_picker::fixtures::narrator;
        let mut app = test_app();
        switch_to_session(&mut app, SessionInfo::Narrator(narrator("c1")));
        show_narrators(&mut app, vec![narrator("c1")]);
        handle_action(
            &mut app,
            ActionResult::SessionSlashed {
                session_id: "c1".into(),
                result: Ok(Slashed::Created("c2".into())),
            },
        );
        assert_eq!(app.created, Some((SessionKind::Narrator, "c2".into())));
        show_agents(&mut app, vec![agent("a1", Status::Idle)]);
        assert_eq!(app.session.as_ref().unwrap().id(), "c1");
        show_narrators(&mut app, vec![narrator("c1"), narrator("c2")]);
        assert!(matches!(&app.session, Some(SessionInfo::Narrator(c)) if c.record.id == "c2"));
        handle_action(
            &mut app,
            ActionResult::SessionSlashed {
                session_id: "c1".into(),
                result: Err(ApiError::Other("late error".into())),
            },
        );
        assert!(app.last_error.is_none());
    }
}
