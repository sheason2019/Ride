use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
#[cfg(any(desktop, target_os = "android"))]
use std::time::Instant;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::ipc::Channel;
use tauri::{AppHandle, State};
use tokio::sync::Mutex;

use crate::error::Failure;

use super::HostState;

pub const RELEASE_REPO: &str = "sheason2019/Ride";
pub const RELEASE_PAGE_URL: &str = "https://github.com/sheason2019/Ride/releases";
const UPDATER_RAW_BASE: &str = "https://raw.githubusercontent.com/sheason2019/Ride/updater";
const STABLE_RELEASE_LATEST_URL: &str =
    "https://github.com/sheason2019/Ride/releases/latest/download/latest.json";
pub const ANDROID_TARGET_KEY: &str = "android-aarch64";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
#[cfg(any(desktop, target_os = "android"))]
const PROGRESS_THROTTLE_MS: u128 = 80;
const CURRENT_APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    Stable,
    Beta,
}

impl UpdateChannel {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stable" => Some(Self::Stable),
            "beta" => Some(Self::Beta),
            _ => None,
        }
    }

    pub fn default_for_version(version: &str) -> Self {
        match parse_semver(version) {
            Ok(parsed) if !parsed.pre.is_empty() => Self::Beta,
            _ => Self::Stable,
        }
    }
}

pub fn resolve_update_channel(
    explicit: Option<UpdateChannel>,
    stored: Option<&str>,
    current_version: &str,
) -> UpdateChannel {
    explicit
        .or_else(|| stored.and_then(UpdateChannel::parse))
        .unwrap_or_else(|| UpdateChannel::default_for_version(current_version))
}

pub fn manifest_urls(channel: UpdateChannel) -> Vec<String> {
    match channel {
        UpdateChannel::Stable => vec![
            format!("{UPDATER_RAW_BASE}/stable.json"),
            STABLE_RELEASE_LATEST_URL.to_string(),
        ],
        UpdateChannel::Beta => vec![format!("{UPDATER_RAW_BASE}/beta.json")],
    }
}

pub fn release_page_url_for_version(version: Option<&str>) -> String {
    match version.map(str::trim).filter(|v| !v.is_empty()) {
        Some(ver) => format!(
            "https://github.com/{RELEASE_REPO}/releases/tag/v{}",
            ver.trim_start_matches('v')
        ),
        None => RELEASE_PAGE_URL.to_string(),
    }
}

pub fn parse_semver(raw: &str) -> Result<semver::Version, Failure> {
    let normalized = raw.trim().trim_start_matches('v');
    semver::Version::parse(normalized)
        .map_err(|err| Failure::invalid(format!("invalid semver `{raw}`: {err}")))
}

