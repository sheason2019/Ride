//! Helpers for module installation/upgrade: permission grant merging, OCI digests,
//! and manifest inspection.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use futures::StreamExt;
use serde::{Deserialize, Serialize};

use super::cas::OciAssetIndex;
use super::distribute::resolve_module_assets_root_with_paths;
use super::install::ModuleLoader;
use super::oci_contract::MAX_CONFIG_BYTES;
use super::state::{ModuleSource, ModuleState};
use super::{LoaderContext, ModuleDirs, module_defined_permissions, module_grant_views};
use crate::asyncapi::{OperationAction, OperationMode};
use crate::permissions::{
    PermissionDecision, PermissionDefinitionView, PermissionGrantView, PermissionGrants,
};
use crate::wasm::ModuleManifest;

pub(super) type PreparedModuleWithFp = (Arc<dyn crate::wasm::BusModule>, String);

pub(super) struct PrepareJob {
    pub(super) id: String,
    pub(super) code_dir: PathBuf,
    pub(super) manifest: ModuleManifest,
    pub(super) grants: PermissionGrants,
}

/// Compiles a batch of WASM modules in parallel across a bounded worker pool
/// (never spawning more threads than `available_parallelism()`).
pub(super) fn prepare_jobs_parallel(
    context: &LoaderContext,
    jobs: Vec<PrepareJob>,
) -> HashMap<String, Result<Option<PreparedModuleWithFp>, String>> {
    if jobs.is_empty() {
        return HashMap::new();
    }
    if jobs.len() == 1 {
        let job = jobs.into_iter().next().unwrap();
        let res =
            prepare_one_module_with_context(context, &job.code_dir, &job.manifest, &job.grants);
        return HashMap::from([(job.id, res)]);
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(jobs.len())
        .max(1);
    let queue = Mutex::new(VecDeque::from(jobs));
    let results = Mutex::new(HashMap::new());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let queue = &queue;
            let results = &results;
            scope.spawn(move || {
                loop {
                    let next = queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
                    let Some(job) = next else {
                        break;
                    };
                    let res = prepare_one_module_with_context(
                        context,
                        &job.code_dir,
                        &job.manifest,
                        &job.grants,
                    );
                    results
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(job.id, res);
                }
            });
        }
    });
    results.into_inner().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn prepare_one_module_with_context(
    context: &LoaderContext,
    code: &Path,
    module: &ModuleManifest,
    grants: &PermissionGrants,
) -> Result<Option<PreparedModuleWithFp>, String> {
    let Some(wasm) = module.wasm.as_deref() else {
        return Ok(None);
    };
    let oci_index = OciAssetIndex::load(code);
    let resolved_assets =
        resolve_module_assets_root_with_paths(&context.paths, code, module, oci_index.as_ref())?;
    let assets_dir = resolved_assets.as_ref().map(|(dir, _)| dir.clone());
    let assets_sha = resolved_assets.as_ref().map(|(_, sha)| sha.as_str());
    let effective = module.effective_grants(grants);
    let module_ctx = context.module_context(&module.id, assets_dir, &effective);
    let path = code.join(wasm);
    let (prepared, wasm_sha) = if let Some(blob) =
        oci_index.as_ref().and_then(|idx| idx.wasm_blob.as_ref())
    {
        let prepared = context.runtime.prepare_module_cached(
            module.clone(),
            module_ctx,
            &blob.sha256,
            || std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display())),
        )?;
        (prepared, blob.sha256.clone())
    } else {
        let bytes = std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        let wasm_sha = super::sha256_hex(&bytes);
        let prepared =
            context
                .runtime
                .prepare_module_cached(module.clone(), module_ctx, &wasm_sha, || Ok(bytes))?;
        (prepared, wasm_sha)
    };
    let fp = ModuleLoader::module_fingerprint_with_sha(module, &wasm_sha, assets_sha)?;
    Ok(Some((
        Arc::new(prepared) as Arc<dyn crate::wasm::BusModule>,
        fp,
    )))
}

/// Kernel-authoritative dry-run inspection result for a candidate `module.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ManifestInspection {
    pub id: String,
    pub version: String,
    pub protocol: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shells: BTreeMap<String, String>,
    pub essential: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub defined_permissions: Vec<PermissionDefinitionView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_permissions: Vec<PermissionGrantView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authority_conflicts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compatibility_warnings: Vec<String>,
}

