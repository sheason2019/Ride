//! Host capabilities, IPC proxy authorization, and router command types for `ride:ratatui@0.2.0`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ride_kernel::storage::{storage_get, storage_remove, storage_set};
use ride_kernel::wasm::{BundleContext, ModuleManifest};
use ride_kernel::{
    KernelRuntime, MODULE_RPC_CHANNEL, ModuleAddress, ScopedHttpRequest, SyncedModule,
    authorize_module_call,
};
use ride_tui_sdk::types::LogLevel;
use tokio::sync::{mpsc, oneshot};

use crate::platform::ClipboardProvider;

use super::topics::TopicBus;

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
        caller_bundle: String,
        caller_module: String,
        route_path: String,
        params_json: Option<String>,
    },
    OpenModal {
        caller_bundle: String,
        caller_module: String,
        route_path: String,
        params_json: Option<String>,
    },
    CloseModal,
    GoBack,
    Toast {
        level: LogLevel,
        msg: String,
    },
    TopicUpdated {
        topic: String,
        payload_json: String,
    },
    HostAction(ride_tui_sdk::types::HostAction),
}

#[derive(Debug, Clone)]
pub struct StreamWake {
    pub view_id: u64,
    pub sub_id: u64,
    pub payload_json: String,
}

pub struct HostServices {
    pub client: KernelRuntime,
    pub clipboard: Arc<dyn ClipboardProvider>,
    pub topics: Mutex<TopicBus>,
    pub stream_tx: mpsc::UnboundedSender<StreamWake>,
    next_sub_id: AtomicU64,
    active_streams: Mutex<HashMap<u64, oneshot::Sender<()>>>,
}

impl HostServices {
    pub fn new(
        client: KernelRuntime,
        clipboard: Arc<dyn ClipboardProvider>,
        stream_tx: mpsc::UnboundedSender<StreamWake>,
    ) -> Self {
        Self {
            client,
            clipboard,
            topics: Mutex::new(TopicBus::default()),
            stream_tx,
            next_sub_id: AtomicU64::new(1),
            active_streams: Mutex::new(HashMap::new()),
        }
    }

    pub fn caller_modules(&self) -> Vec<SyncedModule> {
        self.client.current_modules()
    }

