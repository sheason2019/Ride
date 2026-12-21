//! Recursive dependency resolution and background installation for module packages.
//!
//! Direct user installs commit with [`ExplicitMode::MarkExplicit`]; transitive
//! packages pulled to satisfy `PackageDependency::Interface` (via `default_impl`)
//! or `PackageDependency::Package` commit with [`ExplicitMode::AsDependency`],
//! keeping `explicit: false` on new dependency records while never stripping an
//! existing explicit flag.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};

use super::identity::{PackageDependency, ProvidedInterface, storage_key};
use super::install::{CommitOptions, ExplicitMode, ModuleLoader};
use super::state::BundleSource;
use super::{BundleDirs, layout, oci};
use crate::wasm::{DangerousPermission, ModuleManifest};

pub(super) enum DepSourceContext {
    Remote { tag_hint: Option<String> },
    LocalDir(PathBuf),
    ArchiveOnly,
}

impl ModuleLoader {
    /// Resolve and install missing transitive dependencies for `root_manifest`.
    /// Caller must already hold `self.lock`.
    pub(super) async fn resolve_and_install_dependencies(
        &self,
        bus: &crate::wasm::Bus,
        root_manifest: &ModuleManifest,
        source_ctx: &DepSourceContext,
        approve: &[DangerousPermission],
        warnings: &mut Vec<String>,
    ) {
        if root_manifest.dependencies.is_empty() {
            return;
        }
        let mut queue = VecDeque::from([root_manifest.clone()]);
        let mut visited = HashSet::from([root_manifest.id.clone()]);

        while let Some(manifest) = queue.pop_front() {
            let installed = self.installed_manifests();
            for dep in &manifest.dependencies {
                match dep {
                    PackageDependency::Interface {
                        interface,
                        version,
                        default_impl,
                        optional,
                    } => {
                        if let Some(provider) =
                            find_satisfying_module(&installed, interface, version)
                        {
                            if visited.insert(provider.id.clone()) {
                                queue.push_back(provider);
                            }
                            continue;
                        }
                        let Some(target_id) = default_impl.as_deref() else {
                            if !*optional {
                                warnings.push(format!(
                                    "missing dependency: no installed module provides `{interface}@{version}`"
                                ));
                            }
                            continue;
                        };
                        if !visited.insert(target_id.to_string()) {
                            continue;
                        }
                        self.enqueue_dependency_install(
                            bus, target_id, source_ctx, approve, *optional, &mut queue, warnings,
                        )
                        .await;
                    }
                    PackageDependency::Package {
                        package, optional, ..
                    } => {
                        if !visited.insert(package.clone()) {
                            continue;
                        }
                        if let Some(existing) = installed.iter().find(|m| m.id == *package) {
                            queue.push_back(existing.clone());
                            continue;
                        }
                        self.enqueue_dependency_install(
                            bus, package, source_ctx, approve, *optional, &mut queue, warnings,
                        )
                        .await;
                    }
                }
            }
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "dependency installer carries bus, source context, queue, and warnings in one pass"
    )]
    async fn enqueue_dependency_install(
        &self,
        bus: &crate::wasm::Bus,
        target_id: &str,
        source_ctx: &DepSourceContext,
        approve: &[DangerousPermission],
        optional: bool,
        queue: &mut VecDeque<ModuleManifest>,
        warnings: &mut Vec<String>,
    ) {
        match self
            .install_dependency_target(bus, target_id, source_ctx, approve)
            .await
        {
            Ok(dep_manifest) => queue.push_back(dep_manifest),
            Err(err) => {
                if !optional {
                    warnings.push(format!("dependency `{target_id}`: {err}"));
                }
            }
        }
    }

