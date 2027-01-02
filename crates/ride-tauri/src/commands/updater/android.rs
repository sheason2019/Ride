use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::UpdateChannel;
#[cfg(target_os = "android")]
use super::discovery::{
    AndroidAssetCandidate, fetch_releases, find_android_asset, parse_sha256sums_for_file,
    release_page_url_for_release, select_candidate_release,
};
#[cfg(target_os = "android")]
use super::{
    AppUpdateCheckResult, AppUpdateInstallResult, AppUpdateProgressEvent, AppUpdateStatus,
    CURRENT_APP_VERSION, ProgressEmitter, REQUEST_TIMEOUT, ResolvedUpdateTarget, build_http_client,
    clean_notes, unsupported_result, up_to_date_result, validate_sha256_hex,
};
#[cfg(target_os = "android")]
use crate::commands::HostState;
#[cfg(target_os = "android")]
use crate::error::Failure;
#[cfg(target_os = "android")]
use ride_kernel::BuildFlavor;
#[cfg(target_os = "android")]
use tauri::AppHandle;
#[cfg(target_os = "android")]
use tauri::ipc::Channel;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAndroidUpdate {
    pub channel: UpdateChannel,
    pub version: String,
    pub url: String,
    pub sha256: String,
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

#[cfg(target_os = "android")]
async fn resolve_android_sha256(
    client: &reqwest::Client,
    candidate: &AndroidAssetCandidate,
) -> Result<String, Failure> {
    if let Some(sha) = &candidate.inline_sha256 {
        return validate_sha256_hex(sha);
    }
    let Some(sums_url) = candidate.checksums_url.as_deref() else {
        return Err(Failure {
            code: "update_invalid_manifest".into(),
            message: "release is missing APK SHA-256 digest and SHA256SUMS.txt".into(),
            detail: None,
        });
    };
    let resp = client.get(sums_url).send().await.map_err(|err| Failure {
        code: "update_network".into(),
        message: format!("failed to fetch SHA256SUMS.txt: {err}"),
        detail: Some(sums_url.to_string()),
    })?;
    if !resp.status().is_success() {
        return Err(Failure {
            code: "update_network".into(),
            message: format!("SHA256SUMS.txt returned HTTP {}", resp.status().as_u16()),
            detail: Some(sums_url.to_string()),
        });
    }
    let text = resp.text().await.map_err(|err| Failure {
        code: "update_network".into(),
        message: format!("failed to read SHA256SUMS.txt: {err}"),
        detail: Some(sums_url.to_string()),
    })?;
    parse_sha256sums_for_file(&text, &candidate.asset_name).ok_or_else(|| Failure {
        code: "update_invalid_manifest".into(),
        message: format!(
            "SHA256SUMS.txt does not contain a checksum for {}",
            candidate.asset_name
        ),
        detail: None,
    })
}

#[cfg(target_os = "android")]
pub(super) async fn check_android_update(
    state: &HostState,
    target: ResolvedUpdateTarget,
) -> Result<AppUpdateCheckResult, Failure> {
    let Some(filter) = target.filter else {
        *state.updater().pending.lock().await = None;
        return Ok(if target.flavor == BuildFlavor::Debug {
            unsupported_result(target, CURRENT_APP_VERSION, None)
        } else {
            up_to_date_result(target, CURRENT_APP_VERSION)
        });
    };

    let client = build_http_client(Some(REQUEST_TIMEOUT))?;
    let (_, releases) = fetch_releases(&client).await?;
    let Some(selected) = select_candidate_release(&releases, CURRENT_APP_VERSION, filter)? else {
        *state.updater().pending.lock().await = None;
        return Ok(up_to_date_result(target, CURRENT_APP_VERSION));
    };

    let Some(candidate) = find_android_asset(&selected.release.assets)? else {
        *state.updater().pending.lock().await = None;
        return Ok(unsupported_result(
            target,
            CURRENT_APP_VERSION,
            Some(&selected),
        ));
    };

    let sha256 = resolve_android_sha256(&client, &candidate).await?;
    let ver_str = selected.version.to_string();
    let pending = PendingAndroidUpdate {
        channel: target.channel,
        version: ver_str.clone(),
        url: candidate.apk_url.clone(),
        sha256,
    };
    let result = AppUpdateCheckResult {
        status: AppUpdateStatus::UpdateAvailable,
        flavor: target.flavor,
        channel: target.channel,
        pr_number: target.pr_number,
        current_version: CURRENT_APP_VERSION.to_string(),
        version: Some(ver_str.clone()),
        notes: clean_notes(selected.release.body.as_deref()),
        pub_date: selected.release.published_at.clone(),
        download_url: Some(candidate.apk_url),
        release_page_url: release_page_url_for_release(&selected.release, &ver_str),
        can_install_in_app: true,
    };
    *state.updater().pending.lock().await = Some(pending);
    Ok(result)
}

#[cfg(target_os = "android")]
pub(super) async fn install_android_update(
    app: &AppHandle,
    state: &HostState,
    target: ResolvedUpdateTarget,
    on_event: Channel<AppUpdateProgressEvent>,
) -> Result<AppUpdateInstallResult, Failure> {
    use futures::StreamExt;
    use tauri::Manager;
    use tokio::io::AsyncWriteExt;

    if target.flavor == BuildFlavor::Debug {
        return Err(Failure {
            code: "update_unsupported_platform".into(),
            message: "in-app updates are disabled in local debug builds".into(),
            detail: None,
        });
    }

    let cached = {
        let slot = state.updater().pending.lock().await;
        slot.clone().filter(|p| p.channel == target.channel)
    };
    let pending = match cached {
        Some(pending) => pending,
        None => {
            check_android_update(state, target).await?;
            match state.updater().pending.lock().await.clone() {
                Some(pending) if pending.channel == target.channel => pending,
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
    let client = build_http_client(None)?;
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