/// Complete self-contained `module.json` exported for an installed module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ManifestExport {
    pub id: String,
    pub version: String,
    pub manifest_json: String,
}

/// UTF-8 package files exported for importing an installed module into a draft workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PackageFilesExport {
    pub id: String,
    pub version: String,
    pub manifest_json: String,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub files: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_binary_files: Vec<String>,
}

const MAX_EXPORTED_UTF8_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROBE_REQ_BODY_BYTES: usize = 256 * 1024;
const MAX_PROBE_RESP_BODY_BYTES: usize = 64 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// Result of an in-kernel loopback HTTP probe against a mounted Central module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ModuleHttpProbeReport {
    pub id: String,
    pub status: u16,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    pub body: String,
    pub is_utf8: bool,
    pub truncated: bool,
}

/// Tail of a module's runtime log (`.ride-js.log`) plus Central mount diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ModuleLogsReport {
    pub id: String,
    pub mounted_on_central: bool,
    pub active_http_on_central: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
}

/// Result of an in-kernel single-module bus probe (`request` or `gather` receive channel).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ModuleBusProbeReport {
    pub id: String,
    pub channel: String,
    pub subscription: String,
    pub payload: String,
    pub is_utf8: bool,
    pub truncated: bool,
}

pub(super) async fn probe_module_bus(
    bus: &crate::wasm::Bus,
    loader: &ModuleLoader,
    package_id: &str,
    raw_channel: &str,
    payload: Option<&str>,
) -> Result<ModuleBusProbeReport, String> {
    let canonical = crate::identity::CanonicalId::parse(package_id)?.into_string();
    let channel = crate::identity::canonicalize_channel(raw_channel)?;
    let req_bytes = payload.unwrap_or("{}").as_bytes().to_vec();
    if req_bytes.len() > MAX_PROBE_REQ_BODY_BYTES {
        return Err(format!(
            "probe request payload exceeds {MAX_PROBE_REQ_BODY_BYTES} byte limit"
        ));
    }

    let Some((instance_id, module, manifest, grants)) = bus.mounted_module_entry(&canonical) else {
        return Err(diagnose_unmounted_module(
            loader,
            &canonical,
            "is not mounted on central",
        ));
    };
    if manifest.essential {
        return Err(format!(
            "bus_probe cannot target essential module `{canonical}`"
        ));
    }

    let compiled = manifest.compiled_asyncapi();
    let matched_op = compiled.as_ref().and_then(|spec| {
        spec.operations.iter().find(|op| {
            op.action == OperationAction::Receive
                && crate::identity::channel_pattern_matches(&op.pattern, &channel)
        })
    });
    if let Some(op) = matched_op
        && !matches!(op.mode, OperationMode::Request | OperationMode::Gather)
    {
        return Err(format!(
            "bus_probe supports unary `request` and `gather` receive channels; `{channel}` is declared as `{:?}`",
            op.mode
        ));
    }

    let active_subs = module.subscriptions();
    let mut matching: Vec<String> = active_subs
        .iter()
        .filter(|pat| crate::identity::channel_pattern_matches(pat, &channel))
        .cloned()
        .collect();
    matching.sort_by(|a, b| {
        (crate::identity::pattern_specificity_key(a), a)
            .cmp(&(crate::identity::pattern_specificity_key(b), b))
    });
    let Some(sub) = matching.into_iter().next() else {
        return Err(format!(
            "module `{canonical}` has no active subscription matching `{channel}` on central (active subscriptions: [{}])",
            active_subs.join(", ")
        ));
    };

    let authority = bus.find_channel_authority(&channel);
    if let Some(op) = matched_op {
        op.request_validator
            .validate_bytes(&req_bytes)
            .map_err(|e| format!("invalid probe payload for `{channel}`: {e}"))?;
    }
    if let Some(auth) = &authority {
        auth.request_validator
            .validate_bytes(&req_bytes)
            .map_err(|e| format!("invalid probe payload for `{channel}`: {e}"))?;
    }

    let key = crate::wasm::ModuleKey::new(&canonical);
    let scoped_bus = bus.scoped_for_module(&key, Some(instance_id), compiled.clone(), &grants);
    let probe_caller = crate::wasm::ModuleKey::host("probe");
    let delivery = crate::wasm::Delivery {
        meta: crate::wasm::DeliveryMeta {
            channel: channel.clone(),
            caller: probe_caller.clone(),
            peer: None,
            call_chain: vec![probe_caller],
        },
        subscription: sub.clone(),
        payload: req_bytes,
    };

    let reply_bytes = tokio::time::timeout(PROBE_TIMEOUT, module.deliver(&scoped_bus, delivery))
        .await
        .map_err(|_| {
            format!(
                "bus probe for `{canonical}` on `{channel}` timed out after {}s",
                PROBE_TIMEOUT.as_secs()
            )
        })?
        .map_err(|e| format!("bus probe delivery failed for `{canonical}` on `{channel}`: {e}"))?;

    if let Some(op) = matched_op
        && let Err(e) = op.reply_validator.validate_bytes(&reply_bytes)
    {
        return Err(schema_reply_error(&canonical, &channel, &e, &reply_bytes));
    }
    if let Some(auth) = &authority
        && let Err(e) = auth.reply_validator.validate_bytes(&reply_bytes)
    {
        return Err(schema_reply_error(&canonical, &channel, &e, &reply_bytes));
    }

    let truncated = reply_bytes.len() > MAX_PROBE_RESP_BODY_BYTES;
    let slice = if truncated {
        &reply_bytes[..MAX_PROBE_RESP_BODY_BYTES]
    } else {
        &reply_bytes[..]
    };
    let (body_out, is_utf8) = encode_probe_bytes(slice.to_vec());
    Ok(ModuleBusProbeReport {
        id: canonical,
        channel,
        subscription: sub,
        payload: body_out,
        is_utf8,
        truncated,
    })
}

