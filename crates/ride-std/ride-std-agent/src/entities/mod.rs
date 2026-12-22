//! Domain entity registry and unified API.

pub mod agents;
pub mod api;
pub mod live;
pub mod store;

use std::path::PathBuf;
use std::sync::Arc;

const BOOT_ID_FILE: &str = "/bundle/.boot-id";

pub(crate) fn init() -> Result<(), String> {
    let bundle_root = PathBuf::from("/bundle");
    std::fs::create_dir_all(&bundle_root).map_err(|err| format!("/bundle: {err}"))?;
    let reg = agents::Agents::new(bundle_root);
    let hook_reg = Arc::clone(&reg);
    crate::bus::set_event_hook(Some(Arc::new(move |ev| {
        let reg = Arc::clone(&hook_reg);
        Box::pin(async move {
            reg.apply_event(&ev).await;
        })
    })));
    agents::install(reg);
    Ok(())
}

pub(crate) async fn recover_on_boot() {
    let connect_id = crate::ride::kernel::sys::env().connect_id;
    let previous = std::fs::read_to_string(BOOT_ID_FILE).ok();
    if previous.as_deref() == Some(connect_id.as_str()) {
        return;
    }
    if let Ok(reg) = agents::get() {
        reg.recover_interrupted().await;
    }
    let _ = std::fs::write(BOOT_ID_FILE, &connect_id);
}

pub(crate) fn teardown() {
    crate::bus::set_event_hook(None);
    agents::clear();
}
