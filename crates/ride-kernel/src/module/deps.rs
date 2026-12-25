//! Recursive dependency resolution and background installation for module packages.
//!
//! Direct user installs commit with [`ExplicitMode::MarkExplicit`]; transitive
//! packages pulled to satisfy [`PackageDependency`] commit with
//! [`ExplicitMode::AsDependency`], keeping `explicit: false` on new dependency
//! records while never stripping an existing explicit flag.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use super::identity::{PackageDependency, storage_key};
use super::install::{CommitOptions, ExplicitMode, ModuleLoader};
use super::state::{ModuleSource, ModuleState};
use super::{ModuleDirs, layout, module_effectively_enabled, module_pending_permissions, oci};
use crate::permissions::{
    PermissionDefinitionView, builtin_kernel_definitions, definitions_for_module,
};
use crate::wasm::ModuleManifest;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DepBlockReason {
    PendingApproval(String),
    Hard(String),
}

pub(super) struct DependencyPlan {
    /// Deterministic topological startup order (dependencies before dependents).
    pub(super) start_order: Vec<String>,
    /// Installed modules that are locally runnable and have every required
    /// (non-optional) dependency installed, SemVer-compatible, and active.
    pub(super) active_ids: HashSet<String>,
    /// Reason why a locally runnable module is blocked from activating.
    pub(super) blocked: HashMap<String, DepBlockReason>,
}

/// Computes topological startup order and effective activation state across all
/// installed modules. Optional dependencies participate in `start_order` when
/// installed, but never block activation.
pub(super) fn compute_dependency_plan(
    entries: &[(&ModuleState, Option<&ModuleManifest>)],
) -> DependencyPlan {
    let mut all_defs = builtin_kernel_definitions();
    for &(_, manifest) in entries {
        if let Some(m) = manifest {
            all_defs.extend(definitions_for_module(&m.id, &m.permissions));
        }
    }
    let by_id: HashMap<&str, (&ModuleState, Option<&ModuleManifest>)> = entries
        .iter()
        .map(|&(state, manifest)| (state.id.as_str(), (state, manifest)))
        .collect();

    // 1. Deterministic Kahn topological sort (dep -> dependent).
    let mut indegree: HashMap<String, usize> = HashMap::with_capacity(entries.len());
    let mut dependents: HashMap<String, Vec<String>> = HashMap::new();
    for &(state, manifest) in entries {
        indegree.entry(state.id.clone()).or_insert(0);
        if let Some(m) = manifest {
            let mut seen_deps = HashSet::new();
            for dep in &m.dependencies {
                if dep.package != state.id
                    && by_id.contains_key(dep.package.as_str())
                    && seen_deps.insert(dep.package.as_str())
                {
                    *indegree.entry(state.id.clone()).or_insert(0) += 1;
                    dependents
                        .entry(dep.package.clone())
                        .or_default()
                        .push(state.id.clone());
                }
            }
        }
    }
    let mut ready: BTreeSet<String> = indegree
        .iter()
        .filter(|&(_, &deg)| deg == 0)
        .map(|(id, _)| id.clone())
        .collect();
    let mut start_order = Vec::with_capacity(entries.len());
    while let Some(id) = ready.pop_first() {
        start_order.push(id.clone());
        if let Some(children) = dependents.get(&id) {
            for child in children {
                if let Some(deg) = indegree.get_mut(child) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        ready.insert(child.clone());
                    }
                }
            }
        }
    }
    if start_order.len() < entries.len() {
        let mut remaining: Vec<String> = indegree
            .into_iter()
            .filter_map(|(id, deg)| (deg > 0).then_some(id))
            .collect();
        remaining.sort();
        start_order.extend(remaining);
    }

    // 2. Inductive (least fixed-point) effective activation over required dependencies
    // so acyclic runnable subgraphs activate while required cycles stay blocked.
    let mut locally_runnable: HashSet<String> = HashSet::new();
    for &(state, manifest) in entries {
        if let Some(m) = manifest
            && module_effectively_enabled(m, state, &all_defs)
            && state.last_error.is_none()
        {
            locally_runnable.insert(state.id.clone());
        }
    }
    let mut active_ids: HashSet<String> = HashSet::new();
    loop {
        let mut added = false;
        for id in &start_order {
            if !locally_runnable.contains(id) || active_ids.contains(id) {
                continue;
            }
            let Some((_, Some(m))) = by_id.get(id.as_str()) else {
                continue;
            };
            let deps_ok = m.dependencies.iter().filter(|d| !d.optional).all(|dep| {
                let Some((_, Some(dep_m))) = by_id.get(dep.package.as_str()) else {
                    return false;
                };
                dep.matches_version(&dep_m.version) && active_ids.contains(&dep.package)
            });
            if deps_ok {
                active_ids.insert(id.clone());
                added = true;
            }
        }
        if !added {
            break;
        }
    }

    // 3. Classify block reasons in topological order (deps before dependents) so
    // hard failures and cycles propagate transitively while PendingApproval stays
    // strictly for modules whose non-active required deps are only awaiting approval.
    let mut blocked = HashMap::new();
    for id in &start_order {
        if !locally_runnable.contains(id) || active_ids.contains(id) {
            continue;
        }
        if let Some((_, Some(m))) = by_id.get(id.as_str())
            && let Some(reason) = classify_block_reason(m, &by_id, &active_ids, &blocked, &all_defs)
        {
            blocked.insert(id.clone(), reason);
        }
    }

    DependencyPlan {
        start_order,
        active_ids,
        blocked,
    }
}