fn schema_reply_error(canonical: &str, channel: &str, err: &str, reply: &[u8]) -> String {
    let preview = String::from_utf8_lossy(&reply[..reply.len().min(256)]);
    format!(
        "reply from `{canonical}` on `{channel}` failed AsyncAPI schema validation: {err} (reply: {preview})"
    )
}

fn encode_probe_bytes(bytes: Vec<u8>) -> (String, bool) {
    match String::from_utf8(bytes) {
        Ok(text) => (text, true),
        Err(err) => (
            base64::engine::general_purpose::STANDARD.encode(err.into_bytes()),
            false,
        ),
    }
}

pub(super) async fn probe_module_http(
    bus: &crate::wasm::Bus,
    loader: &ModuleLoader,
    package_id: &str,
    method: Option<&str>,
    path: Option<&str>,
    headers: &BTreeMap<String, String>,
    body: Option<&str>,
) -> Result<ModuleHttpProbeReport, String> {
    let canonical = crate::identity::CanonicalId::parse(package_id)?.into_string();
    let sk = crate::identity::storage_key(&canonical);
    let raw_path = path.unwrap_or("/").trim();
    if !raw_path.starts_with('/') || raw_path.contains('\\') || raw_path.contains('\0') {
        return Err(format!(
            "invalid probe path `{raw_path}`: must start with `/`"
        ));
    }
    let method_str = method.unwrap_or("GET").trim().to_ascii_uppercase();
    let parsed_method = axum::http::Method::from_bytes(method_str.as_bytes())
        .map_err(|e| format!("invalid HTTP method `{method_str}`: {e}"))?;
    let body_bytes = body.map(|s| s.as_bytes().to_vec()).unwrap_or_default();
    if body_bytes.len() > MAX_PROBE_REQ_BODY_BYTES {
        return Err(format!(
            "probe request body exceeds {MAX_PROBE_REQ_BODY_BYTES} byte limit"
        ));
    }

    let Some(module) = bus.http_handler_by_storage_key(&sk) else {
        return Err(diagnose_unmounted_module(
            loader,
            &canonical,
            "has no active HTTP handler on central (check that `start(ctx)` does not exit early on `central` and exports HTTP)",
        ));
    };

    let mut builder = axum::http::Request::builder()
        .method(parsed_method)
        .uri(raw_path);
    for (k, v) in headers {
        let lower = k.to_ascii_lowercase();
        if lower == "authorization" || lower == "x-ride-module" {
            continue;
        }
        builder = builder.header(k.as_str(), v.as_str());
    }
    let req = builder
        .body(axum::body::Body::from(body_bytes))
        .map_err(|e| format!("failed to build probe request: {e}"))?;

    let resp = tokio::time::timeout(PROBE_TIMEOUT, module.handle_http(req))
        .await
        .map_err(|_| {
            format!(
                "http probe for `{canonical}` timed out after {}s",
                PROBE_TIMEOUT.as_secs()
            )
        })?
        .map_err(|e| format!("http probe dispatch failed for `{canonical}`: {e:?}"))?;

    let status = resp.status().as_u16();
    let resp_headers: BTreeMap<String, String> = resp
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    let mut stream = resp.into_body().into_data_stream();
    let mut collected = Vec::new();
    let mut truncated = false;
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| format!("failed reading probe response body: {e}"))?;
        let remaining = MAX_PROBE_RESP_BODY_BYTES.saturating_sub(collected.len());
        if chunk.len() > remaining {
            collected.extend_from_slice(&chunk[..remaining]);
            truncated = true;
            break;
        }
        collected.extend_from_slice(&chunk);
    }
    let (body_out, is_utf8) = encode_probe_bytes(collected);
    Ok(ModuleHttpProbeReport {
        id: canonical,
        status,
        headers: resp_headers,
        body: body_out,
        is_utf8,
        truncated,
    })
}