    async fn install_dependency_target(
        &self,
        bus: &crate::wasm::Bus,
        target_id: &str,
        source_ctx: &DepSourceContext,
        approve: &[DangerousPermission],
    ) -> Result<ModuleManifest, String> {
        match source_ctx {
            DepSourceContext::LocalDir(dir) => {
                let candidate = find_local_dependency_package(dir, target_id).ok_or_else(|| {
                    format!(
                        "sibling package for `{target_id}` not found in {}",
                        dir.display()
                    )
                })?;
                let pkg = layout::load_oci_layout(&candidate)?;
                let staging = layout::stage_oci_package(&self.context.paths, &pkg)?;
                let source = BundleSource::Oci {
                    reference: candidate.display().to_string(),
                    digest: pkg.manifest_digest,
                    config_digest: pkg.config_digest,
                    metadata_digest: pkg.metadata_digest,
                    last_good_digest: None,
                };
                self.commit_staged_module(
                    bus,
                    &pkg.manifest,
                    &staging,
                    approve,
                    CommitOptions {
                        source,
                        expected_id: Some(target_id),
                        preserve_last_good: true,
                        inherit_approvals: true,
                        explicit: ExplicitMode::AsDependency,
                    },
                )
                .await?;
                Ok(pkg.manifest)
            }
            DepSourceContext::Remote { tag_hint } => {
                let catalog = super::catalog::load_catalog(&self.context.paths, None);
                let resolved = super::catalog::resolve_bundle_alias(target_id, &catalog);
                let spec = append_tag_hint_if_untagged(&resolved, tag_hint.as_deref());
                let pulled = oci::pull_and_stage(&self.context.paths, &spec).await?;
                let source = BundleSource::Oci {
                    reference: pulled.reference,
                    digest: pulled.manifest_digest,
                    config_digest: pulled.config_digest,
                    metadata_digest: pulled.metadata_digest,
                    last_good_digest: None,
                };
                self.commit_staged_module(
                    bus,
                    &pulled.manifest,
                    &pulled.staging_dir,
                    approve,
                    CommitOptions {
                        source,
                        expected_id: Some(target_id),
                        preserve_last_good: true,
                        inherit_approvals: true,
                        explicit: ExplicitMode::AsDependency,
                    },
                )
                .await?;
                Ok(pulled.manifest)
            }
            DepSourceContext::ArchiveOnly => Err(format!(
                "cannot auto-fetch `{target_id}` when installing from standalone archive bytes"
            )),
        }
    }

    fn installed_manifests(&self) -> Vec<ModuleManifest> {
        let Ok(states) = self.list() else {
            return Vec::new();
        };
        states
            .into_iter()
            .filter_map(|state| {
                let dirs = BundleDirs::new(&self.context.paths, &state.id);
                self.installed_manifest(&dirs).ok()
            })
            .collect()
    }

    /// Unmount and remove installed non-explicit (`explicit: false`) modules that
    /// are no longer reachable from any explicit module's dependency graph.
    /// Caller must already hold `self.lock`.
    pub(super) async fn prune_orphan_dependencies(&self, bus: &crate::wasm::Bus) {
        let Ok(states) = self.list() else {
            return;
        };
        let mut manifests = Vec::with_capacity(states.len());
        for state in &states {
            let dirs = BundleDirs::new(&self.context.paths, &state.id);
            match self.installed_manifest(&dirs) {
                Ok(manifest) => manifests.push(Some(manifest)),
                Err(_) if state.explicit => return,
                Err(_) => manifests.push(None),
            }
        }

        let mut reachable = HashSet::new();
        let mut queue = VecDeque::new();
        for (state, manifest) in states.iter().zip(manifests.iter()) {
            if state.explicit
                && reachable.insert(state.id.clone())
                && let Some(manifest) = manifest
            {
                queue.push_back(manifest);
            }
        }

        while let Some(manifest) = queue.pop_front() {
            for dep in &manifest.dependencies {
                match dep {
                    PackageDependency::Package { package, .. } => {
                        for (state, target_manifest) in states.iter().zip(manifests.iter()) {
                            if state.id == *package
                                && reachable.insert(state.id.clone())
                                && let Some(m) = target_manifest
                            {
                                queue.push_back(m);
                            }
                        }
                    }
                    PackageDependency::Interface {
                        interface, version, ..
                    } => {
                        for (state, target_manifest) in states.iter().zip(manifests.iter()) {
                            if let Some(m) = target_manifest
                                && m.provides
                                    .iter()
                                    .any(|p| provides_satisfies(p, interface, version))
                                && reachable.insert(state.id.clone())
                            {
                                queue.push_back(m);
                            }
                        }
                    }
                }
            }
        }

        let mut removed_any = false;
        for state in &states {
            if state.explicit || reachable.contains(&state.id) {
                continue;
            }
            let _ = super::lifecycle::unmount_module_id(bus, &state.id).await;
            self.clear_module_fingerprint(&state.id);
            let dirs = BundleDirs::new(&self.context.paths, &state.id);
            let _ = std::fs::remove_dir_all(&dirs.root);
            removed_any = true;
        }
        if removed_any {
            self.bump_generation();
        }
    }
}

