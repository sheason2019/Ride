//! Host clipboard capability checks and router command types for `ride:ratatui@0.1.2`.

use std::sync::Arc;
use std::time::Duration;

use crate::platform::ClipboardProvider;
use crate::types::LogLevel;
use ride_kernel::wasm::ModuleManifest;

#[derive(Debug, Clone, Copy)]
pub struct SandboxLimits {
    pub call_timeout: Duration,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            call_timeout: Duration::from_secs(10),
        }
    }
}

#[derive(Debug, Clone)]
pub enum RouterCommand {
    Navigate {
        caller_id: String,
        route_path: String,
        params_json: Option<String>,
    },
    OpenModal {
        caller_id: String,
        route_path: String,
        params_json: Option<String>,
    },
    CloseModal,
    GoBack,
    Toast {
        level: LogLevel,
        msg: String,
    },
    HostAction(crate::types::HostAction),
}

pub struct HostServices {
    pub clipboard: Arc<dyn ClipboardProvider>,
}

impl HostServices {
    pub fn new(clipboard: Arc<dyn ClipboardProvider>) -> Self {
        Self { clipboard }
    }

    pub fn clipboard_write(&self, manifest: &ModuleManifest, text: &str) -> Result<(), String> {
        check_clipboard_cap(&manifest.capabilities, "clipboard.write", "clipboard:write")?;
        self.clipboard.write_text(text)
    }

    pub fn clipboard_read_text(&self, manifest: &ModuleManifest) -> Result<Option<String>, String> {
        check_clipboard_cap(&manifest.capabilities, "clipboard.read", "clipboard:read")?;
        self.clipboard.read_text()
    }

    pub fn clipboard_read_image(
        &self,
        manifest: &ModuleManifest,
    ) -> Result<Option<Vec<u8>>, String> {
        check_clipboard_cap(&manifest.capabilities, "clipboard.read", "clipboard:read")?;
        self.clipboard.read_image()
    }
}

fn check_clipboard_cap(caps: &[String], dot: &str, colon: &str) -> Result<(), String> {
    if caps
        .iter()
        .any(|c| c == "*" || c == "ui.clipboard" || c == dot || c == colon || c == "clipboard:*")
    {
        return Ok(());
    }
    Err(format!("403 forbidden: missing `{dot}` capability"))
}
