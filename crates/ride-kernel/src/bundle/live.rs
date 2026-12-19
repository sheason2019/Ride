//! Live module client protocol: URL validation, HTTP blob pull into CAS,
//! and background WebSocket signal watcher for automatic hot-reload.

use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use url::Url;

use super::archive::{self, MAX_BUNDLE_ARTIFACT_BYTES};
use super::cas::{BlobCas, OciAssetIndex, OciBlobRef};
use super::channel::notify_bundles_changed;
use super::deps::DepSourceContext;
use super::identity::storage_key;
use super::install::{BundleReport, CommitOptions, ExplicitMode, ModuleLoader};
use super::oci::RemoteBundlePreview;
use super::oci_contract::{MAX_CONFIG_BYTES, parse_sha256_digest, unpack_assets_tar_gz};
use super::state::{BundleSource, BundleState};
use super::{BundleDirs, is_valid_sha256_hex, sha256_hex};
use crate::runtime::AbortGuard;
use crate::socket::{ClientSocket, http_client_for};
use crate::wasm::{Bus, DangerousPermission, ModuleManifest};

const INITIAL_BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveModuleDescriptor {
    pub revision: String,
    pub manifest: ModuleManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets_size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LiveSignalFrame {
    Changed { revision: String },
}

pub(super) struct LiveWatcherEntry {
    url: String,
    _abort: AbortGuard,
}

/// Returns `true` when `raw` looks like a live module server URL (`http://`,
/// `https://`, or `live://`).
pub fn is_live_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if !(trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("live://"))
    {
        return false;
    }
    normalize_live_url(trimmed).is_ok()
}