fn classify_block_reason(
    manifest: &ModuleManifest,
    by_id: &HashMap<&str, (&ModuleState, Option<&ModuleManifest>)>,
    active_ids: &HashSet<String>,
    blocked: &HashMap<String, DepBlockReason>,
    all_defs: &[PermissionDefinitionView],
) -> Option<DepBlockReason> {
    let mut pending_reason: Option<String> = None;
    for dep in manifest.dependencies.iter().filter(|d| !d.optional) {
        match by_id.get(dep.package.as_str()) {
            None => {
                return Some(DepBlockReason::Hard(format!(
                    "waiting for dependency `{}` (not installed)",
                    dep.package
                )));
            }
            Some((_, None)) => {
                return Some(DepBlockReason::Hard(format!(
                    "waiting for dependency `{}` (invalid manifest)",
                    dep.package
                )));
            }
            Some((dep_state, Some(dep_m))) => {
                if !dep.matches_version(&dep_m.version) {
                    return Some(DepBlockReason::Hard(format!(
                        "incompatible dependency `{}`: installed {} does not satisfy `{}`",
                        dep.package,
                        dep_m.version,
                        dep.version.as_deref().unwrap_or("*")
                    )));
                }
                if active_ids.contains(&dep.package) {
                    continue;
                }
                match blocked.get(&dep.package) {
                    Some(DepBlockReason::Hard(reason)) => {
                        return Some(DepBlockReason::Hard(format!(
                            "waiting for dependency `{}` ({reason})",
                            dep.package
                        )));
                    }
                    Some(DepBlockReason::PendingApproval(_)) => {
                        pending_reason.get_or_insert_with(|| {
                            format!(
                                "waiting for dependency `{}` (pending approval)",
                                dep.package
                            )
                        });
                    }
                    None => {
                        if !module_pending_permissions(dep_m, dep_state, all_defs).is_empty() {
                            pending_reason.get_or_insert_with(|| {
                                format!(
                                    "waiting for dependency `{}` (pending approval)",
                                    dep.package
                                )
                            });
                        } else if dep_state.disabled {
                            return Some(DepBlockReason::Hard(format!(
                                "waiting for dependency `{}` (disabled)",
                                dep.package
                            )));
                        } else if dep_state.last_error.is_some() {
                            return Some(DepBlockReason::Hard(format!(
                                "waiting for dependency `{}` (runtime error)",
                                dep.package
                            )));
                        } else {
                            return Some(DepBlockReason::Hard(format!(
                                "circular dependency involving `{}`",
                                dep.package
                            )));
                        }
                    }
                }
            }
        }
    }
    pending_reason.map(DepBlockReason::PendingApproval)
}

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
        approve: &[String],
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
                if let Some(existing) = installed.iter().find(|m| m.id == dep.package) {
                    if !dep.matches_version(&existing.version) && !dep.optional {
                        warnings.push(format!(
                            "incompatible dependency `{}`: installed {} does not satisfy `{}`",
                            dep.package,
                            existing.version,
                            dep.version.as_deref().unwrap_or("*")
                        ));
                    }
                    if visited.insert(existing.id.clone()) {
                        queue.push_back(existing.clone());
                    }
                    continue;
                }
                if !visited.insert(dep.package.clone()) {
                    continue;
                }
                self.enqueue_dependency_install(
                    bus, dep, source_ctx, approve, &mut queue, warnings,
                )
                .await;
            }
        }
    }

    async fn enqueue_dependency_install(
        &self,
        bus: &crate::wasm::Bus,
        dep: &PackageDependency,
        source_ctx: &DepSourceContext,
        approve: &[String],
        queue: &mut VecDeque<ModuleManifest>,
        warnings: &mut Vec<String>,
    ) {
        match self
            .install_dependency_target(bus, &dep.package, source_ctx, approve)
            .await
        {
            Ok(dep_manifest) => {
                if !dep.matches_version(&dep_manifest.version) && !dep.optional {
                    warnings.push(format!(
                        "incompatible dependency `{}`: installed {} does not satisfy `{}`",
                        dep.package,
                        dep_manifest.version,
                        dep.version.as_deref().unwrap_or("*")
                    ));
                }
                queue.push_back(dep_manifest);
            }
            Err(err) => {
                if !dep.optional {
                    warnings.push(format!("dependency `{}`: {err}", dep.package));
                }
            }
        }
    }

    async fn install_dependency_target(
        &self,
        bus: &crate::wasm::Bus,
        target_id: &str,
        source_ctx: &DepSourceContext,
        approve: &[String],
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
                let source = ModuleSource::Oci {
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
                let spec = append_tag_hint_if_untagged(target_id, tag_hint.as_deref());
                let pulled = oci::pull_and_stage(&self.context.paths, &spec).await?;
                let source = ModuleSource::Oci {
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
                let dirs = ModuleDirs::new(&self.context.paths, &state.id);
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
            let dirs = ModuleDirs::new(&self.context.paths, &state.id);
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
                for (state, target_manifest) in states.iter().zip(manifests.iter()) {
                    if state.id == dep.package
                        && reachable.insert(state.id.clone())
                        && let Some(m) = target_manifest
                    {
                        queue.push_back(m);
                    }
                }
            }
        }

        let plan_refs: Vec<(&ModuleState, Option<&ModuleManifest>)> = states
            .iter()
            .zip(manifests.iter())
            .map(|(s, m)| (s, m.as_ref()))
            .collect();
        let plan = compute_dependency_plan(&plan_refs);
        let orphan_ids: HashSet<&str> = states
            .iter()
            .filter(|s| !s.explicit && !reachable.contains(&s.id))
            .map(|s| s.id.as_str())
            .collect();
        for id in plan.start_order.iter().rev() {
            if !orphan_ids.contains(id.as_str()) {
                continue;
            }
            let _ = super::lifecycle::unmount_module_id(bus, id).await;
            self.clear_module_fingerprint(id);
            let dirs = ModuleDirs::new(&self.context.paths, id);
            let _ = std::fs::remove_dir_all(&dirs.root);
        }
    }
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
    use crate::module::oci_contract::{
        OCI_INDEX_MEDIA_TYPE, OCI_MANIFEST_MEDIA_TYPE, RIDE_MODULE_METADATA_MEDIA_TYPE,
        WASM_CONFIG_MEDIA_TYPE, WasmOciConfig,
    };
    use crate::module::{LoaderContext, sha256_hex};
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
            os: "wasip3".to_string(),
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
            NodeRole::Central,
        )));
        (orch, loader)
    }

    #[test]
    fn compute_dependency_plan_orders_topologically_and_cascades_blocks() {
        let mut s_provider = ModuleState::new("ghcr.io/acme/provider", "0.1.2-dev.4");
        let s_agent = ModuleState::new("ghcr.io/acme/agent", "0.1.2-dev.4");
        let s_peer = ModuleState::new("ghcr.io/acme/peer", "0.1.2-dev.4");
        let s_ext = ModuleState::new("ghcr.io/acme/ext", "0.1.2-dev.4");

        let m_provider = ModuleManifest::new("ghcr.io/acme/provider").with_version("0.1.2-dev.4");
        let m_agent = ModuleManifest::new("ghcr.io/acme/agent")
            .with_version("0.1.2-dev.4")
            .with_dependency(PackageDependency {
                package: "ghcr.io/acme/provider".into(),
                version: Some("0.1.0".into()),
                optional: false,
            });
        let m_peer = ModuleManifest::new("ghcr.io/acme/peer")
            .with_version("0.1.2-dev.4")
            .with_dependency(PackageDependency {
                package: "ghcr.io/acme/agent".into(),
                version: Some("0.1.0".into()),
                optional: false,
            });
        let m_ext = ModuleManifest::new("ghcr.io/acme/ext")
            .with_version("0.1.2-dev.4")
            .with_dependency(PackageDependency {
                package: "ghcr.io/acme/agent".into(),
                version: Some("0.1.0".into()),
                optional: false,
            })
            .with_dependency(PackageDependency {
                package: "ghcr.io/acme/peer".into(),
                version: Some("0.1.0".into()),
                optional: true,
            });

        // All enabled: dependencies strictly precede dependents.
        let plan = compute_dependency_plan(&[
            (&s_ext, Some(&m_ext)),
            (&s_peer, Some(&m_peer)),
            (&s_agent, Some(&m_agent)),
            (&s_provider, Some(&m_provider)),
        ]);
        let pos = |id: &str| plan.start_order.iter().position(|x| x == id).unwrap();
        assert!(pos("ghcr.io/acme/provider") < pos("ghcr.io/acme/agent"));
        assert!(pos("ghcr.io/acme/agent") < pos("ghcr.io/acme/peer"));
        assert!(pos("ghcr.io/acme/peer") < pos("ghcr.io/acme/ext"));
        assert_eq!(plan.active_ids.len(), 4);
        assert!(plan.blocked.is_empty());

        // Disabling provider transitively hard-blocks agent, peer, and ext.
        s_provider.disabled = true;
        let blocked_plan = compute_dependency_plan(&[
            (&s_ext, Some(&m_ext)),
            (&s_peer, Some(&m_peer)),
            (&s_agent, Some(&m_agent)),
            (&s_provider, Some(&m_provider)),
        ]);
        assert!(blocked_plan.active_ids.is_empty());
        for id in [
            "ghcr.io/acme/agent",
            "ghcr.io/acme/peer",
            "ghcr.io/acme/ext",
        ] {
            assert!(
                matches!(blocked_plan.blocked.get(id), Some(DepBlockReason::Hard(_))),
                "expected Hard block for {id}, got {:?}",
                blocked_plan.blocked.get(id)
            );
        }

        // Pending approval on provider propagates PendingApproval transitively to agent, peer, and ext.
        s_provider.disabled = false;
        let mut m_provider_risky = m_provider.clone();
        m_provider_risky.permissions =
            crate::permissions::ModulePermissions::with_uses([crate::permissions::PERM_HOST_FS]);
        let pending_plan = compute_dependency_plan(&[
            (&s_ext, Some(&m_ext)),
            (&s_peer, Some(&m_peer)),
            (&s_agent, Some(&m_agent)),
            (&s_provider, Some(&m_provider_risky)),
        ]);
        assert!(pending_plan.active_ids.is_empty());
        for id in [
            "ghcr.io/acme/agent",
            "ghcr.io/acme/peer",
            "ghcr.io/acme/ext",
        ] {
            assert!(
                matches!(
                    pending_plan.blocked.get(id),
                    Some(DepBlockReason::PendingApproval(_))
                ),
                "expected PendingApproval for {id}, got {:?}",
                pending_plan.blocked.get(id)
            );
        }

        // Required dependency cycle A <-> B hard-blocks both modules.
        let s_a = ModuleState::new("ghcr.io/acme/cyc-a", "0.1.0");
        let s_b = ModuleState::new("ghcr.io/acme/cyc-b", "0.1.0");
        let m_a = ModuleManifest::new("ghcr.io/acme/cyc-a")
            .with_version("0.1.0")
            .with_dependency(PackageDependency {
                package: "ghcr.io/acme/cyc-b".into(),
                version: Some("0.1.0".into()),
                optional: false,
            });
        let m_b = ModuleManifest::new("ghcr.io/acme/cyc-b")
            .with_version("0.1.0")
            .with_dependency(PackageDependency {
                package: "ghcr.io/acme/cyc-a".into(),
                version: Some("0.1.0".into()),
                optional: false,
            });
        let cycle_plan = compute_dependency_plan(&[(&s_a, Some(&m_a)), (&s_b, Some(&m_b))]);
        assert!(cycle_plan.active_ids.is_empty());
        for id in ["ghcr.io/acme/cyc-a", "ghcr.io/acme/cyc-b"] {
            assert!(
                matches!(
                    cycle_plan.blocked.get(id),
                    Some(DepBlockReason::Hard(msg)) if msg.contains("circular")
                ),
                "expected circular Hard block for {id}, got {:?}",
                cycle_plan.blocked.get(id)
            );
        }
    }

    #[tokio::test]
    async fn remove_and_prune_unmount_dependents_before_dependencies() {
        use std::sync::Mutex;

        struct RecordingModule {
            id: String,
            unmounted: Arc<Mutex<Vec<String>>>,
        }
        impl crate::wasm::BusModule for RecordingModule {
            fn manifest(&self) -> ModuleManifest {
                ModuleManifest::new(&self.id)
            }
            fn teardown(&self) -> futures::future::BoxFuture<'_, Option<Result<(), String>>> {
                let id = self.id.clone();
                let log = Arc::clone(&self.unmounted);
                Box::pin(async move {
                    log.lock().unwrap().push(id);
                    Some(Ok(()))
                })
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let pkg_dir = tmp.path().join("packages");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&pkg_dir).unwrap();

        // Alphabetical order would unmount `a-base` before `z-top`; reverse topo must unmount `z-top` -> `m-mid` -> `a-base`.
        write_meta_oci_layout(
            &pkg_dir.join("a-base.oci"),
            json!({
                "id": "ghcr.io/acme/a-base",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("m-mid.oci"),
            json!({
                "id": "ghcr.io/acme/m-mid",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [{ "package": "ghcr.io/acme/a-base", "version": "0.1.0" }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("z-top.oci"),
            json!({
                "id": "ghcr.io/acme/z-top",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [{ "package": "ghcr.io/acme/m-mid", "version": "0.1.0" }]
            }),
        );

        let (orch, loader) = setup_loader(&home);
        loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("z-top.oci"), &[])
            .await
            .expect("install chain");

        let unmounted = Arc::new(Mutex::new(Vec::new()));
        for id in [
            "ghcr.io/acme/a-base",
            "ghcr.io/acme/m-mid",
            "ghcr.io/acme/z-top",
        ] {
            orch.mount_and_start(Arc::new(RecordingModule {
                id: id.into(),
                unmounted: Arc::clone(&unmounted),
            }))
            .await
            .unwrap();
        }

        // Removing the root `z-top` prunes `m-mid` and `a-base` in reverse topological order.
        loader
            .remove(&orch.bus(), "ghcr.io/acme/z-top", false)
            .await
            .expect("remove top");
        assert_eq!(
            *unmounted.lock().unwrap(),
            vec![
                "ghcr.io/acme/z-top".to_string(),
                "ghcr.io/acme/m-mid".to_string(),
                "ghcr.io/acme/a-base".to_string(),
            ]
        );

        // Reinstall and remove leaf `a-base` directly: dependents (`z-top`, `m-mid`) must unmount before `a-base`.
        loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("z-top.oci"), &[])
            .await
            .expect("reinstall chain");
        unmounted.lock().unwrap().clear();
        for id in [
            "ghcr.io/acme/a-base",
            "ghcr.io/acme/m-mid",
            "ghcr.io/acme/z-top",
        ] {
            orch.mount_and_start(Arc::new(RecordingModule {
                id: id.into(),
                unmounted: Arc::clone(&unmounted),
            }))
            .await
            .unwrap();
        }
        loader
            .remove(&orch.bus(), "ghcr.io/acme/a-base", false)
            .await
            .expect("remove base");
        assert_eq!(
            *unmounted.lock().unwrap(),
            vec![
                "ghcr.io/acme/z-top".to_string(),
                "ghcr.io/acme/m-mid".to_string(),
                "ghcr.io/acme/a-base".to_string(),
            ]
        );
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
                "version": "0.1.2-dev.4",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("mod-b.oci"),
            json!({
                "id": "ghcr.io/acme/mod-b",
                "version": "0.1.2-dev.4",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [
                    { "package": "ghcr.io/acme/mod-c", "version": "0.1.0" }
                ]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("mod-a.oci"),
            json!({
                "id": "ghcr.io/acme/mod-a",
                "version": "0.1.2-dev.4",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [
                    { "package": "ghcr.io/acme/mod-b", "version": "0.1.0" }
                ]
            }),
        );

        let (orch, loader) = setup_loader(&home);
        let report = loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("mod-a.oci"), &[])
            .await
            .expect("install mod-a");
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert!(report.enabled);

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
    }

    #[tokio::test]
    async fn warns_on_incompatible_semver_and_handles_cyclic_package_dependencies() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg_dir = tmp.path().join("packages");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&pkg_dir).unwrap();

        write_meta_oci_layout(
            &pkg_dir.join("mod-b.oci"),
            json!({
                "id": "ghcr.io/acme/mod-b",
                "version": "0.2.0",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("mod-a.oci"),
            json!({
                "id": "ghcr.io/acme/mod-a",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [
                    { "package": "ghcr.io/acme/mod-b", "version": "0.1.0" }
                ]
            }),
        );

        let (orch, loader) = setup_loader(&home);
        loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("mod-b.oci"), &[])
            .await
            .expect("install mod-b 0.2.0");
        let report = loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("mod-a.oci"), &[])
            .await
            .expect("install mod-a");
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("incompatible dependency")),
            "{:?}",
            report.warnings
        );
        assert!(!report.enabled);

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
    async fn meta_package_waits_for_pending_dependency_and_activates_upon_approval() {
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
                "dependencies": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }],
                "permissions": { "uses": ["host/kernel:fs", "host/kernel:exec"] }
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("ride-std-ext.oci"),
            json!({
                "id": "ghcr.io/sheason2019/ride-std-ext",
                "version": "0.1.2",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [
                    { "package": "ghcr.io/sheason2019/ride-std-ext-dispatch", "version": "0.1.0" }
                ],
                "permissions": {}
            }),
        );

        let (orch, loader) = setup_loader(&home);
        let report = loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("ride-std-ext.oci"), &[])
            .await
            .expect("install meta-package");
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert!(!report.enabled);
        assert!(report.pending.is_empty());

        let views = loader.list_views().expect("views");
        let meta = views
            .iter()
            .find(|v| v.id == "ghcr.io/sheason2019/ride-std-ext")
            .unwrap();
        assert!(meta.explicit);
        assert!(!meta.enabled);
        assert!(meta.last_error.is_none());

        let dep = views
            .iter()
            .find(|v| v.id == "ghcr.io/sheason2019/ride-std-ext-dispatch")
            .unwrap();
        assert!(!dep.explicit);
        assert!(!dep.enabled);
        assert_eq!(
            dep.pending_permissions,
            vec![
                crate::permissions::PERM_HOST_FS.to_string(),
                crate::permissions::PERM_HOST_EXEC.to_string()
            ]
        );

        // Approving the dependency automatically activates both the dependency and the meta-package.
        loader
            .set_enabled(
                &orch.bus(),
                "ghcr.io/sheason2019/ride-std-ext-dispatch",
                true,
                &[
                    crate::permissions::PERM_HOST_FS.to_string(),
                    crate::permissions::PERM_HOST_EXEC.to_string(),
                ],
            )
            .await
            .expect("approve dispatch");
        let views_after = loader.list_views().expect("views after approve");
        assert!(
            views_after
                .iter()
                .find(|v| v.id == "ghcr.io/sheason2019/ride-std-ext")
                .unwrap()
                .enabled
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
                "dependencies": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("mod-dropped.oci"),
            json!({
                "id": "ghcr.io/acme/mod-dropped",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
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
                    { "package": "ghcr.io/acme/mod-kept", "version": "0.1.0" },
                    { "package": "ghcr.io/acme/mod-dropped", "version": "0.1.0" }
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

        let ids = |views: &[crate::module::ModuleView]| -> Vec<String> {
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

        // Upgrade meta-package to drop `mod-dropped`.
        write_meta_oci_layout(
            &pkg_dir.join("meta.oci"),
            json!({
                "id": "ghcr.io/acme/meta",
                "version": "0.2.0",
                "protocol": PROTOCOL_VERSION,
                "dependencies": [
                    { "package": "ghcr.io/acme/mod-kept", "version": "0.1.0" }
                ]
            }),
        );
        loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("meta.oci"), &[])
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