fn diagnose_unmounted_module(loader: &ModuleLoader, canonical: &str, fallback: &str) -> String {
    let dirs = ModuleDirs::new(&loader.context.paths, canonical);
    if !dirs.code().join(super::archive::MANIFEST).is_file() {
        return format!("module `{canonical}` is not installed");
    }
    if let Ok(Some(state)) = ModuleState::load(&dirs.state()) {
        if state.disabled {
            return format!("module `{canonical}` is disabled");
        }
        if let Some(err) = state.last_error {
            return format!("module `{canonical}` failed to start on central: {err}");
        }
    }
    format!("module `{canonical}` {fallback}")
}

pub(super) fn read_module_logs(
    bus: &crate::wasm::Bus,
    loader: &ModuleLoader,
    package_id: &str,
    tail_lines: Option<usize>,
    clear: bool,
) -> Result<ModuleLogsReport, String> {
    let canonical = crate::identity::CanonicalId::parse(package_id)?.into_string();
    let sk = crate::identity::storage_key(&canonical);
    let dirs = ModuleDirs::new(&loader.context.paths, &canonical);
    if !dirs.code().join(super::archive::MANIFEST).is_file() {
        return Err(format!("module `{canonical}` is not installed"));
    }
    let last_error = ModuleState::load(&dirs.state())?.and_then(|s| s.last_error);
    let mounted_on_central = bus.is_mounted(&canonical);
    let active_http_on_central = bus.http_handler_by_storage_key(&sk).is_some();

    let log_path = loader
        .context
        .paths
        .module_sandbox(&canonical)
        .join(".ride-js.log");
    let lines = match std::fs::symlink_metadata(&log_path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!(
                "refusing to read symlink log `{}`",
                log_path.display()
            ));
        }
        Ok(_) => {
            let raw = std::fs::read(&log_path)
                .map_err(|e| format!("failed to read `{}`: {e}", log_path.display()))?;
            let text = String::from_utf8_lossy(&raw);
            let all: Vec<String> = text.lines().map(str::to_string).collect();
            let keep = tail_lines.unwrap_or(100).clamp(1, 500);
            let skip = all.len().saturating_sub(keep);
            if clear {
                let _ = std::fs::remove_file(&log_path);
            }
            all.into_iter().skip(skip).collect()
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("failed to stat `{}`: {e}", log_path.display())),
    };

    Ok(ModuleLogsReport {
        id: canonical,
        mounted_on_central,
        active_http_on_central,
        last_error,
        lines,
    })
}

