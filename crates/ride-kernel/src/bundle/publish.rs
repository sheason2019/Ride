//! The agent-publish door's execution: pack a `dir`/`files` publish into
//! an OCI archive and install it with no approvals granted or inherited.

use std::collections::BTreeMap;

use super::archive;
use super::channel::{
    BUNDLE_PUBLISH_CHANNEL, BundlePublishFile, BundlePublishRequest, NO_LOADER,
    notify_bundles_changed,
};
use super::{
    BundleDirs, BundleReport, MAX_ASSETS_ARCHIVE_ENTRIES, MAX_BUNDLE_ARTIFACT_BYTES,
    pack_module_dir_to_oci_tar, safe_relative,
};
use crate::wasm::Bus;

struct PublishStaging(std::path::PathBuf);

impl Drop for PublishStaging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn pack_publish_files(
    paths: &crate::host::RidePaths,
    module_json: &str,
    files: &BTreeMap<String, BundlePublishFile>,
) -> Result<Vec<u8>, String> {
    if files.len() + 1 > MAX_ASSETS_ARCHIVE_ENTRIES {
        return Err(format!(
            "a published module holds more than {MAX_ASSETS_ARCHIVE_ENTRIES} files"
        ));
    }
    let staging = PublishStaging(
        BundleDirs::staging_root(paths).join(format!(".publish-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir_all(&staging.0).map_err(|err| format!("{}: {err}", staging.0.display()))?;
    let mut total = module_json.len();
    if total > MAX_BUNDLE_ARTIFACT_BYTES {
        return Err(format!(
            "a module package may be at most {MAX_BUNDLE_ARTIFACT_BYTES} bytes"
        ));
    }
    std::fs::write(staging.0.join(archive::MANIFEST), module_json)
        .map_err(|err| format!("{}: {err}", archive::MANIFEST))?;
    for (relative, file) in files {
        if relative.trim().replace('\\', "/") == archive::MANIFEST {
            return Err(format!(
                "files must not carry `{}`: it has its own field",
                archive::MANIFEST
            ));
        }
        let rel = safe_relative(relative)?;
        let bytes = file.bytes()?;
        total += bytes.len();
        if total > MAX_BUNDLE_ARTIFACT_BYTES {
            return Err(format!(
                "a module package may be at most {MAX_BUNDLE_ARTIFACT_BYTES} bytes"
            ));
        }
        let dst = staging.0.join(&rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("{}: {err}", parent.display()))?;
        }
        std::fs::write(&dst, &bytes).map_err(|err| format!("{}: {err}", dst.display()))?;
    }
    pack_module_dir_to_oci_tar(&staging.0)
}

/// The agent-publish door, end to end.
///
/// 1. Only an installed `essential` module may invoke [`BUNDLE_PUBLISH_CHANNEL`].
/// 2. [`BundlePublishRequest`] refuses unknown fields and has no approval fields.
/// 3. Agent-published packages must use `local/<name>` (cannot spoof remote OCI
///    origins), cannot set `essential: true`, and cannot overwrite essential modules.
/// 4. Dangerous permissions and hooks land pending user approval.
pub(crate) async fn answer_publish(
    bus: &Bus,
    caller_id: &str,
    request: &[u8],
) -> Result<BundleReport, String> {
    let Some(loader) = bus.loader() else {
        return Err(NO_LOADER.to_string());
    };
    if !loader.is_essential_module(caller_id) {
        return Err(format!(
            "module `{caller_id}` may not publish packages: only an essential platform module may use `{BUNDLE_PUBLISH_CHANNEL}`"
        ));
    }
    let request: BundlePublishRequest =
        serde_json::from_slice(request).map_err(|err| format!("module publish request: {err}"))?;
    let archive = match (&request.path, &request.module_json, &request.files) {
        (Some(path), None, None) => pack_module_dir_to_oci_tar(std::path::Path::new(path))?,
        (None, Some(module_json), Some(files)) => {
            pack_publish_files(&loader.context().paths, module_json, files)?
        }
        _ => {
            return Err(
                "a module publish takes either `path` or `module_json` with `files`".into(),
            );
        }
    };
    let pkg = super::layout::load_oci_tar_bytes(&archive)?;
    let manifest = &pkg.manifest;
    if !manifest.id.starts_with("local/") {
        return Err(format!(
            "agent-published package `{}` must use a `local/<name>` canonical id",
            manifest.id
        ));
    }
    if manifest.essential {
        return Err(format!(
            "package `{}` declares itself essential and may not be published by an agent",
            manifest.id
        ));
    }
    if loader.is_essential_module(&manifest.id) {
        return Err(format!(
            "package `{}` is an essential platform module and may not be overwritten by an agent publish",
            manifest.id
        ));
    }
    loader.install_unapproved(bus, &archive).await
}

impl Bus {
    pub async fn publish_bundle_as(
        &self,
        caller_id: &str,
        request: &BundlePublishRequest,
    ) -> Result<BundleReport, String> {
        let bytes =
            serde_json::to_vec(request).map_err(|err| format!("module publish request: {err}"))?;
        let old_gen = self.loader().map_or(0, |loader| loader.generation());
        let report = answer_publish(self, caller_id, &bytes).await?;
        if self.loader().map_or(0, |loader| loader.generation()) > old_gen {
            notify_bundles_changed(self, vec![report.id.clone()]);
        }
        Ok(report)
    }
}