/// Normalizes a live module server URL (`http://`, `https://`, or `live://`).
pub fn normalize_live_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let candidate = if let Some(rest) = trimmed.strip_prefix("live://") {
        format!("http://{rest}")
    } else {
        trimmed.to_string()
    };
    let parsed =
        Url::parse(&candidate).map_err(|err| format!("invalid live URL `{raw}`: {err}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "live URL `{raw}` must use http://, https://, or live://"
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!("live URL `{raw}` must not embed credentials"));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(format!("live URL `{raw}` is missing a host"));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(format!("live URL `{raw}` must not contain query/fragment"));
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

fn live_ws_url(base_url: &str) -> Result<String, String> {
    let normalized = normalize_live_url(base_url)?;
    if let Some(rest) = normalized.strip_prefix("https://") {
        Ok(format!("wss://{rest}/.ride/events"))
    } else if let Some(rest) = normalized.strip_prefix("http://") {
        Ok(format!("ws://{rest}/.ride/events"))
    } else {
        Err(format!("unsupported live URL scheme `{base_url}`"))
    }
}

async fn fetch_bytes(url: &str, max_bytes: usize, label: &str) -> Result<Vec<u8>, String> {
    let resp = http_client_for(url)
        .get(url)
        .send()
        .await
        .map_err(|err| format!("fetch {label} `{url}`: {err}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("fetch {label} `{url}` returned HTTP {status}"));
    }
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(format!(
            "{label} `{url}` is {len} bytes, exceeding {max_bytes} byte limit"
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|err| format!("read {label} `{url}`: {err}"))?
        .to_vec();
    if bytes.len() > max_bytes {
        return Err(format!(
            "{label} `{url}` is {} bytes, exceeding {max_bytes} byte limit",
            bytes.len()
        ));
    }
    Ok(bytes)
}

fn validate_live_descriptor(
    mut desc: LiveModuleDescriptor,
) -> Result<LiveModuleDescriptor, String> {
    if desc.revision.trim().is_empty() {
        return Err("live module descriptor has an empty revision".into());
    }
    let manifest_raw = serde_json::to_string(&desc.manifest).map_err(|err| err.to_string())?;
    desc.manifest = ModuleManifest::parse(&manifest_raw)?;
    if desc.manifest.wasm.is_some() {
        let Some(sha) = desc.wasm_sha256.as_deref() else {
            return Err(format!(
                "live module `{}` declares `wasm` but descriptor omits `wasm_sha256`",
                desc.manifest.id
            ));
        };
        let normalized_sha = parse_sha256_digest(sha).unwrap_or_else(|_| sha.to_string());
        if !is_valid_sha256_hex(&normalized_sha) {
            return Err(format!(
                "live module `{}` has invalid `wasm_sha256` `{sha}`",
                desc.manifest.id
            ));
        }
        desc.wasm_sha256 = Some(normalized_sha);
    }
    if let Some(assets_sha) = desc.assets_sha256.as_deref() {
        let normalized_sha =
            parse_sha256_digest(assets_sha).unwrap_or_else(|_| assets_sha.to_string());
        if !is_valid_sha256_hex(&normalized_sha) {
            return Err(format!(
                "live module `{}` has invalid `assets_sha256` `{assets_sha}`",
                desc.manifest.id
            ));
        }
        desc.assets_sha256 = Some(normalized_sha);
    }
    Ok(desc)
}

async fn ensure_cas_blob(
    cas: &BlobCas,
    url: &str,
    expected_sha: &str,
    expected_size: Option<u64>,
    label: &str,
) -> Result<Vec<u8>, String> {
    if let Some(cached) = cas.read_verified(expected_sha)?
        && expected_size.is_none_or(|sz| sz == cached.len() as u64)
    {
        return Ok(cached);
    }
    let bytes = fetch_bytes(url, MAX_BUNDLE_ARTIFACT_BYTES, label).await?;
    if let Some(size) = expected_size
        && bytes.len() as u64 != size
    {
        return Err(format!(
            "{label} size mismatch: expected {size}, got {}",
            bytes.len()
        ));
    }
    let actual_sha = sha256_hex(&bytes);
    if actual_sha != expected_sha {
        return Err(format!(
            "{label} digest mismatch: expected sha256:{expected_sha}, got sha256:{actual_sha}"
        ));
    }
    cas.write_verified(expected_sha, &bytes)?;
    Ok(bytes)
}

impl ModuleLoader {
    async fn fetch_live_descriptor(&self, base_url: &str) -> Result<LiveModuleDescriptor, String> {
        let url = format!("{base_url}/.ride/live.json");
        let bytes = fetch_bytes(&url, MAX_CONFIG_BYTES, "live descriptor").await?;
        let raw_desc: LiveModuleDescriptor = serde_json::from_slice(&bytes)
            .map_err(|err| format!("parse live descriptor `{url}`: {err}"))?;
        validate_live_descriptor(raw_desc)
    }

    pub async fn inspect_live(&self, raw_url: &str) -> Result<RemoteBundlePreview, String> {
        let base_url = normalize_live_url(raw_url)?;
        let desc = self.fetch_live_descriptor(&base_url).await?;
        let cas = BlobCas::new(self.context.paths.blob_cache());
        let mut total_bytes = 0u64;
        let mut missing_bytes = 0u64;
        let mut layer_count = 0usize;
        let mut missing_count = 0usize;
        if let Some(sha) = desc.wasm_sha256.as_deref() {
            let size = desc.wasm_size.unwrap_or(0);
            layer_count += 1;
            total_bytes = total_bytes.saturating_add(size);
            if !cas.has_verified(sha, desc.wasm_size) {
                missing_count += 1;
                missing_bytes = missing_bytes.saturating_add(size);
            }
        }
        if let Some(sha) = desc.assets_sha256.as_deref() {
            let size = desc.assets_size.unwrap_or(0);
            layer_count += 1;
            total_bytes = total_bytes.saturating_add(size);
            if !cas.has_verified(sha, desc.assets_size) {
                missing_count += 1;
                missing_bytes = missing_bytes.saturating_add(size);
            }
        }
        Ok(RemoteBundlePreview {
            id: desc.manifest.id.clone(),
            version: desc.manifest.version.clone(),
            protocol: desc.manifest.protocol.clone(),
            reference: base_url,
            digest: format!("live:{}", desc.revision),
            config_digest: String::new(),
            provides: desc.manifest.provides.clone(),
            permissions: desc.manifest.permissions.dangerous.clone(),
            is_meta: desc.manifest.is_meta_package(),
            total_layer_bytes: total_bytes,
            missing_layer_bytes: missing_bytes,
            layer_count,
            missing_layer_count: missing_count,
            signed: false,
        })
    }

    async fn pull_and_stage_live(
        &self,
        base_url: &str,
    ) -> Result<(LiveModuleDescriptor, PathBuf), String> {
        let desc = self.fetch_live_descriptor(base_url).await?;
        let cas = BlobCas::new(self.context.paths.blob_cache());
        let staging =
            BundleDirs::staging_root(&self.context.paths).join(storage_key(&desc.manifest.id));
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging).map_err(|err| format!("{}: {err}", staging.display()))?;

        let stage_res = async {
            let manifest_json =
                serde_json::to_string_pretty(&desc.manifest).map_err(|err| err.to_string())?;
            std::fs::write(staging.join(archive::MANIFEST), manifest_json)
                .map_err(|err| format!("{}: {err}", archive::MANIFEST))?;

            let mut asset_index = OciAssetIndex::default();
            if let (Some(wasm_rel_raw), Some(wasm_sha)) =
                (desc.manifest.wasm.as_deref(), desc.wasm_sha256.as_deref())
            {
                let wasm_rel = archive::safe_relative(wasm_rel_raw)?;
                let wasm_bytes = ensure_cas_blob(
                    &cas,
                    &format!("{base_url}/.ride/module.wasm"),
                    wasm_sha,
                    desc.wasm_size,
                    "live wasm",
                )
                .await?;
                let dst = staging.join(&wasm_rel);
                if let Some(parent) = dst.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|err| format!("{}: {err}", parent.display()))?;
                }
                std::fs::write(&dst, &wasm_bytes)
                    .map_err(|err| format!("{}: {err}", dst.display()))?;
                asset_index.wasm_blob = Some(OciBlobRef {
                    sha256: wasm_sha.to_string(),
                    size: wasm_bytes.len() as u64,
                });
            }

            if let Some(assets_sha) = desc.assets_sha256.as_deref() {
                let assets_bytes = ensure_cas_blob(
                    &cas,
                    &format!("{base_url}/.ride/assets.tar.gz"),
                    assets_sha,
                    desc.assets_size,
                    "live assets",
                )
                .await?;
                let assets_rel = desc
                    .manifest
                    .normalized_assets()
                    .unwrap_or_else(|| "assets".to_string());
                let assets_prefix = archive::safe_relative(&assets_rel)?;
                unpack_assets_tar_gz(&assets_bytes, &staging.join(&assets_prefix))?;
                asset_index.assets_prefix = Some(assets_rel);
                asset_index.assets_layer = Some(OciBlobRef {
                    sha256: assets_sha.to_string(),
                    size: assets_bytes.len() as u64,
                });
            }
            asset_index.save(&staging)?;
            Ok(())
        }
        .await;

        if let Err(err) = stage_res {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(err);
        }
        Ok((desc, staging))
    }

    pub async fn install_live(
        self: &Arc<Self>,
        bus: &Bus,
        raw_url: &str,
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        let base_url = normalize_live_url(raw_url)?;
        let (mut report, module_id, revision) = {
            let _serialized = self.lock.lock().await;
            let (desc, staging) = self.pull_and_stage_live(&base_url).await?;
            let source = BundleSource::Live {
                url: base_url.clone(),
            };
            let mut report = self
                .commit_staged_module(
                    bus,
                    &desc.manifest,
                    &staging,
                    approve,
                    CommitOptions {
                        source,
                        expected_id: None,
                        preserve_last_good: false,
                        inherit_approvals: true,
                        explicit: ExplicitMode::MarkExplicit,
                    },
                )
                .await?;
            self.resolve_and_install_dependencies(
                bus,
                &desc.manifest,
                &DepSourceContext::Remote { tag_hint: None },
                approve,
                &mut report.warnings,
            )
            .await;
            (report, desc.manifest.id, desc.revision)
        };
        if report.enabled {
            self.ensure_live_watcher(bus, &module_id, &base_url, Some(revision));
        } else {
            self.stop_live_watcher(&module_id);
        }
        report.warnings.dedup();
        Ok(report)
    }

    pub(super) async fn refresh_live_module(
        self: &Arc<Self>,
        bus: &Bus,
        id: &str,
        base_url: &str,
        approve: &[DangerousPermission],
        only_if_still_live: bool,
    ) -> Result<BundleReport, String> {
        let _serialized = self.lock.lock().await;
        if only_if_still_live {
            let dirs = BundleDirs::new(&self.context.paths, id);
            let Some(state) = BundleState::load(&dirs.state())? else {
                return Err(format!("module `{id}` was removed"));
            };
            if state.disabled || state.source.live_url() != Some(base_url) {
                return Err(format!("live watcher for `{id}` is no longer active"));
            }
        }
        let (desc, staging) = self.pull_and_stage_live(base_url).await?;
        let source = BundleSource::Live {
            url: base_url.to_string(),
        };
        let mut report = self
            .commit_staged_module(
                bus,
                &desc.manifest,
                &staging,
                approve,
                CommitOptions {
                    source,
                    expected_id: Some(id),
                    preserve_last_good: false,
                    inherit_approvals: true,
                    explicit: ExplicitMode::Preserve,
                },
            )
            .await?;
        self.resolve_and_install_dependencies(
            bus,
            &desc.manifest,
            &DepSourceContext::Remote { tag_hint: None },
            approve,
            &mut report.warnings,
        )
        .await;
        Ok(report)
    }

    pub fn ensure_live_watcher(
        self: &Arc<Self>,
        bus: &Bus,
        id: &str,
        base_url: &str,
        initial_revision: Option<String>,
    ) {
        let mut guard = self.live_watchers.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(id)
            && existing.url == base_url
        {
            return;
        }
        let weak = Arc::downgrade(self);
        let bus = bus.clone();
        let mod_id = id.to_string();
        let url = base_url.to_string();
        let abort = tokio::spawn(run_live_watcher(
            weak,
            bus,
            mod_id.clone(),
            url.clone(),
            initial_revision,
        ))
        .abort_handle();
        guard.insert(
            mod_id,
            LiveWatcherEntry {
                url,
                _abort: AbortGuard(abort),
            },
        );
    }

    pub fn stop_live_watcher(&self, id: &str) {
        self.live_watchers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    pub fn shutdown_live_watchers(&self) {
        self.live_watchers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn start_installed_live_watchers(
        self: &Arc<Self>,
        orchestrator: &crate::wasm::Orchestrator,
    ) {
        let Ok(states) = self.list() else {
            return;
        };
        let bus = orchestrator.bus();
        for state in states {
            let Some(url) = state.source.live_url() else {
                continue;
            };
            let dirs = BundleDirs::new(&self.context.paths, &state.id);
            let Ok(manifest) = self.installed_manifest(&dirs) else {
                continue;
            };
            if super::module_effectively_enabled(&manifest, &state) {
                self.ensure_live_watcher(&bus, &state.id, url, None);
            }
        }
    }
}

async fn run_live_watcher(
    weak: Weak<ModuleLoader>,
    bus: Bus,
    id: String,
    base_url: String,
    mut last_revision: Option<String>,
) {
    let mut last_failed_revision: Option<String> = None;
    let mut backoff = INITIAL_BACKOFF;
    let Ok(ws_url) = live_ws_url(&base_url) else {
        return;
    };
    loop {
        if weak.strong_count() == 0 {
            return;
        }
        match ClientSocket::new().connect_ws(&ws_url, &[]).await {
            Ok((mut inbound, _egress, _)) => {
                backoff = INITIAL_BACKOFF;
                while let Some(frame_res) = inbound.next().await {
                    let Ok(text) = frame_res else {
                        break;
                    };
                    let Ok(LiveSignalFrame::Changed { revision }) =
                        serde_json::from_str::<LiveSignalFrame>(&text)
                    else {
                        continue;
                    };
                    if last_revision.as_deref() == Some(revision.as_str())
                        || last_failed_revision.as_deref() == Some(revision.as_str())
                    {
                        continue;
                    }
                    let Some(loader) = weak.upgrade() else {
                        return;
                    };
                    match loader
                        .refresh_live_module(&bus, &id, &base_url, &[], true)
                        .await
                    {
                        Ok(report) => {
                            last_revision = Some(revision);
                            last_failed_revision = None;
                            notify_bundles_changed(&bus, vec![report.id]);
                        }
                        Err(err) => {
                            let dirs = BundleDirs::new(&loader.context.paths, &id);
                            let still_active = BundleState::load(&dirs.state())
                                .ok()
                                .flatten()
                                .is_some_and(|s| {
                                    !s.disabled && s.source.live_url() == Some(&base_url)
                                });
                            if !still_active {
                                return;
                            }
                            last_failed_revision = Some(revision);
                            loader.record_module_error(&id, Some(err));
                            notify_bundles_changed(&bus, vec![id.clone()]);
                        }
                    }
                }
            }
            Err(_) => {
                if weak.strong_count() == 0 {
                    return;
                }
            }
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::{LiveServerOptions, ModuleKind, serve_live_module};
    use crate::host::RidePaths;
    use crate::runtime::{KernelConfig, KernelRuntime, SyncReason};
    use std::net::SocketAddr;

    #[test]
    fn validates_and_normalizes_live_urls() {
        assert!(is_live_url("http://127.0.0.1:17440"));
        assert!(is_live_url("https://dev.example.com/mod/"));
        assert!(is_live_url("live://127.0.0.1:17440/"));
        assert!(!is_live_url("ghcr.io/org/pkg"));
        assert!(!is_live_url("./local-dir"));

        assert_eq!(
            normalize_live_url("live://127.0.0.1:17440/").unwrap(),
            "http://127.0.0.1:17440"
        );
        assert!(normalize_live_url("http://user:pass@127.0.0.1:17440").is_err());
        assert!(normalize_live_url("http://127.0.0.1:17440?x=1").is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn live_module_installs_and_hot_reloads_on_ws_signal() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("my-live-mod");
        std::fs::create_dir_all(mod_dir.join("assets")).unwrap();
        std::fs::write(
            mod_dir.join("module.json"),
            serde_json::json!({
                "id": "local/live-demo",
                "version": "0.1.0",
                "protocol": crate::wasm::PROTOCOL_VERSION,
                "wasm": "mod.wasm",
                "assets": "assets",
                "capabilities": ["storage:self"]
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            mod_dir.join("mod.wasm"),
            crate::bundle::test_network_listener_wasm(),
        )
        .unwrap();
        std::fs::write(mod_dir.join("assets/index.html"), "<html>v1</html>").unwrap();

        let live_srv = serve_live_module(LiveServerOptions {
            dir: mod_dir.clone(),
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            poll_interval: Duration::from_millis(100),
        })
        .await
        .expect("live server starts");

        let center_home = tempfile::tempdir().unwrap();
        let center = KernelRuntime::start(
            KernelConfig::center(center_home.path())
                .with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("center starts");

        let peer_home = tempfile::tempdir().unwrap();
        let peer_paths = RidePaths::new(peer_home.path());
        std::fs::copy(
            RidePaths::new(center_home.path()).jwt_key(),
            peer_paths.jwt_key(),
        )
        .unwrap();
        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", center.port().unwrap()))
                .with_paths(peer_paths),
        )
        .await
        .expect("peer starts");

        let mut updated_rx = peer.modules_updated();
        let report = peer
            .bundles_install_url(&live_srv.url, &[])
            .await
            .expect("install live module");
        assert!(report.enabled);

        let views = peer.bundle_channel().unwrap().list().await.unwrap();
        let view = views
            .iter()
            .find(|v| v.id == "local/live-demo")
            .expect("live view");
        assert_eq!(view.module_kind, ModuleKind::Live);

        // Drain initial sync update(s).
        let first_sha = loop {
            let mods = peer.current_modules();
            if let Some(m) = mods.iter().find(|m| m.id == "local/live-demo") {
                break m.assets_sha256.clone().expect("assets_sha256");
            }
            let _ = tokio::time::timeout(Duration::from_secs(3), updated_rx.recv())
                .await
                .expect("initial sync");
        };

        // Edit asset on disk and trigger live signal -> kernel pulls automatically.
        std::fs::write(mod_dir.join("assets/index.html"), "<html>v2-live</html>").unwrap();
        live_srv.reload_now().expect("reload_now");

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let second_sha = loop {
            let rem = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .expect("timed out waiting for live hot-reload");
            let ev = tokio::time::timeout(rem, updated_rx.recv())
                .await
                .expect("timeout")
                .expect("recv");
            if ev.reason == SyncReason::HotReload
                && let Some(m) = ev.modules.iter().find(|m| m.id == "local/live-demo")
                && m.assets_sha256.as_deref() != Some(first_sha.as_str())
            {
                break m.assets_sha256.clone().unwrap();
            }
        };
        assert_ne!(first_sha, second_sha);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn live_module_allows_missing_disk_assets_during_dev() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("no-disk-assets-mod");
        std::fs::create_dir_all(&mod_dir).unwrap();
        std::fs::write(
            mod_dir.join("module.json"),
            serde_json::json!({
                "id": "local/live-missing-assets",
                "version": "0.1.0",
                "protocol": crate::wasm::PROTOCOL_VERSION,
                "wasm": "mod.wasm",
                "assets": "dist-not-built-yet",
                "capabilities": ["storage:self"]
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            mod_dir.join("mod.wasm"),
            crate::bundle::test_network_listener_wasm(),
        )
        .unwrap();

        let live_srv = serve_live_module(LiveServerOptions {
            dir: mod_dir,
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            poll_interval: Duration::from_millis(200),
        })
        .await
        .expect("live server starts without disk assets");

        let center_home = tempfile::tempdir().unwrap();
        let center = KernelRuntime::start(
            KernelConfig::center(center_home.path())
                .with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("center starts");

        let peer_home = tempfile::tempdir().unwrap();
        let peer_paths = RidePaths::new(peer_home.path());
        std::fs::copy(
            RidePaths::new(center_home.path()).jwt_key(),
            peer_paths.jwt_key(),
        )
        .unwrap();
        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", center.port().unwrap()))
                .with_paths(peer_paths),
        )
        .await
        .expect("peer starts");

        peer.bundles_install_url(&live_srv.url, &[])
            .await
            .expect("install live module without disk assets");
        let synced = peer.current_modules();
        let entry = synced
            .iter()
            .find(|m| m.id == "local/live-missing-assets")
            .expect("synced module");
        assert_eq!(entry.assets_sha256, None);
    }
}
