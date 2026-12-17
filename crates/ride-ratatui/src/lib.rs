//! Declarative Terminal DOM engine and two-tier Ratatui/taffy host shell
//! for Ride (`ride:ratatui@0.1.2`).

pub mod app;
pub mod engine;
pub mod platform;
pub mod runtime;
pub mod screens;
pub mod shell;
pub mod terminal;
pub mod types;

pub use app::{TuiAppHost, run_connect};
pub use platform::{ClipboardProvider, MemoryClipboard, SystemClipboard};
pub use runtime::SandboxLimits;
pub use terminal::HostInput;

#[cfg(test)]
pub(crate) fn test_buffer_text(buf: &ratatui::buffer::Buffer) -> String {
    use unicode_width::UnicodeWidthStr;
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            out.push_str(sym);
            x = x.saturating_add(sym.width().max(1) as u16);
        }
        out.push('\n');
    }
    out
}