fn load_installed_manifest(
    loader: &ModuleLoader,
    package_id: &str,
) -> Result<(std::path::PathBuf, ModuleManifest, String), String> {
    let canonical = crate::identity::CanonicalId::parse(package_id)?.into_string();
    let dirs = ModuleDirs::new(&loader.context.paths, &canonical);
    let code_dir = dirs.code();
    let manifest_path = code_dir.join(super::archive::MANIFEST);
    let manifest_json = std::fs::read_to_string(&manifest_path)
        .map_err(|err| format!("failed to read `{}`: {err}", manifest_path.display()))?;
    let manifest =
        ModuleManifest::parse(&manifest_json).map_err(|err| format!("module.json: {err}"))?;
    Ok((code_dir, manifest, manifest_json))
}

/// Reads a module's complete self-contained `module.json` without traversing any
/// `assets/` files. Accepts either an installed canonical module ID or a remote
/// `oci://<registry>/<repo>[:tag|@sha256:...]` reference (cached unless `refresh`).
pub(super) async fn read_manifest(
    loader: &ModuleLoader,
    package_id: &str,
    refresh: bool,
) -> Result<ManifestExport, String> {
    let trimmed = package_id.trim();
    if trimmed.starts_with("oci://") {
        let (manifest, manifest_json) =
            super::oci::read_oci_manifest_metadata(&loader.context.paths, trimmed, refresh).await?;
        return Ok(ManifestExport {
            id: manifest.id,
            version: manifest.version,
            manifest_json,
        });
    }
    let (_, manifest, manifest_json) = load_installed_manifest(loader, trimmed)?;
    Ok(ManifestExport {
        id: manifest.id,
        version: manifest.version,
        manifest_json,
    })
}

/// Exports an installed module's `module.json` and UTF-8 files under its `assets` dir.
/// Symlinks are rejected and binary files are listed in `skipped_binary_files`.
pub(super) fn read_package_files(
    loader: &ModuleLoader,
    package_id: &str,
) -> Result<PackageFilesExport, String> {
    let (code_dir, manifest, manifest_json) = load_installed_manifest(loader, package_id)?;

    let mut files = std::collections::BTreeMap::new();
    let mut skipped_binary_files = Vec::new();
    let mut total_bytes = 0usize;
    let license_path = code_dir.join(super::archive::LICENSE);
    if license_path.exists() {
        let meta = std::fs::symlink_metadata(&license_path)
            .map_err(|err| format!("stat `{}`: {err}", license_path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "symlink forbidden in package: `{}`",
                license_path.display()
            ));
        }
        if meta.is_file() {
            let text = std::fs::read_to_string(&license_path)
                .map_err(|err| format!("read `{}`: {err}", license_path.display()))?;
            total_bytes = total_bytes.saturating_add(text.len());
            if total_bytes > MAX_EXPORTED_UTF8_BYTES {
                return Err(format!(
                    "exported package files exceed {MAX_EXPORTED_UTF8_BYTES} byte limit"
                ));
            }
            files.insert(super::archive::LICENSE.to_string(), text);
        }
    }
    if let Some(assets_str) = manifest.normalized_assets() {
        let assets_root = code_dir.join(&assets_str);
        if assets_root.is_dir() {
            collect_utf8_dir(
                &code_dir,
                &assets_root,
                &mut files,
                &mut skipped_binary_files,
                &mut total_bytes,
            )?;
        }
    }

    Ok(PackageFilesExport {
        id: manifest.id,
        version: manifest.version,
        manifest_json,
        files,
        skipped_binary_files,
    })
}

fn collect_utf8_dir(
    code_dir: &std::path::Path,
    dir: &std::path::Path,
    files: &mut std::collections::BTreeMap<String, String>,
    skipped: &mut Vec<String>,
    total_bytes: &mut usize,
) -> Result<(), String> {
    let entries =
        std::fs::read_dir(dir).map_err(|err| format!("read_dir `{}`: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|err| format!("stat `{}`: {err}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "symlink forbidden in package: `{}`",
                path.display()
            ));
        }
        if meta.is_dir() {
            collect_utf8_dir(code_dir, &path, files, skipped, total_bytes)?;
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let rel = path
            .strip_prefix(code_dir)
            .map_err(|err| err.to_string())?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let bytes =
            std::fs::read(&path).map_err(|err| format!("read `{}`: {err}", path.display()))?;
        match String::from_utf8(bytes) {
            Ok(text) => {
                *total_bytes = total_bytes.saturating_add(text.len());
                if *total_bytes > MAX_EXPORTED_UTF8_BYTES {
                    return Err(format!(
                        "exported package files exceed {MAX_EXPORTED_UTF8_BYTES} byte limit"
                    ));
                }
                files.insert(rel, text);
            }
            Err(_) => skipped.push(rel),
        }
    }
    Ok(())
}

