use std::time::Duration;
#[cfg(any(desktop, target_os = "android"))]
use std::time::Instant;

use ride_kernel::BuildFlavor;
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, State};
use tokio::sync::Mutex;

use crate::error::Failure;

use super::HostState;

mod android;
mod discovery;

pub use android::{
    PendingAndroidUpdate, apk_cache_file_path, cleanup_stale_apks, compute_file_sha256,
};
#[cfg(target_os = "android")]
use android::{check_android_update, install_android_update};
pub use discovery::{
    AndroidAssetCandidate, DesktopAssetPair, GitHubRelease, GitHubReleaseAsset, ReleaseFilter,
    SelectedRelease, SemverChannel, classify_semver_channel, find_android_asset,
    find_desktop_assets, parse_sha256sums_for_file, pr_number_from_version,
    select_candidate_release,
};
use discovery::{fetch_releases, release_page_url, release_page_url_for_release};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
#[cfg(any(desktop, target_os = "android"))]
const PROGRESS_THROTTLE_MS: u128 = 80;
const CURRENT_APP_VERSION: &str = ride_kernel::BUILD_INFO.version;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    Stable,
    Beta,
    Pr,
}

impl UpdateChannel {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stable" => Some(Self::Stable),
            "beta" => Some(Self::Beta),
            "pr" => Some(Self::Pr),
            _ => None,
        }
    }

    pub fn default_for_version(version: &str) -> Self {
        match parse_semver(version) {
            Ok(parsed) => match classify_semver_channel(&parsed) {
                SemverChannel::Beta => Self::Beta,
                SemverChannel::Pr(_) => Self::Pr,
                SemverChannel::Stable | SemverChannel::Debug => Self::Stable,
            },
            Err(_) => Self::Stable,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedUpdateTarget {
    pub flavor: BuildFlavor,
    pub channel: UpdateChannel,
    pub pr_number: Option<u64>,
    pub filter: Option<ReleaseFilter>,
}

pub fn resolve_update_target(
    flavor: BuildFlavor,
    explicit: Option<UpdateChannel>,
    stored: Option<&str>,
    current_version: &str,
) -> ResolvedUpdateTarget {
    match flavor {
        BuildFlavor::Debug => ResolvedUpdateTarget {
            flavor,
            channel: UpdateChannel::Stable,
            pr_number: None,
            filter: None,
        },
        BuildFlavor::Dev => {
            let pr_number = pr_number_from_version(current_version);
            ResolvedUpdateTarget {
                flavor,
                channel: UpdateChannel::Pr,
                pr_number,
                filter: pr_number.map(ReleaseFilter::Pr),
            }
        }
        BuildFlavor::Prod => {
            let picked = explicit
                .filter(|c| *c != UpdateChannel::Pr)
                .or_else(|| {
                    stored
                        .and_then(UpdateChannel::parse)
                        .filter(|c| *c != UpdateChannel::Pr)
                })
                .unwrap_or_else(
                    || match UpdateChannel::default_for_version(current_version) {
                        UpdateChannel::Beta => UpdateChannel::Beta,
                        _ => UpdateChannel::Stable,
                    },
                );
            let filter = match picked {
                UpdateChannel::Stable => ReleaseFilter::Stable,
                UpdateChannel::Beta | UpdateChannel::Pr => ReleaseFilter::Beta,
            };
            ResolvedUpdateTarget {
                flavor,
                channel: picked,
                pr_number: None,
                filter: Some(filter),
            }
        }
    }
}

pub fn parse_semver(raw: &str) -> Result<semver::Version, Failure> {
    let trimmed = raw.trim();
    let normalized = trimmed.strip_prefix('v').unwrap_or(trimmed);
    semver::Version::parse(normalized)
        .map_err(|err| Failure::invalid(format!("invalid semver `{raw}`: {err}")))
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
    pub flavor: BuildFlavor,
    pub channel: UpdateChannel,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_number: Option<u64>,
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

pub fn validate_sha256_hex(raw: &str) -> Result<String, Failure> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(trimmed)
    } else {
        Err(Failure {
            code: "update_invalid_manifest".into(),
            message: "release metadata is missing a valid SHA-256 digest".into(),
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

fn clean_notes(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn up_to_date_result(target: ResolvedUpdateTarget, current_version: &str) -> AppUpdateCheckResult {
    AppUpdateCheckResult {
        status: AppUpdateStatus::UpToDate,
        flavor: target.flavor,
        channel: target.channel,
        pr_number: target.pr_number,
        current_version: current_version.to_string(),
        version: None,
        notes: None,
        pub_date: None,
        download_url: None,
        release_page_url: release_page_url(),
        can_install_in_app: false,
    }
}

fn unsupported_result(
    target: ResolvedUpdateTarget,
    current_version: &str,
    selected: Option<&SelectedRelease>,
) -> AppUpdateCheckResult {
    match selected {
        Some(sel) => {
            let ver = sel.version.to_string();
            AppUpdateCheckResult {
                status: AppUpdateStatus::UnsupportedPlatform,
                flavor: target.flavor,
                channel: target.channel,
                pr_number: target.pr_number,
                current_version: current_version.to_string(),
                version: Some(ver.clone()),
                notes: clean_notes(sel.release.body.as_deref()),
                pub_date: sel.release.published_at.clone(),
                download_url: None,
                release_page_url: release_page_url_for_release(&sel.release, &ver),
                can_install_in_app: false,
            }
        }
        None => AppUpdateCheckResult {
            status: AppUpdateStatus::UnsupportedPlatform,
            flavor: target.flavor,
            channel: target.channel,
            pr_number: target.pr_number,
            current_version: current_version.to_string(),
            version: None,
            notes: None,
            pub_date: None,
            download_url: None,
            release_page_url: release_page_url(),
            can_install_in_app: false,
        },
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

fn active_target(state: &HostState, explicit: Option<UpdateChannel>) -> ResolvedUpdateTarget {
    let flavor = ride_kernel::default_build_flavor();
    let stored = state
        .shared_state()
        .get("update_channel")
        .and_then(|v| v.as_str().map(str::to_string));
    resolve_update_target(flavor, explicit, stored.as_deref(), CURRENT_APP_VERSION)
}

#[cfg(desktop)]
async fn flush_peer_async(state: &HostState) {
    if let Some(peer) = state.optional_peer() {
        let _ = tokio::time::timeout(Duration::from_millis(800), peer.flush()).await;
    }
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
        Error::SignatureUtf8(_)
        | Error::Base64(_)
        | Error::Minisign(_)
        | Error::MissingSignedVersion
        | Error::SignedVersionMismatch { .. } => Failure {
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
async fn fetch_text_asset(client: &reqwest::Client, url: &str) -> Result<String, Failure> {
    let resp = client.get(url).send().await.map_err(|err| Failure {
        code: "update_network".into(),
        message: format!("failed to download release metadata asset: {err}"),
        detail: Some(url.to_string()),
    })?;
    if !resp.status().is_success() {
        return Err(Failure {
            code: "update_network".into(),
            message: format!("release asset returned HTTP {}", resp.status().as_u16()),
            detail: Some(url.to_string()),
        });
    }
    resp.text().await.map_err(|err| Failure {
        code: "update_network".into(),
        message: format!("failed to read release asset: {err}"),
        detail: Some(url.to_string()),
    })
}

#[cfg(desktop)]
async fn resolve_desktop_update(
    app: &AppHandle,
    state: &HostState,
    target: ResolvedUpdateTarget,
) -> Result<(AppUpdateCheckResult, Option<tauri_plugin_updater::Update>), Failure> {
    use tauri_plugin_updater::UpdaterExt;

    let Some(filter) = target.filter else {
        let res = if target.flavor == BuildFlavor::Debug {
            unsupported_result(target, CURRENT_APP_VERSION, None)
        } else {
            up_to_date_result(target, CURRENT_APP_VERSION)
        };
        return Ok((res, None));
    };

    let client = build_http_client(Some(REQUEST_TIMEOUT))?;
    let (api_url, releases) = fetch_releases(&client).await?;
    let Some(selected) = select_candidate_release(&releases, CURRENT_APP_VERSION, filter)? else {
        return Ok((up_to_date_result(target, CURRENT_APP_VERSION), None));
    };

    let Some(platform_key) = discovery::current_desktop_target_key() else {
        return Ok((
            unsupported_result(target, CURRENT_APP_VERSION, Some(&selected)),
            None,
        ));
    };
    let Some(pair) = find_desktop_assets(&selected.release.assets, platform_key)? else {
        return Ok((
            unsupported_result(target, CURRENT_APP_VERSION, Some(&selected)),
            None,
        ));
    };

    let sig_text = fetch_text_asset(&client, &pair.sig_url).await?;
    let signature = sig_text.trim();
    if signature.is_empty() {
        return Err(Failure {
            code: "update_signature_invalid".into(),
            message: "release signature asset is empty".into(),
            detail: Some(pair.sig_url),
        });
    }

    let endpoint = url::Url::parse(&api_url)
        .map_err(|err| Failure::internal(format!("invalid GitHub Releases API URL: {err}")))?;
    let host_state = state.clone();
    let updater = app
        .updater_builder()
        .endpoints(vec![endpoint])
        .map_err(map_desktop_updater_error)?
        .timeout(REQUEST_TIMEOUT)
        .on_before_exit(move || {
            host_state.shutdown_peer();
        })
        .build()
        .map_err(map_desktop_updater_error)?;

    let ver_str = selected.version.to_string();
    let mut dynamic = serde_json::Map::new();
    dynamic.insert("version".into(), serde_json::Value::String(ver_str.clone()));
    dynamic.insert(
        "url".into(),
        serde_json::Value::String(pair.asset_url.clone()),
    );
    dynamic.insert(
        "signature".into(),
        serde_json::Value::String(signature.to_string()),
    );
    if let Some(notes) = clean_notes(selected.release.body.as_deref()) {
        dynamic.insert("notes".into(), serde_json::Value::String(notes));
    }
    if let Some(pub_date) = selected.release.published_at.as_deref() {
        dynamic.insert(
            "pub_date".into(),
            serde_json::Value::String(pub_date.to_string()),
        );
    }

    let update = updater
        .restore_update(serde_json::Value::Object(dynamic))
        .map_err(map_desktop_updater_error)?;
    let Some(update) = update else {
        return Ok((up_to_date_result(target, CURRENT_APP_VERSION), None));
    };

    let result = AppUpdateCheckResult {
        status: AppUpdateStatus::UpdateAvailable,
        flavor: target.flavor,
        channel: target.channel,
        pr_number: target.pr_number,
        current_version: update.current_version.clone(),
        version: Some(ver_str.clone()),
        notes: clean_notes(selected.release.body.as_deref()),
        pub_date: selected.release.published_at.clone(),
        download_url: Some(pair.asset_url),
        release_page_url: release_page_url_for_release(&selected.release, &ver_str),
        can_install_in_app: true,
    };
    Ok((result, Some(update)))
}

#[cfg(desktop)]
async fn check_desktop_update(
    app: &AppHandle,
    state: &HostState,
    target: ResolvedUpdateTarget,
) -> Result<AppUpdateCheckResult, Failure> {
    let (result, update) = resolve_desktop_update(app, state, target).await?;
    *state.updater().pending.lock().await = update.map(|u| PendingDesktopUpdate {
        channel: target.channel,
        update: u,
    });
    Ok(result)
}

#[cfg(desktop)]
async fn install_desktop_update(
    app: &AppHandle,
    state: &HostState,
    target: ResolvedUpdateTarget,
    on_event: Channel<AppUpdateProgressEvent>,
) -> Result<AppUpdateInstallResult, Failure> {
    if target.flavor == BuildFlavor::Debug {
        return Err(Failure {
            code: "update_unsupported_platform".into(),
            message: "in-app updates are disabled in local debug builds".into(),
            detail: None,
        });
    }

    let cached = {
        let mut slot = state.updater().pending.lock().await;
        match slot.take() {
            Some(pending) if pending.channel == target.channel => Some(pending.update),
            _ => None,
        }
    };

    let update = match cached {
        Some(update) => update,
        None => match resolve_desktop_update(app, state, target).await?.1 {
            Some(update) => update,
            None => return Ok(AppUpdateInstallResult::UpToDate),
        },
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

fn build_http_client(timeout: Option<Duration>) -> Result<reqwest::Client, Failure> {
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

#[cfg(target_os = "ios")]
async fn check_ios_update(target: ResolvedUpdateTarget) -> Result<AppUpdateCheckResult, Failure> {
    let Some(filter) = target.filter else {
        return Ok(if target.flavor == BuildFlavor::Debug {
            unsupported_result(target, CURRENT_APP_VERSION, None)
        } else {
            up_to_date_result(target, CURRENT_APP_VERSION)
        });
    };
    let client = build_http_client(Some(REQUEST_TIMEOUT))?;
    let (_, releases) = fetch_releases(&client).await?;
    let Some(selected) = select_candidate_release(&releases, CURRENT_APP_VERSION, filter)? else {
        return Ok(up_to_date_result(target, CURRENT_APP_VERSION));
    };
    Ok(unsupported_result(
        target,
        CURRENT_APP_VERSION,
        Some(&selected),
    ))
}

#[tauri::command]
pub async fn app_update_check(
    app: AppHandle,
    state: State<'_, HostState>,
    channel: Option<UpdateChannel>,
) -> Result<AppUpdateCheckResult, Failure> {
    let target = active_target(&state, channel);
    #[cfg(desktop)]
    {
        check_desktop_update(&app, &state, target).await
    }
    #[cfg(target_os = "android")]
    {
        let _ = app;
        check_android_update(&state, target).await
    }
    #[cfg(target_os = "ios")]
    {
        let _ = (app, state);
        check_ios_update(target).await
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
    let target = active_target(&state, channel);
    #[cfg(desktop)]
    {
        install_desktop_update(&app, &state, target, on_event).await
    }
    #[cfg(target_os = "android")]
    {
        install_android_update(&app, &state, target, on_event).await
    }
    #[cfg(target_os = "ios")]
    {
        let _ = (app, state, target, on_event);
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
    fn resolves_update_target_across_prod_dev_and_debug_flavors() {
        let prod_rc = resolve_update_target(BuildFlavor::Prod, None, None, "0.1.2-rc.3");
        assert_eq!(prod_rc.channel, UpdateChannel::Beta);
        assert_eq!(prod_rc.filter, Some(ReleaseFilter::Beta));
        assert_eq!(prod_rc.pr_number, None);

        let prod_override = resolve_update_target(
            BuildFlavor::Prod,
            Some(UpdateChannel::Stable),
            Some("beta"),
            "0.1.2-rc.3",
        );
        assert_eq!(prod_override.channel, UpdateChannel::Stable);
        assert_eq!(prod_override.filter, Some(ReleaseFilter::Stable));

        // Prod never accepts a `Pr` channel override.
        let prod_ignores_pr =
            resolve_update_target(BuildFlavor::Prod, Some(UpdateChannel::Pr), None, "0.1.2");
        assert_eq!(prod_ignores_pr.channel, UpdateChannel::Stable);
        assert_eq!(prod_ignores_pr.filter, Some(ReleaseFilter::Stable));

        // Dev flavor is strictly locked to its own PR channel even if explicit/stored is Stable.
        let dev_pr = resolve_update_target(
            BuildFlavor::Dev,
            Some(UpdateChannel::Stable),
            Some("beta"),
            "0.1.2-pr.23.42",
        );
        assert_eq!(dev_pr.channel, UpdateChannel::Pr);
        assert_eq!(dev_pr.pr_number, Some(23));
        assert_eq!(dev_pr.filter, Some(ReleaseFilter::Pr(23)));

        // Dev flavor with a non-PR version fails closed to no filter.
        let dev_non_pr = resolve_update_target(BuildFlavor::Dev, None, None, "0.1.2-rc.3");
        assert_eq!(dev_non_pr.channel, UpdateChannel::Pr);
        assert_eq!(dev_non_pr.pr_number, None);
        assert_eq!(dev_non_pr.filter, None);

        // Debug flavor always disables online update checks.
        let debug = resolve_update_target(
            BuildFlavor::Debug,
            Some(UpdateChannel::Beta),
            None,
            "0.1.2-rc.3",
        );
        assert_eq!(debug.flavor, BuildFlavor::Debug);
        assert_eq!(debug.filter, None);
    }

    #[test]
    fn rejects_non_https_download_urls_and_invalid_sha256() {
        assert_eq!(
            validate_https_download_url("http://example.com/ride.apk")
                .unwrap_err()
                .code,
            "update_invalid_manifest"
        );
        assert_eq!(
            validate_sha256_hex("not-a-sha256").unwrap_err().code,
            "update_invalid_manifest"
        );
        assert_eq!(
            validate_sha256_hex(&"A".repeat(64)).unwrap(),
            "a".repeat(64)
        );
    }

    #[test]
    fn computes_sha256_and_cleans_stale_apk_files() {
        let tmp = std::env::temp_dir().join(format!("ride-upd-test-{}", uuid::Uuid::new_v4()));
        let updates = tmp.join("updates");
        std::fs::create_dir_all(&updates).unwrap();

        let keep = apk_cache_file_path(&tmp, "0.1.2-pr.23.45");
        let stale = updates.join("ride-0.1.2-pr.23.42.apk");
        let partial = updates.join("ride-0.1.2-pr.23.45.apk.part");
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