pub(super) fn provides_satisfies(
    provided_raw: &str,
    req_interface: &str,
    req_version: &str,
) -> bool {
    let Ok(provided) = ProvidedInterface::parse(provided_raw) else {
        return false;
    };
    if provided.interface != req_interface {
        return false;
    }
    let trimmed = req_version.trim();
    if trimmed.is_empty() || trimmed == "*" {
        return true;
    }
    semver::VersionReq::parse(trimmed).is_ok_and(|req| req.matches(&provided.version))
}

fn find_satisfying_module(
    installed: &[ModuleManifest],
    req_interface: &str,
    req_version: &str,
) -> Option<ModuleManifest> {
    installed
        .iter()
        .find(|m| {
            m.provides
                .iter()
                .any(|p| provides_satisfies(p, req_interface, req_version))
        })
        .cloned()
}

fn append_tag_hint_if_untagged(resolved: &str, tag_hint: Option<&str>) -> String {
    let Some(tag) = tag_hint.map(str::trim).filter(|t| !t.is_empty()) else {
        return resolved.to_string();
    };
    if resolved.contains('@') {
        return resolved.to_string();
    }
    let after_registry = resolved.split_once('/').map_or(resolved, |(_, rest)| rest);
    if after_registry.contains(':') {
        return resolved.to_string();
    }
    format!("{resolved}:{tag}")
}