pub(super) fn existing_oci_digest(existing: Option<&ModuleState>) -> Option<String> {
    match existing.map(|state| &state.source) {
        Some(ModuleSource::Oci { digest, .. }) => Some(digest.clone()),
        _ => None,
    }
}

/// Returns whether the installed module with `package_id` has `essential: true`.
pub(super) fn is_installed_essential(loader: &ModuleLoader, package_id: &str) -> bool {
    let dirs = ModuleDirs::new(&loader.context.paths, package_id);
    loader
        .installed_manifest(&dirs)
        .is_ok_and(|manifest| manifest.essential)
}

/// Validates and inspects a candidate `module.json` against the current loader
/// state without mutating disk or runtime registrations.
pub(super) fn inspect_manifest(
    loader: &ModuleLoader,
    manifest_json: &str,
) -> Result<ManifestInspection, String> {
    if manifest_json.len() > MAX_CONFIG_BYTES {
        return Err(format!(
            "module.json exceeds maximum size of {MAX_CONFIG_BYTES} bytes"
        ));
    }
    let manifest =
        ModuleManifest::parse(manifest_json).map_err(|err| format!("module.json: {err}"))?;
    let dirs = ModuleDirs::new(&loader.context.paths, &manifest.id);
    let existing = ModuleState::load_for_reinstall(&dirs.state())?;
    let permission_grants = grants_for(&manifest, existing.as_ref(), &[], true);
    let mut provisional = ModuleState::new(&manifest.id, &manifest.version);
    provisional.permission_grants = permission_grants;
    provisional.disabled = existing.as_ref().is_some_and(|s| s.disabled);

    let defined_permissions = module_defined_permissions(&manifest);
    let mut all_defs = loader
        .list_permission_definitions()
        .unwrap_or_else(|_| crate::permissions::builtin_kernel_definitions());
    all_defs.extend(defined_permissions.clone());

    let required_permissions = module_grant_views(&manifest, &provisional, &all_defs);
    let authority_conflicts = collect_authority_conflicts(loader, &manifest);
    let records = loader.scan_module_records();
    let refs: Vec<(&ModuleState, Option<&ModuleManifest>)> =
        records.iter().map(|(s, m)| (s, m.as_ref())).collect();
    let compatibility_warnings = super::deps::collect_module_schema_warnings(&manifest, &refs);

    Ok(ManifestInspection {
        id: manifest.id.clone(),
        version: manifest.version.clone(),
        protocol: manifest.protocol.clone(),
        shells: manifest.shells.clone(),
        essential: manifest.essential,
        wasm: manifest.wasm.clone(),
        assets: manifest.normalized_assets(),
        defined_permissions,
        required_permissions,
        authority_conflicts,
        compatibility_warnings,
    })
}

pub(super) fn append_plan_warnings(warnings: &mut Vec<String>, extra: Option<&Vec<String>>) {
    if let Some(items) = extra {
        for item in items {
            if !warnings.contains(item) {
                warnings.push(item.clone());
            }
        }
    }
}

fn collect_authority_conflicts(loader: &ModuleLoader, candidate: &ModuleManifest) -> Vec<String> {
    let Some(cand_spec) = candidate.compiled_asyncapi() else {
        return Vec::new();
    };
    let cand_ops: Vec<_> = cand_spec
        .operations
        .iter()
        .filter(|op| {
            op.is_authority()
                && matches!(
                    op.mode,
                    OperationMode::Request | OperationMode::RequestStream
                )
        })
        .collect();
    if cand_ops.is_empty() {
        return Vec::new();
    }
    let mut conflicts = Vec::new();
    for (_state, other_opt) in loader.scan_module_records() {
        let Some(other) = other_opt else {
            continue;
        };
        if other.id == candidate.id {
            continue;
        }
        let Some(other_spec) = other.compiled_asyncapi() else {
            continue;
        };
        for cand_op in &cand_ops {
            for other_op in &other_spec.operations {
                if !other_op.is_authority()
                    || !matches!(
                        other_op.mode,
                        OperationMode::Request | OperationMode::RequestStream
                    )
                {
                    continue;
                }
                if crate::wasm::bus::patterns_overlap(&cand_op.pattern, &other_op.pattern) {
                    conflicts.push(format!(
                        "{} overlaps {} (owned by {})",
                        cand_op.pattern, other_op.pattern, other.id
                    ));
                }
            }
        }
    }
    conflicts
}

