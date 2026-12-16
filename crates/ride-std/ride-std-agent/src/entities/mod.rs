//! Domain entity registry, media storage, bundle export/import, and unified API.

pub mod agents;
pub mod api;
pub mod bundle;
pub mod error;
pub mod live;
pub mod media;
pub mod store;

use crate::ride::std_agent::events::AgentEvent;
use crate::ride::std_provider::types::{ContentBlock, Prompt};
use std::path::PathBuf;

const BOOT_ID_FILE: &str = "/bundle/.boot-id";

pub(crate) fn init() -> Result<(), String> {
    let bundle_root = PathBuf::from("/bundle");
    std::fs::create_dir_all(&bundle_root).map_err(|err| format!("/bundle: {err}"))?;
    let reg = agents::Agents::new(bundle_root);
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

pub(crate) async fn teardown() {
    api::retire().await;
    agents::clear();
}

pub(crate) async fn apply_event(event: &AgentEvent) {
    if let Ok(reg) = agents::get() {
        reg.apply_event(event).await;
    }
}

pub(crate) async fn resolve_prompts(
    agent_id: &str,
    prompts: Vec<Prompt>,
    vision: bool,
) -> Vec<Prompt> {
    let Ok(reg) = agents::get() else {
        return prompts;
    };
    reg.media().resolve_prompts(agent_id, prompts, vision).await
}

pub(crate) async fn externalize_blocks(
    agent_id: &str,
    blocks: Vec<ContentBlock>,
) -> Vec<ContentBlock> {
    let Ok(reg) = agents::get() else {
        return media::drop_inline_images(&blocks);
    };
    reg.media()
        .externalize_decoded(agent_id, blocks, Default::default())
        .await
}