pub fn is_newer_version(current: &str, candidate: &str) -> Result<bool, Failure> {
    Ok(parse_semver(candidate)? > parse_semver(current)?)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AppUpdateStatus {
    UpToDate,
    UpdateAvailable,
    UnsupportedPlatform,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppUpdateCheckResult {
    pub status: AppUpdateStatus,
    pub channel: UpdateChannel,
    pub current_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pub_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_url: Option<String>,
    pub release_page_url: String,
    pub can_install_in_app: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum AppUpdateProgressEvent {
    Downloading {
        bytes_done: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        bytes_total: Option<u64>,
    },
    Verifying,
    Installing,
    Restarting,
    ApkReady {
        apk_path: String,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AppUpdateInstallResult {
    Restarting,
    ApkReady { apk_path: String },
    UpToDate,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateManifestPlatform {
    pub url: String,
    #[serde(default)]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub pub_date: Option<String>,
    #[serde(default)]
    pub platforms: HashMap<String, UpdateManifestPlatform>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAndroidUpdate {
    pub channel: UpdateChannel,
    pub version: String,
    pub url: String,
    pub sha256: String,
}

pub fn validate_sha256_hex(raw: &str) -> Result<String, Failure> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(trimmed)
    } else {
        Err(Failure {
            code: "update_invalid_manifest".into(),
            message: "update manifest is missing a valid SHA-256 digest".into(),
            detail: None,
        })
    }
}

pub fn validate_https_download_url(raw: &str) -> Result<url::Url, Failure> {
    let parsed = url::Url::parse(raw.trim()).map_err(|err| Failure {
        code: "update_invalid_manifest".into(),
        message: format!("invalid update download URL: {err}"),
        detail: None,
    })?;
    if parsed.scheme() != "https" {
        return Err(Failure {
            code: "update_invalid_manifest".into(),
            message: "update download URL must use https".into(),
            detail: None,
        });
    }
    Ok(parsed)
}

pub fn parse_update_manifest(raw: &str) -> Result<UpdateManifest, Failure> {
    serde_json::from_str(raw).map_err(|err| Failure {
        code: "update_invalid_manifest".into(),
        message: format!("failed to parse update manifest: {err}"),
        detail: None,
    })
}

pub fn evaluate_android_manifest(
    manifest: &UpdateManifest,
    channel: UpdateChannel,
    current_version: &str,
) -> Result<(AppUpdateCheckResult, Option<PendingAndroidUpdate>), Failure> {
    let normalized_version = parse_semver(&manifest.version)?.to_string();
    if !is_newer_version(current_version, &normalized_version)? {
        return Ok((up_to_date_result(channel, current_version), None));
    }

    let release_page_url = release_page_url_for_version(Some(&normalized_version));
    let Some(platform) = manifest.platforms.get(ANDROID_TARGET_KEY) else {
        return Ok((
            AppUpdateCheckResult {
                status: AppUpdateStatus::UnsupportedPlatform,
                channel,
                current_version: current_version.to_string(),
                version: Some(normalized_version),
                notes: clean_notes(manifest.notes.as_deref()),
                pub_date: manifest.pub_date.clone(),
                download_url: None,
                release_page_url,
                can_install_in_app: false,
            },
            None,
        ));
    };

    let url = validate_https_download_url(&platform.url)?;
    let sha256 = validate_sha256_hex(platform.sha256.as_deref().unwrap_or_default())?;
    let pending = PendingAndroidUpdate {
        channel,
        version: normalized_version.clone(),
        url: url.to_string(),
        sha256,
    };
    let result = AppUpdateCheckResult {
        status: AppUpdateStatus::UpdateAvailable,
        channel,
        current_version: current_version.to_string(),
        version: Some(normalized_version),
        notes: clean_notes(manifest.notes.as_deref()),
        pub_date: manifest.pub_date.clone(),
        download_url: Some(pending.url.clone()),
        release_page_url,
        can_install_in_app: true,
    };
    Ok((result, Some(pending)))
}

pub fn apk_cache_file_path(cache_root: &Path, version: &str) -> PathBuf {
    let safe_ver: String = version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    cache_root
        .join("updates")
        .join(format!("ride-{safe_ver}.apk"))
}

pub fn compute_file_sha256(path: &Path) -> std::io::Result<String> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

pub fn cleanup_stale_apks(updates_dir: &Path, keep_filename: Option<&str>) {
    let Ok(entries) = std::fs::read_dir(updates_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if keep_filename.is_some_and(|keep| keep == name_str.as_ref()) {
            continue;
        }
        if name_str.ends_with(".apk") || name_str.ends_with(".apk.part") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn clean_notes(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn up_to_date_result(channel: UpdateChannel, current_version: &str) -> AppUpdateCheckResult {
    AppUpdateCheckResult {
        status: AppUpdateStatus::UpToDate,
        channel,
        current_version: current_version.to_string(),
        version: None,
        notes: None,
        pub_date: None,
        download_url: None,
        release_page_url: RELEASE_PAGE_URL.to_string(),
        can_install_in_app: false,
    }
}

#[cfg(any(desktop, target_os = "android"))]
struct ProgressEmitter<'a> {
    channel: &'a Channel<AppUpdateProgressEvent>,
    bytes_done: u64,
    last_emitted_bytes: u64,
    last_emitted_at: Instant,
}

#[cfg(any(desktop, target_os = "android"))]
impl<'a> ProgressEmitter<'a> {
    fn new(channel: &'a Channel<AppUpdateProgressEvent>) -> Self {
        Self {
            channel,
            bytes_done: 0,
            last_emitted_bytes: 0,
            last_emitted_at: Instant::now() - Duration::from_secs(1),
        }
    }

    fn on_chunk(&mut self, chunk_len: usize, bytes_total: Option<u64>) {
        self.bytes_done = self.bytes_done.saturating_add(chunk_len as u64);
        let elapsed_ms = self.last_emitted_at.elapsed().as_millis();
        let finished = bytes_total.is_some_and(|total| self.bytes_done >= total);
        if finished || self.last_emitted_bytes == 0 || elapsed_ms >= PROGRESS_THROTTLE_MS {
            self.last_emitted_bytes = self.bytes_done;
            self.last_emitted_at = Instant::now();
            let _ = self.channel.send(AppUpdateProgressEvent::Downloading {
                bytes_done: self.bytes_done,
                bytes_total,
            });
        }
    }
}

#[cfg(desktop)]
struct PendingDesktopUpdate {
    channel: UpdateChannel,
    update: tauri_plugin_updater::Update,
}

#[derive(Default)]
pub struct UpdaterRuntimeState {
    install_lock: Mutex<()>,
    #[cfg(desktop)]
    pending: Mutex<Option<PendingDesktopUpdate>>,
    #[cfg(target_os = "android")]
    pending: Mutex<Option<PendingAndroidUpdate>>,
}

fn active_channel(state: &HostState, explicit: Option<UpdateChannel>) -> UpdateChannel {
    let stored = state
        .shared_state()
        .get("update_channel")
        .and_then(|v| v.as_str().map(str::to_string));
    resolve_update_channel(explicit, stored.as_deref(), CURRENT_APP_VERSION)
}

#[cfg(desktop)]
async fn flush_peer_async(state: &HostState) {
    if let Some(peer) = state.optional_peer() {
        let _ = tokio::time::timeout(Duration::from_millis(800), peer.flush()).await;
    }
}

#[cfg(desktop)]
fn build_desktop_updater(
    app: &AppHandle,
    state: &HostState,
    channel: UpdateChannel,
) -> Result<tauri_plugin_updater::Updater, Failure> {
    use tauri_plugin_updater::UpdaterExt;

    let endpoints = manifest_urls(channel)
        .into_iter()
        .map(|raw| url::Url::parse(&raw))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| Failure::internal(format!("invalid updater endpoint URL: {err}")))?;
    let host_state = state.clone();
    app.updater_builder()
        .endpoints(endpoints)
        .map_err(map_desktop_updater_error)?
        .timeout(REQUEST_TIMEOUT)
        .on_before_exit(move || {
            host_state.shutdown_peer();
        })
        .build()
        .map_err(map_desktop_updater_error)
}

#[cfg(desktop)]
fn is_readonly_install_error(err: &tauri_plugin_updater::Error) -> bool {
    let text = err.to_string().to_ascii_lowercase();
    text.contains("read-only file system")
        || text.contains("permission denied")
        || text.contains("apptranslocation")
        || text.contains("os error 30")
        || text.contains("os error 13")
}

#[cfg(desktop)]
fn map_desktop_updater_error(err: tauri_plugin_updater::Error) -> Failure {
    use tauri_plugin_updater::Error;
    match &err {
        Error::Reqwest(_) => Failure {
            code: "update_network".into(),
            message: err.to_string(),
            detail: None,
        },
        Error::SignatureUtf8(_) | Error::Base64(_) | Error::Minisign(_) => Failure {
            code: "update_signature_invalid".into(),
            message: err.to_string(),
            detail: None,
        },
        Error::Io(_) if is_readonly_install_error(&err) => Failure {
            code: "update_readonly_location".into(),
            message: err.to_string(),
            detail: None,
        },
        _ => Failure {
            code: "update_failed".into(),
            message: err.to_string(),
            detail: None,
        },
    }
}

#[cfg(desktop)]
fn check_result_from_desktop_update(
    channel: UpdateChannel,
    update: &tauri_plugin_updater::Update,
) -> AppUpdateCheckResult {
    let pub_date = update
        .raw_json
        .get("pub_date")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    AppUpdateCheckResult {
        status: AppUpdateStatus::UpdateAvailable,
        channel,
        current_version: update.current_version.clone(),
        version: Some(update.version.clone()),
        notes: clean_notes(update.body.as_deref()),
        pub_date,
        download_url: Some(update.download_url.to_string()),
        release_page_url: release_page_url_for_version(Some(&update.version)),
        can_install_in_app: true,
    }
}

#[cfg(desktop)]
async fn check_desktop_update(
    app: &AppHandle,
    state: &HostState,
    channel: UpdateChannel,
) -> Result<AppUpdateCheckResult, Failure> {
    let updater = build_desktop_updater(app, state, channel)?;
    match updater.check().await {
        Ok(Some(update)) => {
            let result = check_result_from_desktop_update(channel, &update);
            *state.updater().pending.lock().await = Some(PendingDesktopUpdate { channel, update });
            Ok(result)
        }
        Ok(None) | Err(tauri_plugin_updater::Error::ReleaseNotFound) => {
            *state.updater().pending.lock().await = None;
            Ok(up_to_date_result(channel, CURRENT_APP_VERSION))
        }
        Err(
            tauri_plugin_updater::Error::TargetNotFound(_)
            | tauri_plugin_updater::Error::TargetsNotFound(_),
        ) => {
            *state.updater().pending.lock().await = None;
            Ok(AppUpdateCheckResult {
                status: AppUpdateStatus::UnsupportedPlatform,
                channel,
                current_version: CURRENT_APP_VERSION.to_string(),
                version: None,
                notes: None,
                pub_date: None,
                download_url: None,
                release_page_url: RELEASE_PAGE_URL.to_string(),
                can_install_in_app: false,
            })
        }
        Err(err) => Err(map_desktop_updater_error(err)),
    }
}

#[cfg(desktop)]
async fn install_desktop_update(
    app: &AppHandle,
    state: &HostState,
    channel: UpdateChannel,
    on_event: Channel<AppUpdateProgressEvent>,
) -> Result<AppUpdateInstallResult, Failure> {
    let cached = {
        let mut slot = state.updater().pending.lock().await;
        match slot.take() {
            Some(pending) if pending.channel == channel => Some(pending.update),
            _ => None,
        }
    };

    let update = match cached {
        Some(update) => update,
        None => {
            let updater = build_desktop_updater(app, state, channel)?;
            match updater.check().await {
                Ok(Some(update)) => update,
                Ok(None) | Err(tauri_plugin_updater::Error::ReleaseNotFound) => {
                    return Ok(AppUpdateInstallResult::UpToDate);
                }
                Err(err) => return Err(map_desktop_updater_error(err)),
            }
        }
    };

    let mut emitter = ProgressEmitter::new(&on_event);
    let verify_channel = on_event.clone();
    let bytes = update
        .download(
            |chunk_len, total| emitter.on_chunk(chunk_len, total),
            move || {
                let _ = verify_channel.send(AppUpdateProgressEvent::Verifying);
            },
        )
        .await
        .map_err(map_desktop_updater_error)?;

    let _ = on_event.send(AppUpdateProgressEvent::Installing);

    #[cfg(windows)]
    flush_peer_async(state).await;

    update.install(&bytes).map_err(map_desktop_updater_error)?;

    let _ = on_event.send(AppUpdateProgressEvent::Restarting);

    #[cfg(not(windows))]
    {
        flush_peer_async(state).await;
        let restart_app = app.clone();
        let restart_state = state.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            restart_state.shutdown_peer();
            restart_app.restart();
        });
    }

    Ok(AppUpdateInstallResult::Restarting)
}

pub fn build_tls_client_with_der_roots<'a>(
    ders: impl IntoIterator<Item = &'a [u8]>,
    timeout: Option<Duration>,
) -> Result<reqwest::Client, Failure> {
    ride_kernel::ensure_rustls_provider();
    let certs: Vec<reqwest::Certificate> = ders
        .into_iter()
        .map(|der| {
            reqwest::Certificate::from_der(der).map_err(|err| Failure {
                code: "update_network".into(),
                message: format!("invalid TLS root certificate DER: {err}"),
                detail: None,
            })
        })
        .collect::<Result<_, _>>()?;
    if certs.is_empty() {
        return Err(Failure {
            code: "update_network".into(),
            message: "TLS root certificate store is empty".into(),
            detail: None,
        });
    }
    let mut builder = reqwest::Client::builder()
        .user_agent(format!("ride-tauri/{CURRENT_APP_VERSION}"))
        .tls_certs_only(certs);
    if let Some(t) = timeout {
        builder = builder.timeout(t);
    }
    builder.build().map_err(|err| Failure {
        code: "update_network".into(),
        message: format!("failed to create HTTP client: {err}"),
        detail: None,
    })
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn build_mobile_http_client(timeout: Option<Duration>) -> Result<reqwest::Client, Failure> {
    #[cfg(target_os = "android")]
    {
        build_tls_client_with_der_roots(
            webpki_root_certs::TLS_SERVER_ROOT_CERTS
                .iter()
                .map(AsRef::as_ref),
            timeout,
        )
    }
    #[cfg(not(target_os = "android"))]
    {
        ride_kernel::ensure_rustls_provider();
        let mut builder =
            reqwest::Client::builder().user_agent(format!("ride-tauri/{CURRENT_APP_VERSION}"));
        if let Some(t) = timeout {
            builder = builder.timeout(t);
        }
        builder.build().map_err(|err| Failure {
            code: "update_network".into(),
            message: format!("failed to create HTTP client: {err}"),
            detail: None,
        })
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
async fn fetch_mobile_manifest(channel: UpdateChannel) -> Result<Option<UpdateManifest>, Failure> {
    let client = build_mobile_http_client(Some(REQUEST_TIMEOUT))?;
    let mut last_err: Option<Failure> = None;
    for endpoint in manifest_urls(channel) {
        match client.get(&endpoint).send().await {
            Ok(resp) if resp.status().is_success() => {
                if resp.status() == reqwest::StatusCode::NO_CONTENT {
                    return Ok(None);
                }
                let text = resp.text().await.map_err(|err| Failure {
                    code: "update_network".into(),
                    message: format!("failed to read update manifest: {err}"),
                    detail: None,
                })?;
                return parse_update_manifest(&text).map(Some);
            }
            Ok(resp) if resp.status() == reqwest::StatusCode::NOT_FOUND => continue,
            Ok(resp) => {
                last_err = Some(Failure {
                    code: "update_network".into(),
                    message: format!("update endpoint returned HTTP {}", resp.status().as_u16()),
                    detail: Some(endpoint),
                });
            }
            Err(err) => {
                last_err = Some(Failure {
                    code: "update_network".into(),
                    message: err.to_string(),
                    detail: Some(endpoint),
                });
            }
        }
    }
    match last_err {
        Some(err) => Err(err),
        None => Ok(None),
    }
}

#[cfg(target_os = "android")]
async fn check_android_update(
    state: &HostState,
    channel: UpdateChannel,
) -> Result<AppUpdateCheckResult, Failure> {
    let Some(manifest) = fetch_mobile_manifest(channel).await? else {
        *state.updater().pending.lock().await = None;
        return Ok(up_to_date_result(channel, CURRENT_APP_VERSION));
    };
    let (result, pending) = evaluate_android_manifest(&manifest, channel, CURRENT_APP_VERSION)?;
    *state.updater().pending.lock().await = pending;
    Ok(result)
}

#[cfg(target_os = "android")]
async fn install_android_update(
    app: &AppHandle,
    state: &HostState,
    channel: UpdateChannel,
    on_event: Channel<AppUpdateProgressEvent>,
) -> Result<AppUpdateInstallResult, Failure> {
    use futures::StreamExt;
    use tauri::Manager;
    use tokio::io::AsyncWriteExt;

    let cached = {
        let slot = state.updater().pending.lock().await;
        slot.clone().filter(|p| p.channel == channel)
    };
    let pending = match cached {
        Some(pending) => pending,
        None => {
            check_android_update(state, channel).await?;
            match state.updater().pending.lock().await.clone() {
                Some(pending) if pending.channel == channel => pending,
                _ => return Ok(AppUpdateInstallResult::UpToDate),
            }
        }
    };

    let cache_root = app.path().app_cache_dir().map_err(|err| {
        Failure::internal(format!(
            "failed to resolve Android app cache directory: {err}"
        ))
    })?;
    let target_path = apk_cache_file_path(&cache_root, &pending.version);
    let updates_dir = target_path
        .parent()
        .ok_or_else(|| Failure::internal("invalid APK cache path"))?;
    tokio::fs::create_dir_all(updates_dir)
        .await
        .map_err(|err| {
            Failure::internal(format!("failed to prepare APK cache directory: {err}"))
        })?;

    let target_name = target_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string);
    cleanup_stale_apks(updates_dir, target_name.as_deref());

    if target_path.exists()
        && let Ok(existing_hash) = compute_file_sha256(&target_path)
        && existing_hash.eq_ignore_ascii_case(&pending.sha256)
    {
        let apk_path = target_path.to_string_lossy().to_string();
        let _ = on_event.send(AppUpdateProgressEvent::ApkReady {
            apk_path: apk_path.clone(),
        });
        return Ok(AppUpdateInstallResult::ApkReady { apk_path });
    }

    let part_path = target_path.with_extension("apk.part");
    let client = build_mobile_http_client(None)?;
    let resp = client
        .get(&pending.url)
        .send()
        .await
        .map_err(|err| Failure {
            code: "update_network".into(),
            message: format!("failed to download Android APK: {err}"),
            detail: None,
        })?;
    if !resp.status().is_success() {
        return Err(Failure {
            code: "update_network".into(),
            message: format!("APK download returned HTTP {}", resp.status().as_u16()),
            detail: None,
        });
    }

    let total = resp.content_length();
    let mut file = tokio::fs::File::create(&part_path)
        .await
        .map_err(|err| Failure::internal(format!("failed to create APK temp file: {err}")))?;
    let mut hasher = Sha256::new();
    let mut emitter = ProgressEmitter::new(&on_event);
    let mut stream = resp.bytes_stream();

    while let Some(chunk) = stream.next().await {
        let bytes = match chunk {
            Ok(bytes) => bytes,
            Err(err) => {
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(Failure {
                    code: "update_network".into(),
                    message: format!("APK download interrupted: {err}"),
                    detail: None,
                });
            }
        };
        hasher.update(&bytes);
        if let Err(err) = file.write_all(&bytes).await {
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err(Failure::internal(format!(
                "failed to write APK chunk: {err}"
            )));
        }
        emitter.on_chunk(bytes.len(), total);
    }
    file.flush()
        .await
        .map_err(|err| Failure::internal(format!("failed to flush downloaded APK: {err}")))?;
    drop(file);

    let _ = on_event.send(AppUpdateProgressEvent::Verifying);
    let actual_sha256 = hex_encode(&hasher.finalize());
    if !actual_sha256.eq_ignore_ascii_case(&pending.sha256) {
        let _ = tokio::fs::remove_file(&part_path).await;
        return Err(Failure {
            code: "update_checksum_mismatch".into(),
            message: "downloaded APK SHA-256 verification failed".into(),
            detail: Some(format!("expected {}, got {actual_sha256}", pending.sha256)),
        });
    }

    tokio::fs::rename(&part_path, &target_path)
        .await
        .map_err(|err| Failure::internal(format!("failed to finalize APK file: {err}")))?;

    let apk_path = target_path.to_string_lossy().to_string();
    let _ = on_event.send(AppUpdateProgressEvent::ApkReady {
        apk_path: apk_path.clone(),
    });
    Ok(AppUpdateInstallResult::ApkReady { apk_path })
}

#[cfg(target_os = "ios")]
async fn check_ios_update(channel: UpdateChannel) -> Result<AppUpdateCheckResult, Failure> {
    let Some(manifest) = fetch_mobile_manifest(channel).await? else {
        return Ok(up_to_date_result(channel, CURRENT_APP_VERSION));
    };
    let normalized_version = parse_semver(&manifest.version)?.to_string();
    if !is_newer_version(CURRENT_APP_VERSION, &normalized_version)? {
        return Ok(up_to_date_result(channel, CURRENT_APP_VERSION));
    }
    Ok(AppUpdateCheckResult {
        status: AppUpdateStatus::UnsupportedPlatform,
        channel,
        current_version: CURRENT_APP_VERSION.to_string(),
        version: Some(normalized_version.clone()),
        notes: clean_notes(manifest.notes.as_deref()),
        pub_date: manifest.pub_date,
        download_url: None,
        release_page_url: release_page_url_for_version(Some(&normalized_version)),
        can_install_in_app: false,
    })
}

#[tauri::command]
pub async fn app_update_check(
    app: AppHandle,
    state: State<'_, HostState>,
    channel: Option<UpdateChannel>,
) -> Result<AppUpdateCheckResult, Failure> {
    let resolved = active_channel(&state, channel);
    #[cfg(desktop)]
    {
        check_desktop_update(&app, &state, resolved).await
    }
    #[cfg(target_os = "android")]
    {
        let _ = app;
        check_android_update(&state, resolved).await
    }
    #[cfg(target_os = "ios")]
    {
        let _ = (app, state);
        check_ios_update(resolved).await
    }
}

#[tauri::command]
pub async fn app_update_install(
    app: AppHandle,
    state: State<'_, HostState>,
    channel: Option<UpdateChannel>,
    on_event: Channel<AppUpdateProgressEvent>,
) -> Result<AppUpdateInstallResult, Failure> {
    let Ok(_guard) = state.updater().install_lock.try_lock() else {
        return Err(Failure {
            code: "update_in_progress".into(),
            message: "an update installation is already in progress".into(),
            detail: None,
        });
    };
    let resolved = active_channel(&state, channel);
    #[cfg(desktop)]
    {
        install_desktop_update(&app, &state, resolved, on_event).await
    }
    #[cfg(target_os = "android")]
    {
        install_android_update(&app, &state, resolved, on_event).await
    }
    #[cfg(target_os = "ios")]
    {
        let _ = (app, state, resolved, on_event);
        Err(Failure {
            code: "update_unsupported_platform".into(),
            message: "in-app updates are not supported on iOS".into(),
            detail: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_default_channel_from_current_semver() {
        assert_eq!(
            UpdateChannel::default_for_version("0.1.2-rc.2"),
            UpdateChannel::Beta
        );
        assert_eq!(
            UpdateChannel::default_for_version("0.1.2-dev.1"),
            UpdateChannel::Beta
        );
        assert_eq!(
            UpdateChannel::default_for_version("0.1.2"),
            UpdateChannel::Stable
        );

        assert_eq!(
            resolve_update_channel(None, None, "0.1.2-rc.2"),
            UpdateChannel::Beta
        );
        assert_eq!(
            resolve_update_channel(None, Some("stable"), "0.1.2-rc.2"),
            UpdateChannel::Stable
        );
        assert_eq!(
            resolve_update_channel(Some(UpdateChannel::Beta), Some("stable"), "0.1.2"),
            UpdateChannel::Beta
        );
    }

    #[test]
    fn compares_prerelease_and_stable_versions_monotonically() {
        assert!(is_newer_version("0.1.2-rc.2", "0.1.2-rc.3").unwrap());
        assert!(is_newer_version("0.1.2-rc.2", "0.1.2").unwrap());
        assert!(is_newer_version("0.1.2", "0.1.3-rc.1").unwrap());
        assert!(!is_newer_version("0.1.2-rc.2", "0.1.2-rc.2").unwrap());
        assert!(!is_newer_version("0.1.2-rc.2", "0.1.1").unwrap());
        assert!(!is_newer_version("0.1.2", "0.1.2-rc.9").unwrap());
    }

    #[test]
    fn builds_channel_manifest_urls_cleanly() {
        let stable = manifest_urls(UpdateChannel::Stable);
        assert_eq!(stable.len(), 2);
        assert!(stable[0].ends_with("/stable.json"));
        assert!(stable[1].ends_with("/releases/latest/download/latest.json"));

        let beta = manifest_urls(UpdateChannel::Beta);
        assert_eq!(beta.len(), 1);
        assert!(beta[0].ends_with("/beta.json"));
    }

    #[test]
    fn evaluates_android_manifest_for_newer_and_older_versions() {
        let valid_hash = "a".repeat(64);
        let raw = format!(
            r#"{{
              "version": "0.1.2-rc.3",
              "notes": "Bug fixes and improvements",
              "pub_date": "2026-12-29T14:00:00Z",
              "platforms": {{
                "darwin-aarch64": {{ "url": "https://example.com/ride.app.tar.gz", "signature": "sig" }},
                "android-aarch64": {{
                  "url": "https://github.com/sheason2019/Ride/releases/download/v0.1.2-rc.3/Ride-v0.1.2-rc.3-android-arm64.apk",
                  "signature": "",
                  "sha256": "{valid_hash}"
                }}
              }}
            }}"#
        );
        let manifest = parse_update_manifest(&raw).unwrap();

        let (res, pending) =
            evaluate_android_manifest(&manifest, UpdateChannel::Beta, "0.1.2-rc.2").unwrap();
        assert_eq!(res.status, AppUpdateStatus::UpdateAvailable);
        assert!(res.can_install_in_app);
        assert_eq!(res.version.as_deref(), Some("0.1.2-rc.3"));
        assert_eq!(
            res.release_page_url,
            "https://github.com/sheason2019/Ride/releases/tag/v0.1.2-rc.3"
        );
        let pending = pending.expect("pending android update");
        assert_eq!(pending.sha256, valid_hash);

        let (same, no_pending) =
            evaluate_android_manifest(&manifest, UpdateChannel::Beta, "0.1.2-rc.3").unwrap();
        assert_eq!(same.status, AppUpdateStatus::UpToDate);
        assert!(no_pending.is_none());

        let (downgrade, no_pending) =
            evaluate_android_manifest(&manifest, UpdateChannel::Stable, "0.1.2").unwrap();
        assert_eq!(downgrade.status, AppUpdateStatus::UpToDate);
        assert!(no_pending.is_none());
    }

    #[test]
    fn rejects_non_https_or_bad_sha256_in_android_manifest() {
        let insecure = parse_update_manifest(
            r#"{
              "version": "0.2.0",
              "platforms": {
                "android-aarch64": {
                  "url": "http://example.com/ride.apk",
                  "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                }
              }
            }"#,
        )
        .unwrap();
        let err = evaluate_android_manifest(&insecure, UpdateChannel::Stable, "0.1.2").unwrap_err();
        assert_eq!(err.code, "update_invalid_manifest");

        let bad_hash = parse_update_manifest(
            r#"{
              "version": "0.2.0",
              "platforms": {
                "android-aarch64": {
                  "url": "https://example.com/ride.apk",
                  "sha256": "not-a-sha256"
                }
              }
            }"#,
        )
        .unwrap();
        let err = evaluate_android_manifest(&bad_hash, UpdateChannel::Stable, "0.1.2").unwrap_err();
        assert_eq!(err.code, "update_invalid_manifest");
    }

    #[test]
    fn computes_sha256_and_cleans_stale_apk_files() {
        let tmp = std::env::temp_dir().join(format!("ride-upd-test-{}", uuid::Uuid::new_v4()));
        let updates = tmp.join("updates");
        std::fs::create_dir_all(&updates).unwrap();

        let keep = apk_cache_file_path(&tmp, "0.1.2-rc.3");
        let stale = updates.join("ride-0.1.2-rc.2.apk");
        let partial = updates.join("ride-0.1.2-rc.3.apk.part");
        std::fs::write(&keep, b"abc").unwrap();
        std::fs::write(&stale, b"old").unwrap();
        std::fs::write(&partial, b"partial").unwrap();

        let hash = compute_file_sha256(&keep).unwrap();
        assert_eq!(hash.len(), 64);
        assert_eq!(
            hash,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        let keep_name = keep.file_name().and_then(|n| n.to_str());
        cleanup_stale_apks(&updates, keep_name);
        assert!(keep.exists());
        assert!(!stale.exists());
        assert!(!partial.exists());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn parses_webpki_root_certs_into_reqwest_tls_client_and_rejects_invalid_der() {
        let client = build_tls_client_with_der_roots(
            webpki_root_certs::TLS_SERVER_ROOT_CERTS
                .iter()
                .map(AsRef::as_ref),
            Some(REQUEST_TIMEOUT),
        )
        .expect("reqwest client with bundled webpki root certs should build cleanly");
        drop(client);

        let empty_err = build_tls_client_with_der_roots(std::iter::empty(), None).unwrap_err();
        assert_eq!(empty_err.code, "update_network");

        let bad_err = build_tls_client_with_der_roots([b"not-a-valid-der-cert".as_slice()], None)
            .unwrap_err();
        assert_eq!(bad_err.code, "update_network");
    }
}