/// Computes merged persisted `PermissionGrants` for an install/upgrade.
///
/// When `inherit` is `true`, retains existing decisions for permissions still
/// declared in `manifest.asyncapi`. Any permission explicitly listed in
/// `approve` that matches a declared external channel is set to `PermissionDecision::Allow`.
pub(super) fn grants_for(
    manifest: &ModuleManifest,
    existing: Option<&ModuleState>,
    approve: &[String],
    inherit: bool,
) -> PermissionGrants {
    let mut grants = if inherit {
        existing
            .map(|state| manifest.effective_grants(&state.permission_grants))
            .unwrap_or_default()
    } else {
        PermissionGrants::new()
    };
    for perm in approve {
        if manifest.declares_external_channel(perm) {
            grants.insert(perm.clone(), PermissionDecision::Allow);
        }
    }
    grants
}

/// Reads optional static `license.json` files from all installed module directories.
pub(super) fn list_installed_licenses(
    loader: &ModuleLoader,
) -> Result<Vec<crate::about::InstalledModuleLicense>, String> {
    let mut out = Vec::new();
    for (id, res) in loader.scan_module_entries() {
        let (mod_id, version, dirs) = match res {
            Ok(state) => {
                let dirs = ModuleDirs::new(&loader.context.paths, &state.id);
                (state.id, state.version, dirs)
            }
            Err(_) => {
                let dirs = ModuleDirs::new(&loader.context.paths, &id);
                let version = super::lifecycle::read_json_string_field(
                    &dirs.code().join(super::archive::MANIFEST),
                    "version",
                )
                .unwrap_or_default();
                (id, version, dirs)
            }
        };
        let license_path = dirs.code().join(super::archive::LICENSE);
        if !license_path.exists() {
            continue;
        }
        let (manifest, error) = match std::fs::symlink_metadata(&license_path) {
            Ok(meta) if meta.file_type().is_symlink() => (
                None,
                Some("symlink license.json is not permitted in module package".to_string()),
            ),
            Ok(meta) if !meta.is_file() => continue,
            Ok(meta) if meta.len() > MAX_CONFIG_BYTES as u64 => (
                None,
                Some(format!(
                    "license.json exceeds {MAX_CONFIG_BYTES} byte limit"
                )),
            ),
            Ok(_) => match std::fs::read(&license_path) {
                Ok(bytes) => match crate::about::parse_license_file(&bytes) {
                    Ok(parsed) => (Some(parsed), None),
                    Err(err) => (None, Some(err)),
                },
                Err(err) => (None, Some(format!("failed to read license.json: {err}"))),
            },
            Err(err) => (None, Some(format!("failed to stat license.json: {err}"))),
        };
        out.push(crate::about::InstalledModuleLicense {
            id: mod_id,
            version,
            manifest,
            error,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

pub(crate) async fn collect_bus_resource_snapshot(
    bus: &crate::wasm::Bus,
    paths: crate::host::RidePaths,
) -> Result<crate::wasm::NodeResourceSnapshot, String> {
    let mut modules = bus.collect_module_resource_stats();
    let role = bus.role();
    let (modules, process) = tokio::task::spawn_blocking(move || {
        for item in &mut modules {
            let sandbox = paths.module_sandbox(&item.id);
            item.sandbox_disk_bytes = crate::wasm::telemetry::dir_size_bytes(&sandbox);
            let dirs = ModuleDirs::new(&paths, &item.id);
            item.code_disk_bytes = crate::wasm::telemetry::dir_size_bytes(&dirs.code());
        }
        (modules, crate::wasm::sample_self_process_stats())
    })
    .await
    .map_err(|err| format!("resource stats worker failed: {err}"))?;
    Ok(crate::wasm::NodeResourceSnapshot {
        role,
        captured_at_ms: crate::wasm::telemetry::now_unix_ms(),
        process: Some(process),
        modules,
    })
}
