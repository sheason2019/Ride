//! The synchronous viewport reads a screen makes: the row at an index, the
//! media a draft names, the row watcher that keeps a live row fresh.
//!
//! Every one of these may be called from a render, so each blocks on this
//! thread rather than returning a future: a frame has one chance to draw, and
//! an `await` there would paint nothing.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::stream::{BoxStream, StreamExt};

use super::{KernelClient, PromptView, block_on_here};
use crate::client::prompt::{fetch_prompt, read_prompt};
use crate::std_bindings::{
    MediaRef, MediaUpload, MediaUploadBytes, SessionAction, SettingsAction, SettingsContext,
    SettingsOutput, client_watch_row,
};
use ride_kernel::BusError;

impl KernelClient {
    // ---- Selection & Synchronous Viewport Queries ----

    pub fn select(&self, id: &str) {
        let _ = block_on_here(self.session(SessionAction::Select(id.to_string())));
    }

    pub fn unselect(&self) {
        let _ = block_on_here(self.session(SessionAction::Unselect));
    }

    /// Ask for a selection without making the caller wait on the Wasm actor:
    /// one consumer applies the newest wish, strictly in order.
    pub fn spawn_select(&self, id: &str) {
        self.inner
            .selection
            .send_replace(Some(Some(id.to_string())));
    }

    pub fn spawn_unselect(&self) {
        self.inner.selection.send_replace(Some(None));
    }

    /// Redials the daemon, reopening its streams from the version this client
    /// holds — the ops it missed, not the conversation whole.
    ///
    /// A suspended process comes back to a link that never failed: open,
    /// buffered, awaiting. Nothing inside the connection can notice, so this is
    /// the way in from outside, for the shell that knows it is running again.
    pub fn reconnect(&self) {
        if let Some(connections) = self.inner.orchestrator.connections() {
            connections.reconnect();
        }
    }

    pub fn prompt_at(&self, agent_id: &str, index: usize) -> Option<PromptView> {
        let cache = self
            .inner
            .prompt_caches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .cloned();
        let Some(cache) = cache else {
            return fetch_prompt(&self.inner.bus, agent_id, index);
        };
        read_prompt(&self.inner.bus, &cache, None, agent_id, index)
    }

    pub fn media_size(&self, context: &str, path: &str) -> Option<(u32, u32)> {
        let context = block_on_here(self.settings(SettingsAction::MediaSize(MediaRef {
            scope: context.to_string(),
            path: path.to_string(),
        })))
        .ok()?;
        match context.output {
            Some(SettingsOutput::Size(size)) => size,
            _ => None,
        }
    }

    pub fn watch_row(&self, agent_id: &str, index: usize) -> BoxStream<'static, ()> {
        let bus = self.inner.bus.clone();
        let caches = Arc::clone(&self.inner.prompt_caches);
        let agent_id = agent_id.to_string();
        let watched = agent_id.clone();
        Box::pin(async_stream::stream! {
            let Ok(mut stream) = client_watch_row(&bus, agent_id, index as u64).await else {
                return;
            };
            // The first tick only says the feed is open: the row was just
            // read when the handle was made, so it is not stale yet.
            let mut started = false;
            while let Some(()) = stream.next().await {
                if started
                    && let Some(cache) = caches
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&watched)
                    .cloned()
                {
                    cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .evict(index);
                }
                started = true;
                yield ();
            }
        })
    }

    pub async fn media_path(&self, context: &str, path: &str) -> Result<PathBuf, BusError> {
        let context = self
            .settings(SettingsAction::MediaPath(MediaRef {
                scope: context.to_string(),
                path: path.to_string(),
            }))
            .await?;
        let resolved = match context.output {
            Some(SettingsOutput::ResolvedPath(path)) => path,
            _ => String::new(),
        };
        let path = PathBuf::from(resolved);
        Ok(match path.strip_prefix("/bundle") {
            Ok(relative) if relative.as_os_str().is_empty() => self.inner.sandbox_dir.clone(),
            Ok(relative) => self.inner.sandbox_dir.join(relative),
            Err(_) => path,
        })
    }

    /// Stages one host file into `agent_id`'s media directory and answers the
    /// `asset:` URL the conversation names.
    /// Upload decoded bytes without staging them in a host temp file.
    pub async fn upload_media_bytes(
        &self,
        agent_id: &str,
        bytes: Vec<u8>,
    ) -> Result<String, BusError> {
        let request = SettingsContext {
            state: Vec::new(),
            action: SettingsAction::UploadMediaBytes(MediaUploadBytes {
                scope: agent_id.to_string(),
                media_type: String::new(),
            }),
            output: None,
        };
        let (context, _) = self
            .inner
            .bus
            .slice_call_with_bytes::<_, SettingsContext>(
                ride_std_core::channels::CLIENT_SETTINGS,
                &request,
                Some(bytes),
            )
            .await?;
        match context.output {
            Some(SettingsOutput::UploadedUrl(url)) => Ok(url),
            _ => Err(BusError::internal(
                "client.upload_media_bytes returned no url",
            )),
        }
    }

    pub async fn upload_media(&self, agent_id: &str, file: &Path) -> Result<String, BusError> {
        let context = self
            .settings(SettingsAction::UploadMedia(MediaUpload {
                scope: agent_id.to_string(),
                source_path: file.to_string_lossy().into_owned(),
            }))
            .await?;
        match context.output {
            Some(SettingsOutput::UploadedUrl(url)) => Ok(url),
            _ => Err(BusError::internal("client.upload_media returned no url")),
        }
    }
}
