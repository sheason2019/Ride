//! The terminal a TUI session owns: raw mode, the alternate screen, the
//! keyboard and mouse protocols, the writer thread, and the first frame.
//! Kept out of `app.rs` so the event loop stays about events, and so every
//! way a session ends shares one path that hands the terminal back.

use crate::channel_writer::ChannelWriter;
use crossterm::ExecutableCommand;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint};
use ratatui::widgets::Paragraph;
use std::error::Error;
use std::io::Write;
use std::io::stdout;

/// The terminal the client session renders into.
pub(crate) type SessionTerminal = Terminal<CrosstermBackend<ChannelWriter>>;

/// The writer thread's backpressure: how many byte batches still await the
/// terminal, counted down as each lands, so the frame loop can wait for the
/// fall to zero and read the count without a gap between the two.
pub(crate) struct WriterGate(pub(crate) tokio::sync::watch::Sender<usize>);

/// The client's first waits — daemon ensure, agent handshake, history —
/// render as a splash view instead of a blank screen.
pub(crate) fn draw_splash(terminal: &mut SessionTerminal) -> Result<(), Box<dyn Error>> {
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

/// Takes the terminal: raw mode, alternate screen, the writer thread.
/// Every caller owes the paired `leave_terminal`, on every exit path.
pub(crate) fn enter_terminal()
-> Result<(SessionTerminal, WriterGate, std::thread::JoinHandle<()>), Box<dyn Error>> {
    ride_kernel::host::StderrRedirect::install(&ride_kernel::host::RidePaths::default().tui_log());
    if let Err(err) = enable_raw_mode() {
        ride_kernel::host::StderrRedirect::restore_global();
        return Err(err.into());
    }
    // Raw mode is on from here: any failure before we return hands the
    // terminal back in the same order `leave_terminal` would use, so a
    // half-taken screen never strands someone in raw mode.
    match take_screen() {
        Ok(parts) => Ok(parts),
        Err(err) => {
            restore_after_failed_enter();
            Err(err)
        }
    }
}

/// The teardown for an enter that failed partway: closes a frame, pops the
/// input protocols and leaves whatever screen was taken, then drops raw
/// mode. Every step is best-effort — the error that brought us here is the
/// one that matters.
fn restore_after_failed_enter() {
    let mut stdout = stdout();
    let _ = stdout.write_all(b"\x1b[?2026l");
    let _ = stdout.execute(crossterm::event::PopKeyboardEnhancementFlags);
    let _ = stdout.write_all(b"\x1b[>4;0m");
    let _ = stdout.execute(DisableBracketedPaste);
    let _ = stdout.execute(DisableMouseCapture);
    let _ = stdout.execute(crossterm::cursor::SetCursorStyle::DefaultUserShape);
    let _ = stdout.execute(LeaveAlternateScreen);
    let _ = stdout.flush();
    let _ = disable_raw_mode();
    ride_kernel::host::StderrRedirect::restore_global();
}

/// Enters the alternate screen, sets the input protocols, and starts the
/// writer thread. Called only once raw mode is on.
fn take_screen()
-> Result<(SessionTerminal, WriterGate, std::thread::JoinHandle<()>), Box<dyn Error>> {
    let mut stdout = stdout();
    stdout.execute(EnableBracketedPaste)?;
    stdout.execute(EnterAlternateScreen)?;
    // Keyboard flags stack per screen (kitty protocol, enforced by Ghostty):
    // push them on the alternate screen, where `leave_terminal` pops them.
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
    stdout.execute(EnableMouseCapture)?;
    stdout.execute(crossterm::cursor::SetCursorStyle::SteadyBlock)?;
    stdout.flush()?;

    let (draw_tx, draw_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let pending = tokio::sync::watch::channel(0usize).0;
    let writer_handle = std::thread::Builder::new()
        .name("tui-writer".into())
        .spawn({
            let pending = pending.clone();
            move || {
                let mut stdout = std::io::stdout();
                while let Ok(bytes) = draw_rx.recv() {
                    let _ = stdout.write_all(&bytes);
                    let _ = stdout.flush();
                    pending.send_modify(|count| *count = count.saturating_sub(1));
                }
            }
        })?;

    let backend = CrosstermBackend::new(ChannelWriter::new(draw_tx, pending.clone()));
    let gate = WriterGate(pending);
    Ok((Terminal::new(backend)?, gate, writer_handle))
}

/// Hands the terminal back: closes an open sync frame, pops the input
/// protocols, leaves the alternate screen, stops the writer, drops raw mode.
/// Every step is attempted even if an earlier one failed — a failure in a
/// cosmetic sequence must not strand the terminal in raw mode.
pub(crate) fn leave_terminal(
    mut terminal: SessionTerminal,
    writer_handle: std::thread::JoinHandle<()>,
) -> Result<(), Box<dyn Error>> {
    let mut first: Option<Box<dyn Error>> = None;
    // Close a frame a draw may have left open: while `syncing` is set the
    // writer buffers everything, so the sequences below would never land.
    note(&mut first, terminal.backend_mut().write_all(b"\x1b[?2026l"));
    let pop = terminal
        .backend_mut()
        .execute(crossterm::event::PopKeyboardEnhancementFlags);
    if let Err(e) = pop
        && e.kind() != std::io::ErrorKind::Unsupported
    {
        note(&mut first, Err::<(), _>(e));
    }
    note(&mut first, terminal.backend_mut().write_all(b"\x1b[>4;0m"));
    note(
        &mut first,
        terminal.backend_mut().execute(DisableBracketedPaste),
    );
    note(
        &mut first,
        terminal.backend_mut().execute(DisableMouseCapture),
    );
    note(
        &mut first,
        terminal
            .backend_mut()
            .execute(crossterm::cursor::SetCursorStyle::DefaultUserShape),
    );
    note(
        &mut first,
        terminal.backend_mut().execute(LeaveAlternateScreen),
    );
    note(&mut first, terminal.show_cursor());
    note(&mut first, terminal.backend_mut().flush());
    drop(terminal);
    if writer_handle.join().is_err() {
        note(
            &mut first,
            Err::<(), Box<dyn Error>>("writer thread panicked".into()),
        );
    }
    note(&mut first, disable_raw_mode());
    ride_kernel::host::StderrRedirect::restore_global();
    match first {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Keeps the first error a teardown step reported; the rest are still tried.
fn note<T>(first: &mut Option<Box<dyn Error>>, result: Result<T, impl Into<Box<dyn Error>>>) {
    if let (Err(err), None) = (result, &mut *first) {
        *first = Some(err.into());
    }
}

/// The OS signals that end a session from outside: Ctrl-C, and on Unix the
/// SIGTERM a service manager sends. Both listeners are registered once and
/// reused across every iteration of the event loop — registering Ctrl-C
/// afresh each frame would drop a signal that arrives in the gap between the
/// frame's select and the next.
pub(crate) struct ShutdownSignal {
    #[cfg(unix)]
    int: tokio::signal::unix::Signal,
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
}

impl ShutdownSignal {
    pub(crate) fn new() -> Result<Self, Box<dyn Error>> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let int = signal(SignalKind::interrupt())?;
            let term = signal(SignalKind::terminate())?;
            Ok(Self { int, term })
        }
        #[cfg(not(unix))]
        {
            Ok(Self {})
        }
    }

    pub(crate) async fn wait(&mut self) {
        #[cfg(unix)]
        {
            tokio::select! {
                _ = self.int.recv() => {}
                _ = self.term.recv() => {}
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}
