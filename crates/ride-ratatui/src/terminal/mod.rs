//! Terminal RAII guard (raw mode, alternate screen, Kitty keyboard,
//! bracketed paste, mouse capture), panic restoration, and event stream.

pub mod input;
pub mod paste_burst;

use std::io::{BufWriter, Stdout, Write, stdout};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::ExecutableCommand;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event as CtEvent, EventStream, KeyEventKind, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use futures::stream::{Stream, StreamExt};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ride_kernel::host::{RidePaths, StderrRedirect};

pub use input::HostInput;
pub use paste_burst::PasteBurst;

static PANIC_HOOK_ONCE: Once = Once::new();
static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);

fn install_panic_hook() {
    PANIC_HOOK_ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if TERMINAL_ACTIVE.swap(false, Ordering::SeqCst) {
                restore_stdout_best_effort();
                StderrRedirect::restore_global();
            }
            prev(info);
        }));
    });
}

fn restore_stdout_best_effort() {
    let mut out = stdout();
    let _ = out.write_all(b"\x1b[?2026l");
    let _ = out.execute(PopKeyboardEnhancementFlags);
    let _ = out.execute(DisableMouseCapture);
    let _ = out.execute(DisableBracketedPaste);
    let _ = out.execute(crossterm::cursor::Show);
    let _ = out.execute(LeaveAlternateScreen);
    let _ = out.flush();
    let _ = disable_raw_mode();
}

/// RAII wrapper around raw mode + alternate screen + input protocols.
pub struct TerminalSession {
    terminal: Terminal<CrosstermBackend<BufWriter<Stdout>>>,
    stderr_redirect: StderrRedirect,
    active: bool,
}

impl TerminalSession {
    pub fn enter() -> std::io::Result<Self> {
        install_panic_hook();
        let stderr_redirect = StderrRedirect::to_file(&RidePaths::default().tui_log());
        if let Err(err) = enable_raw_mode() {
            drop(stderr_redirect);
            return Err(err);
        }
        TERMINAL_ACTIVE.store(true, Ordering::SeqCst);

        if let Err(err) = setup_screen() {
            TERMINAL_ACTIVE.store(false, Ordering::SeqCst);
            restore_stdout_best_effort();
            drop(stderr_redirect);
            return Err(err);
        }

        let backend = CrosstermBackend::new(BufWriter::with_capacity(16 * 1024, stdout()));
        match Terminal::new(backend) {
            Ok(terminal) => Ok(Self {
                terminal,
                stderr_redirect,
                active: true,
            }),
            Err(err) => {
                TERMINAL_ACTIVE.store(false, Ordering::SeqCst);
                restore_stdout_best_effort();
                drop(stderr_redirect);
                Err(err)
            }
        }
    }

    pub fn draw<F>(&mut self, render: F) -> std::io::Result<()>
    where
        F: FnOnce(&mut ratatui::Frame),
    {
        let _ = self.terminal.backend_mut().write_all(b"\x1b[?2026h");
        let res = self.terminal.draw(render).map(|_| ());
        let _ = self.terminal.backend_mut().write_all(b"\x1b[?2026l");
        let _ = self.terminal.backend_mut().flush();
        res
    }

    /// Leaves raw mode and the alternate screen while keeping `stderr`
    /// redirected to `<home>/logs/tui.log` so embedded-central and runtime
    /// shutdown tasks cannot bleed logs onto the TTY after exit.
    pub fn leave(mut self) -> std::io::Result<()> {
        self.restore(false)
    }

    fn restore(&mut self, restore_stderr: bool) -> std::io::Result<()> {
        if !self.active {
            return Ok(());
        }
        self.active = false;
        TERMINAL_ACTIVE.store(false, Ordering::SeqCst);
        let _ = self.terminal.show_cursor();
        let _ = self.terminal.backend_mut().flush();
        restore_stdout_best_effort();
        if restore_stderr {
            self.stderr_redirect.restore();
        } else {
            self.stderr_redirect.disarm();
        }
        Ok(())
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = self.restore(true);
    }
}

fn setup_screen() -> std::io::Result<()> {
    let mut out = stdout();
    out.execute(EnterAlternateScreen)?;
    out.execute(Clear(ClearType::All))?;
    out.execute(EnableBracketedPaste)?;
    out.execute(EnableMouseCapture)?;
    if let Err(err) = out.execute(PushKeyboardEnhancementFlags(
        KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
            | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
            | KeyboardEnhancementFlags::REPORT_EVENT_TYPES,
    )) && err.kind() != std::io::ErrorKind::Unsupported
    {
        return Err(err);
    }
    out.flush()
}

/// Crossterm input stream filtering transient `EINTR` and mapping events to [`HostInput`].
pub fn crossterm_inputs() -> impl Stream<Item = HostInput> + Send + 'static {
    EventStream::new()
        .take_while(|ev| {
            futures::future::ready(
                ev.is_ok()
                    || ev
                        .as_ref()
                        .err()
                        .is_some_and(|err| err.kind() == std::io::ErrorKind::Interrupted),
            )
        })
        .filter_map(|ev| async move {
            match ev {
                Ok(CtEvent::Key(key))
                    if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
                {
                    Some(HostInput::Key(key))
                }
                Ok(CtEvent::Paste(text)) => Some(HostInput::Paste(text)),
                Ok(CtEvent::Mouse(mouse)) => Some(HostInput::Mouse(mouse)),
                Ok(CtEvent::Resize(w, h)) => Some(HostInput::Resize(w, h)),
                _ => None,
            }
        })
}

/// OS signal listener for SIGINT / SIGTERM.
pub struct ShutdownSignal {
    #[cfg(unix)]
    int: tokio::signal::unix::Signal,
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
}

impl ShutdownSignal {
    pub fn new() -> std::io::Result<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            Ok(Self {
                int: signal(SignalKind::interrupt())?,
                term: signal(SignalKind::terminate())?,
            })
        }
        #[cfg(not(unix))]
        {
            Ok(Self {})
        }
    }

    pub async fn wait(&mut self) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tui_log_path_lives_under_logs_dir() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(dir.path());
        assert_eq!(paths.tui_log(), dir.path().join("logs").join("tui.log"));
    }
}
