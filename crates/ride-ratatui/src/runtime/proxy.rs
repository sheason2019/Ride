//! Host clipboard capability checks and router command types for `ride:ratatui@0.1.2`.

use std::sync::Arc;
use std::time::Duration;

use crate::platform::ClipboardProvider;
use crate::types::LogLevel;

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

use ride_kernel::{Bus, ModuleKey, VIRTUAL_CLIPBOARD_READ, VIRTUAL_CLIPBOARD_WRITE};

pub struct HostServices {
    pub clipboard: Arc<dyn ClipboardProvider>,
}

impl HostServices {
    pub fn new(clipboard: Arc<dyn ClipboardProvider>) -> Self {
        Self { clipboard }
    }

    pub fn clipboard_write(&self, bus: &Bus, caller_id: &str, text: &str) -> Result<(), String> {
        check_clipboard_perm(bus, caller_id, VIRTUAL_CLIPBOARD_WRITE)?;
        self.clipboard.write_text(text)
    }

    pub fn clipboard_read_text(
        &self,
        bus: &Bus,
        caller_id: &str,
    ) -> Result<Option<String>, String> {
        check_clipboard_perm(bus, caller_id, VIRTUAL_CLIPBOARD_READ)?;
        self.clipboard.read_text()
    }

    pub fn clipboard_read_image(
        &self,
        bus: &Bus,
        caller_id: &str,
    ) -> Result<Option<Vec<u8>>, String> {
        check_clipboard_perm(bus, caller_id, VIRTUAL_CLIPBOARD_READ)?;
        self.clipboard.read_image()
    }
}

fn check_clipboard_perm(bus: &Bus, caller_id: &str, perm_id: &str) -> Result<(), String> {
    if bus.authorize_virtual_sync(&ModuleKey::new(caller_id), perm_id) {
        return Ok(());
    }
    Err(format!("403 forbidden: missing `{perm_id}` permission"))
}