fn find_local_dependency_package(dir: &Path, target_id: &str) -> Option<PathBuf> {
    let leaf = target_id.rsplit('/').next().filter(|s| !s.is_empty())?;
    let skey = storage_key(target_id);
    for stem in [leaf, skey.as_str()] {
        for ext in [".oci", ".oci.tar", ".oci.tar.gz"] {
            let candidate = dir.join(format!("{stem}{ext}"));
            if layout::is_oci_layout_path(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::oci_contract::{
        OCI_INDEX_MEDIA_TYPE, OCI_MANIFEST_MEDIA_TYPE, RIDE_MODULE_METADATA_MEDIA_TYPE,
        WASM_CONFIG_MEDIA_TYPE, WasmOciConfig,
    };
    use crate::bundle::{LoaderContext, sha256_hex};
    use crate::wasm::PROTOCOL_VERSION;
    use crate::{NodeRole, Orchestrator, RidePaths, WasmRuntime};
    use serde_json::json;
    use std::sync::Arc;

    fn write_meta_oci_layout(layout_dir: &Path, metadata_json: serde_json::Value) {
        let metadata_bytes = serde_json::to_vec_pretty(&metadata_json).unwrap();
        let meta_sha = sha256_hex(&metadata_bytes);
        let cfg = WasmOciConfig {
            created: None,
            architecture: "wasm".to_string(),
            os: "wasip2".to_string(),
            layer_digests: Vec::new(),
            component: None,
        };
        let cfg_bytes = serde_json::to_vec_pretty(&cfg).unwrap();
        let cfg_sha = sha256_hex(&cfg_bytes);

        let manifest = json!({
            "schemaVersion": 2,
            "mediaType": OCI_MANIFEST_MEDIA_TYPE,
            "config": {
                "mediaType": WASM_CONFIG_MEDIA_TYPE,
                "digest": format!("sha256:{cfg_sha}"),
                "size": cfg_bytes.len(),
            },
            "layers": [{
                "mediaType": RIDE_MODULE_METADATA_MEDIA_TYPE,
                "digest": format!("sha256:{meta_sha}"),
                "size": metadata_bytes.len(),
                "annotations": {
                    "org.opencontainers.image.title": "module.json"
                }
            }]
        });
        let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();
        let manifest_sha = sha256_hex(&manifest_bytes);
        let index = json!({
            "schemaVersion": 2,
            "mediaType": OCI_INDEX_MEDIA_TYPE,
            "manifests": [{
                "mediaType": OCI_MANIFEST_MEDIA_TYPE,
                "digest": format!("sha256:{manifest_sha}"),
                "size": manifest_bytes.len()
            }]
        });

        let blobs = layout_dir.join("blobs/sha256");
        std::fs::create_dir_all(&blobs).unwrap();
        std::fs::write(blobs.join(&cfg_sha), cfg_bytes).unwrap();
        std::fs::write(blobs.join(&meta_sha), metadata_bytes).unwrap();
        std::fs::write(blobs.join(&manifest_sha), manifest_bytes).unwrap();
        std::fs::write(
            layout_dir.join("oci-layout"),
            r#"{"imageLayoutVersion":"1.0.0"}"#,
        )
        .unwrap();
        std::fs::write(
            layout_dir.join("index.json"),
            serde_json::to_vec_pretty(&index).unwrap(),
        )
        .unwrap();
    }

    fn setup_loader(root: &Path) -> (Orchestrator, Arc<ModuleLoader>) {
        let paths = RidePaths::new(root);
        let runtime = WasmRuntime::new().unwrap();
        let orch = Orchestrator::new();
        let loader = Arc::new(ModuleLoader::new(LoaderContext::new(
            runtime,
            paths,
            NodeRole::Center,
        )));
        (orch, loader)
    }

    #[test]
    fn provides_satisfies_uses_semver_version_req_ranges() {
        assert!(provides_satisfies(
            "ghcr.io/acme/api/b@0.1.5",
            "ghcr.io/acme/api/b",
            "^0.1"
        ));
        assert!(provides_satisfies(
            "ghcr.io/acme/api/b@0.1.5",
            "ghcr.io/acme/api/b",
            "~0.1.2"
        ));
        assert!(provides_satisfies(
            "ghcr.io/acme/api/b@0.1.5",
            "ghcr.io/acme/api/b",
            ">=0.1.0, <0.2.0"
        ));
        assert!(!provides_satisfies(
            "ghcr.io/acme/api/b@0.2.0",
            "ghcr.io/acme/api/b",
            ">=0.1.0, <0.2.0"
        ));
        assert!(!provides_satisfies(
            "ghcr.io/acme/api/b@0.1.5",
            "ghcr.io/acme/api/b",
            "not-a-req"
        ));
    }

    #[tokio::test]
    async fn installs_transitive_dependencies_as_non_explicit_and_promotes_on_direct_install() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg_dir = tmp.path().join("packages");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&pkg_dir).unwrap();

        write_meta_oci_layout(
            &pkg_dir.join("mod-c.oci"),
            json!({
                "id": "ghcr.io/acme/mod-c",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "provides": ["ghcr.io/acme/api/c@0.1.0"],
                "dependencies": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("mod-b.oci"),
            json!({
                "id": "ghcr.io/acme/mod-b",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "provides": ["ghcr.io/acme/api/b@0.1.0"],
                "dependencies": [
                    { "package": "ghcr.io/acme/mod-c", "version": "0.1.0" }
                ]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("mod-a.oci"),
            json!({
                "id": "ghcr.io/acme/mod-a",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [
                    {
                        "interface": "ghcr.io/acme/api/b",
                        "version": "0.1.0",
                        "default_impl": "ghcr.io/acme/mod-b"
                    }
                ]
            }),
        );

        let (orch, loader) = setup_loader(&home);
        let report = loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("mod-a.oci"), &[])
            .await
            .expect("install mod-a");
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);

        let views = loader.list_views().expect("list views");
        let view_of = |id: &str| views.iter().find(|v| v.id == id).expect(id);
        assert!(view_of("ghcr.io/acme/mod-a").explicit);
        assert!(!view_of("ghcr.io/acme/mod-b").explicit);
        assert!(!view_of("ghcr.io/acme/mod-c").explicit);

        // Explicitly installing mod-b promotes it to explicit: true while mod-c stays explicit: false.
        loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("mod-b.oci"), &[])
            .await
            .expect("promote mod-b");
        let views = loader.list_views().expect("list views after promotion");
        let view_of = |id: &str| views.iter().find(|v| v.id == id).expect(id);
        assert!(view_of("ghcr.io/acme/mod-b").explicit);
        assert!(!view_of("ghcr.io/acme/mod-c").explicit);

        // Upgrading mod-c preserves explicit: false.
        loader
            .upgrade(&orch.bus(), "ghcr.io/acme/mod-c", &[])
            .await
            .expect("upgrade mod-c");
        let views = loader.list_views().expect("list views after upgrade");
        assert!(
            !views
                .iter()
                .find(|v| v.id == "ghcr.io/acme/mod-c")
                .unwrap()
                .explicit
        );
    }

    #[tokio::test]
    async fn skips_default_impl_when_interface_is_already_satisfied_and_handles_cycles() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg_dir = tmp.path().join("packages");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&pkg_dir).unwrap();

        write_meta_oci_layout(
            &pkg_dir.join("alt-b.oci"),
            json!({
                "id": "ghcr.io/acme/alt-b",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "provides": ["ghcr.io/acme/api/b@0.1.0"],
                "dependencies": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("mod-a.oci"),
            json!({
                "id": "ghcr.io/acme/mod-a",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "provides": ["ghcr.io/acme/api/a@0.1.0"],
                "dependencies": [
                    {
                        "interface": "ghcr.io/acme/api/b",
                        "version": "0.1.0",
                        "default_impl": "ghcr.io/acme/default-b"
                    }
                ]
            }),
        );

        let (orch, loader) = setup_loader(&home);
        loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("alt-b.oci"), &[])
            .await
            .expect("install alt-b");
        let report = loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("mod-a.oci"), &[])
            .await
            .expect("install mod-a");
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        let views = loader.list_views().expect("views");
        assert!(!views.iter().any(|v| v.id == "ghcr.io/acme/default-b"));

        // Cyclic package dependency A2 <-> B2 terminates cleanly.
        write_meta_oci_layout(
            &pkg_dir.join("cyc-a.oci"),
            json!({
                "id": "ghcr.io/acme/cyc-a",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [{ "package": "ghcr.io/acme/cyc-b" }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("cyc-b.oci"),
            json!({
                "id": "ghcr.io/acme/cyc-b",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [{ "package": "ghcr.io/acme/cyc-a" }]
            }),
        );
        let cyc_report = loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("cyc-a.oci"), &[])
            .await
            .expect("install cyc-a");
        assert!(cyc_report.warnings.is_empty(), "{:?}", cyc_report.warnings);
        let views = loader.list_views().expect("views after cycle");
        assert!(
            views
                .iter()
                .find(|v| v.id == "ghcr.io/acme/cyc-a")
                .unwrap()
                .explicit
        );
        assert!(
            !views
                .iter()
                .find(|v| v.id == "ghcr.io/acme/cyc-b")
                .unwrap()
                .explicit
        );
    }

    #[tokio::test]
    async fn meta_package_installs_dependency_with_pending_permissions_as_disabled_non_explicit() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg_dir = tmp.path().join("packages");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&pkg_dir).unwrap();

        write_meta_oci_layout(
            &pkg_dir.join("ride-std-ext-dispatch.oci"),
            json!({
                "id": "ghcr.io/sheason2019/ride-std-ext-dispatch",
                "version": "0.1.2",
                "protocol": PROTOCOL_VERSION,
                "provides": ["ghcr.io/sheason2019/ride-api/dispatch@0.1.0"],
                "dependencies": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }],
                "permissions": { "dangerous": ["host_fs", "host_exec"] }
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("ride-std-ext.oci"),
            json!({
                "id": "ghcr.io/sheason2019/ride-std-ext",
                "version": "0.1.2",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [
                    {
                        "interface": "ghcr.io/sheason2019/ride-api/dispatch",
                        "version": "0.1.0",
                        "default_impl": "ghcr.io/sheason2019/ride-std-ext-dispatch"
                    }
                ],
                "permissions": { "dangerous": [] }
            }),
        );

        let (orch, loader) = setup_loader(&home);
        let report = loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("ride-std-ext.oci"), &[])
            .await
            .expect("install meta-package");
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert!(report.enabled);
        assert!(report.pending.is_empty());

        let views = loader.list_views().expect("views");
        let meta = views
            .iter()
            .find(|v| v.id == "ghcr.io/sheason2019/ride-std-ext")
            .unwrap();
        assert!(meta.explicit);
        assert!(meta.enabled);

        let dep = views
            .iter()
            .find(|v| v.id == "ghcr.io/sheason2019/ride-std-ext-dispatch")
            .unwrap();
        assert!(!dep.explicit);
        assert!(!dep.enabled);
        assert_eq!(
            dep.pending_permissions,
            vec![DangerousPermission::HostFs, DangerousPermission::HostExec]
        );
    }

    #[tokio::test]
    async fn prunes_unreachable_non_explicit_dependencies_on_meta_upgrade_and_remove() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg_dir = tmp.path().join("packages");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&pkg_dir).unwrap();

        write_meta_oci_layout(
            &pkg_dir.join("mod-kept.oci"),
            json!({
                "id": "ghcr.io/acme/mod-kept",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "provides": ["ghcr.io/acme/api/kept@0.1.0"],
                "dependencies": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("mod-dropped.oci"),
            json!({
                "id": "ghcr.io/acme/mod-dropped",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "provides": ["ghcr.io/acme/api/dropped@0.1.0"],
                "dependencies": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("mod-standalone.oci"),
            json!({
                "id": "ghcr.io/acme/mod-standalone",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("meta.oci"),
            json!({
                "id": "ghcr.io/acme/meta",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [
                    {
                        "interface": "ghcr.io/acme/api/kept",
                        "version": "0.1.0",
                        "default_impl": "ghcr.io/acme/mod-kept"
                    },
                    {
                        "interface": "ghcr.io/acme/api/dropped",
                        "version": "0.1.0",
                        "default_impl": "ghcr.io/acme/mod-dropped"
                    }
                ]
            }),
        );

        let (orch, loader) = setup_loader(&home);
        loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("mod-standalone.oci"), &[])
            .await
            .expect("install standalone");
        loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("meta.oci"), &[])
            .await
            .expect("install meta v1");

        let ids = |views: &[crate::bundle::BundleView]| -> Vec<String> {
            views.iter().map(|v| v.id.clone()).collect()
        };
        let initial = loader.list_views().unwrap();
        assert_eq!(
            ids(&initial),
            vec![
                "ghcr.io/acme/meta",
                "ghcr.io/acme/mod-dropped",
                "ghcr.io/acme/mod-kept",
                "ghcr.io/acme/mod-standalone",
            ]
        );

        // Upgrade meta-package to drop `api/dropped`.
        write_meta_oci_layout(
            &pkg_dir.join("meta.oci"),
            json!({
                "id": "ghcr.io/acme/meta",
                "version": "0.2.0",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [
                    {
                        "interface": "ghcr.io/acme/api/kept",
                        "version": "0.1.0",
                        "default_impl": "ghcr.io/acme/mod-kept"
                    }
                ]
            }),
        );
        loader
            .upgrade(&orch.bus(), "ghcr.io/acme/meta", &[])
            .await
            .expect("upgrade meta v2");

        let after_upgrade = loader.list_views().unwrap();
        assert_eq!(
            ids(&after_upgrade),
            vec![
                "ghcr.io/acme/meta",
                "ghcr.io/acme/mod-kept",
                "ghcr.io/acme/mod-standalone",
            ]
        );

        // Removing meta-package prunes `mod-kept` (`explicit: false`), keeps `mod-standalone` (`explicit: true`).
        loader
            .remove(&orch.bus(), "ghcr.io/acme/meta", false)
            .await
            .expect("remove meta");
        let after_remove = loader.list_views().unwrap();
        assert_eq!(ids(&after_remove), vec!["ghcr.io/acme/mod-standalone"]);
    }
}