    pub fn rpc_call(
        &self,
        bundle_ctx: &BundleContext,
        manifest: &ModuleManifest,
        target_bundle: &str,
        target_module: &str,
        channel: &str,
        payload_json: &str,
    ) -> Result<String, String> {
        let caller = ModuleAddress::new(&bundle_ctx.bundle_name, &manifest.name);
        let target = ModuleAddress::new(target_bundle, target_module);
        let mods = self.caller_modules();
        authorize_module_call(&caller, &target, "module_rpc", &mods)
            .map_err(|err| err.to_string())?;
        let req_val: serde_json::Value =
            serde_json::from_str(payload_json).map_err(|err| err.to_string())?;
        let ch = if channel.trim().is_empty() {
            MODULE_RPC_CHANNEL
        } else {
            channel
        };
        let client = self.client.clone();
        let target_owned = target.clone();
        let caller_owned = caller.clone();
        let ch_owned = ch.to_string();
        let reply = tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(client.module_rpc(
                &caller_owned,
                &target_owned,
                &ch_owned,
                req_val,
            ))
        })
        .map_err(|err| err.to_string())?;
        serde_json::to_string(&reply).map_err(|err| err.to_string())
    }

    pub fn ext_http(
        &self,
        caller: &ModuleAddress,
        target: &ModuleAddress,
        req: ScopedHttpRequest,
    ) -> Result<(u16, Vec<u8>), String> {
        let mods = self.caller_modules();
        authorize_module_call(caller, target, "ext_http", &mods).map_err(|err| err.to_string())?;
        let client = self.client.clone();
        let reply = tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(client.ext_http(caller, target, req))
        })
        .map_err(|err| err.to_string())?;
        Ok((reply.status, reply.body))
    }

    pub fn stream_open(
        &self,
        view_id: u64,
        caller: &ModuleAddress,
        target: &ModuleAddress,
        channel: &str,
        filter_json: Option<&str>,
    ) -> Result<u64, String> {
        let mods = self.caller_modules();
        authorize_module_call(caller, target, "module_stream", &mods)
            .map_err(|err| err.to_string())?;
        let filter = filter_json
            .map(serde_json::from_str)
            .transpose()
            .map_err(|err| err.to_string())?;
        let client = self.client.clone();
        let sub_id = self.next_sub_id.fetch_add(1, Ordering::Relaxed);
        let mut sub = tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(client.subscribe_module_stream(
                caller,
                target,
                if channel.trim().is_empty() {
                    MODULE_RPC_CHANNEL
                } else {
                    channel
                },
                filter,
            ))
        })
        .map_err(|err| err.to_string())?;
        let (cancel_tx, mut cancel_rx) = oneshot::channel();
        self.active_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(sub_id, cancel_tx);
        let stream_tx = self.stream_tx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut cancel_rx => {
                        sub.unsubscribe().await;
                        break;
                    }
                    maybe = sub.recv() => {
                        let Some(ev) = maybe else { break; };
                        let payload_json = serde_json::to_string(&ev.payload)
                            .unwrap_or_else(|_| "null".to_string());
                        if stream_tx.send(StreamWake { view_id, sub_id, payload_json }).is_err() {
                            sub.unsubscribe().await;
                            break;
                        }
                    }
                }
            }
        });
        Ok(sub_id)
    }

    pub fn stream_close(&self, sub_id: u64) {
        if let Some(cancel) = self
            .active_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sub_id)
        {
            let _ = cancel.send(());
        }
    }

    pub fn storage_get(
        &self,
        bundle_ctx: &BundleContext,
        manifest: &ModuleManifest,
        key: &str,
    ) -> Result<Option<String>, String> {
        check_simple_cap(&manifest.capabilities, "storage.read", "storage:read")?;
        storage_get(
            self.client.paths(),
            &bundle_ctx.bundle_name,
            &manifest.name,
            key,
        )
        .map_err(|e| e.to_string())
    }

    pub fn storage_set(
        &self,
        bundle_ctx: &BundleContext,
        manifest: &ModuleManifest,
        key: &str,
        value: &str,
    ) -> Result<(), String> {
        check_simple_cap(&manifest.capabilities, "storage.write", "storage:write")?;
        storage_set(
            self.client.paths(),
            &bundle_ctx.bundle_name,
            &manifest.name,
            key,
            value,
        )
        .map_err(|e| e.to_string())
    }

    pub fn storage_remove(
        &self,
        bundle_ctx: &BundleContext,
        manifest: &ModuleManifest,
        key: &str,
    ) -> Result<(), String> {
        check_simple_cap(&manifest.capabilities, "storage.write", "storage:write")?;
        storage_remove(
            self.client.paths(),
            &bundle_ctx.bundle_name,
            &manifest.name,
            key,
        )
        .map_err(|e| e.to_string())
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
    if caps.iter().any(|c| c == "ui.clipboard") {
        return Ok(());
    }
    check_simple_cap(caps, dot, colon)
}

fn check_simple_cap(caps: &[String], dot: &str, colon: &str) -> Result<(), String> {
    if caps
        .iter()
        .any(|c| c == "*" || c == dot || c == colon || c == "storage:*" || c == "clipboard:*")
    {
        return Ok(());
    }
    Err(format!("403 forbidden: missing `{dot}` capability"))
}

pub fn check_topic_cap(
    caps: &[String],
    declared_topics: &[String],
    topic: &str,
    write: bool,
) -> Result<(), String> {
    let prefix = if write { "topic:write:" } else { "topic:read:" };
    let cap_ok = caps.iter().any(|c| {
        c == "*"
            || c == "topic:*"
            || c.strip_prefix(prefix)
                .is_some_and(|pat| topic_matches(pat, topic))
    });
    if cap_ok {
        return Ok(());
    }
    if !write && declared_topics.iter().any(|pat| topic_matches(pat, topic)) {
        return Ok(());
    }
    Err(format!(
        "403 forbidden: missing topic {} capability for `{topic}`",
        if write { "write" } else { "read" }
    ))
}

fn topic_matches(pattern: &str, topic: &str) -> bool {
    if pattern == "*" || pattern == topic {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix(".*") {
        return topic == prefix || topic.starts_with(&format!("{prefix}."));
    }
    false
}
