//! The agent-publish door's execution: pack a `dir`/`files` publish into
//! an OCI archive and install it with no approvals granted or inherited.
//! The request types and the bus listener live in [`super::channel`]; this
//! module is only the guarded path from request bytes to an install.

use std::collections::BTreeMap;

use super::channel::{
    BUNDLE_PUBLISH_CHANNEL, BundlePublishFile, BundlePublishRequest, NO_LOADER,
    notify_bundles_changed,
};
use super::{
    BundleDirs, BundleReport, MAX_ASSETS_ARCHIVE_ENTRIES, MAX_BUNDLE_ARTIFACT_BYTES,
    pack_bundle_dir_to_oci_tar, safe_relative,
};
use crate::wasm::Bus;

/// A staging directory that removes itself on drop, error path or panic
/// alike: a `files` publish must never leave its bytes behind.
struct PublishStaging(std::path::PathBuf);

impl Drop for PublishStaging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Write a `files` publish into a fresh controlled staging directory and
/// pack it there. Every relative path is whitelist-checked, `bundle.json`
/// may only arrive through the dedicated field, and the entry count and
/// total size obey the same caps an unpacked archive must.
fn pack_publish_files(
    paths: &crate::host::RidePaths,
    bundle_json: &str,
    files: &BTreeMap<String, BundlePublishFile>,
) -> Result<Vec<u8>, String> {
    if files.len() + 1 > MAX_ASSETS_ARCHIVE_ENTRIES {
        return Err(format!(
            "a published bundle holds more than {MAX_ASSETS_ARCHIVE_ENTRIES} files"
        ));
    }
    let staging = PublishStaging(
        BundleDirs::staging_root(paths).join(format!(".publish-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir_all(&staging.0).map_err(|err| format!("{}: {err}", staging.0.display()))?;
    let mut total = bundle_json.len();
    if total > MAX_BUNDLE_ARTIFACT_BYTES {
        return Err(format!(
            "a bundle artifact may be at most {MAX_BUNDLE_ARTIFACT_BYTES} bytes"
        ));
    }
    std::fs::write(staging.0.join("bundle.json"), bundle_json)
        .map_err(|err| format!("bundle.json: {err}"))?;
    for (relative, file) in files {
        if relative.trim().replace('\\', "/") == "bundle.json" {
            return Err("files must not carry `bundle.json`: it has its own field".into());
        }
        let rel = safe_relative(relative)?;
        let bytes = file.bytes()?;
        total += bytes.len();
        if total > MAX_BUNDLE_ARTIFACT_BYTES {
            return Err(format!(
                "a bundle artifact may be at most {MAX_BUNDLE_ARTIFACT_BYTES} bytes"
            ));
        }
        let dst = staging.0.join(&rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("{}: {err}", parent.display()))?;
        }
        std::fs::write(&dst, &bytes).map_err(|err| format!("{}: {err}", dst.display()))?;
    }
    pack_bundle_dir_to_oci_tar(&staging.0)
}

/// The agent-publish door, end to end. `caller_bundle` is the host-stamped
/// identity of the emitting guest (see the publish branch of
/// [`KernelBundleModule`]); the checks here are the whole security story:
///
/// 1. the caller must belong to an installed essential bundle — the bus
///    `emits` whitelist alone would let any bundle that declares the
///    channel publish, including one an agent just created;
/// 2. the request shape carries no approval field and refuses unknown
///    ones, so there is no spelling of "approve this" to smuggle in;
/// 3. a bundle may neither declare itself essential nor overwrite an
///    essential bundle through this door, nor declare a wasm module name
///    another bundle already owns on either target;
/// 4. installation grants nothing and inherits nothing: dangerous
///    permissions land in `pending`, for a user to approve in a shell.
pub(crate) async fn answer_publish(
    bus: &Bus,
    caller_bundle: &str,
    request: &[u8],
) -> Result<BundleReport, String> {
    let Some(loader) = bus.loader() else {
        return Err(NO_LOADER.to_string());
    };
    if !loader.is_essential_bundle(caller_bundle) {
        return Err(format!(
            "bundle `{caller_bundle}` may not publish bundles: only an essential platform bundle may use `{BUNDLE_PUBLISH_CHANNEL}`"
        ));
    }
    let request: BundlePublishRequest =
        serde_json::from_slice(request).map_err(|err| format!("bundle publish request: {err}"))?;
    let archive = match (&request.path, &request.bundle_json, &request.files) {
        (Some(path), None, None) => pack_bundle_dir_to_oci_tar(std::path::Path::new(path))?,
        (None, Some(bundle_json), Some(files)) => {
            pack_publish_files(&loader.context().paths, bundle_json, files)?
        }
        _ => {
            return Err(
                "a bundle publish takes either `path` or `bundle_json` with `files`".into(),
            );
        }
    };
    let pkg = super::layout::load_oci_tar_bytes(&archive)?;
    let manifest = &pkg.bundle_manifest;
    if manifest.essential {
        return Err(format!(
            "bundle `{}` declares itself essential and may not be published by an agent",
            manifest.name
        ));
    }
    if loader.is_essential_bundle(&manifest.name) {
        return Err(format!(
            "bundle `{}` is an essential platform bundle and may not be overwritten by an agent publish",
            manifest.name
        ));
    }
    // A module name is a bus-wide address on both targets: a new bundle
    // declaring a wasm module under a name another bundle already owns
    // would hot-swap that bundle's module when it mounts or distributes
    // (kernel modules swap on this bus; client modules swap by bare name
    // on every client). Only the names this same bundle already owns
    // while enabled may be re-declared (its own upgrade), so every wasm
    // module is checked against what is mounted here, what is installed,
    // and what clients would be handed — overrides included.
    let views = loader.list_views().unwrap_or_default();
    let owned: Vec<String> = views
        .iter()
        .find(|view| view.name == manifest.name && view.enabled)
        .map(|view| view.modules.clone())
        .unwrap_or_default();
    let mounted = bus.mounted_modules();
    let peer_owned: Vec<String> = loader
        .peer_manifest()?
        .modules
        .into_iter()
        .filter(|entry| entry.bundle != manifest.name)
        .map(|entry| entry.manifest.name)
        .collect();
    for module in &manifest.modules {
        if module.wasm.is_none() {
            continue;
        }
        if mounted.contains(&module.name) && !owned.contains(&module.name) {
            return Err(format!(
                "module `{}` is already owned by another bundle",
                module.name
            ));
        }
        if views
            .iter()
            .any(|view| view.name != manifest.name && view.modules.contains(&module.name))
            || peer_owned.contains(&module.name)
        {
            return Err(format!(
                "module `{}` is already owned by another bundle",
                module.name
            ));
        }
    }
    loader.install_unapproved(bus, &archive).await
}

impl Bus {
    /// Host-side publish for in-process callers (tests, embedding): the same
    /// door a guest reaches through [`BUNDLE_PUBLISH_CHANNEL`], with the
    /// caller identity named by the trusted host instead of stamped on a
    /// chain. The essential-caller gate inside `answer_publish` still
    /// applies in full.
    pub async fn publish_bundle_as(
        &self,
        caller_bundle: &str,
        request: &BundlePublishRequest,
    ) -> Result<BundleReport, String> {
        let bytes =
            serde_json::to_vec(request).map_err(|err| format!("bundle publish request: {err}"))?;
        let old_gen = self.loader().map_or(0, |loader| loader.generation());
        let report = answer_publish(self, caller_bundle, &bytes).await?;
        if self.loader().map_or(0, |loader| loader.generation()) > old_gen {
            notify_bundles_changed(self, vec![report.name.clone()]);
        }
        Ok(report)
    }
}
