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
use super::{
    ModuleDirs, layout, module_defined_permissions, module_effectively_enabled,
    module_pending_permissions, oci,
};
use crate::asyncapi::{
    OperationAction, OperationMode, check_sender_to_receiver,
    kernel_spec::{is_reserved_namespace, lookup_builtin_rule},
};
use crate::identity::channel_pattern_matches;
use crate::permissions::{PermissionDefinitionView, builtin_kernel_definitions};
use crate::wasm::ModuleManifest;
use crate::wasm::bus::patterns_overlap;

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
    /// Non-blocking directional AsyncAPI schema/mode compatibility warnings per module ID.
    pub(super) warnings: HashMap<String, Vec<String>>,
}

pub(super) fn resolve_channel_providers(
    consumer: &ModuleManifest,
    entries: &[(&ModuleState, Option<&ModuleManifest>)],
) -> (Vec<String>, Option<DepBlockReason>) {
    let mut deps = Vec::new();
    let Some(spec) = consumer.compiled_asyncapi() else {
        return (deps, None);
    };
    for op in spec.required_upstream_calls() {
        if is_reserved_namespace(&op.pattern) {
            continue;
        }
        let mut matched_id: Option<String> = None;
        let mut mode_err: Option<String> = None;
        for &(prov_state, prov_manifest) in entries {
            if prov_state.id == consumer.id {
                continue;
            }
            let Some(pm) = prov_manifest else {
                continue;
            };
            let Some(p_spec) = pm.compiled_asyncapi() else {
                continue;
            };
            let Some((p_op, _)) = p_spec.find_authority(&op.pattern) else {
                continue;
            };
            if p_op.mode != op.mode {
                mode_err = Some(format!(
                    "incompatible mode on `{}`: expected {:?}, provider `{}` offers {:?}",
                    op.pattern, op.mode, pm.id, p_op.mode
                ));
                continue;
            }
            matched_id = Some(pm.id.clone());
            break;
        }
        if let Some(id) = matched_id {
            if !deps.contains(&id) {
                deps.push(id);
            }
        } else if let Some(err) = mode_err {
            return (deps, Some(DepBlockReason::Hard(err)));
        } else {
            return (
                deps,
                Some(DepBlockReason::Hard(format!(
                    "waiting for provider of channel `{}` (not installed)",
                    op.pattern
                ))),
            );
        }
    }
    (deps, None)
}

/// Checks directional AsyncAPI payload/mode compatibility (`Sender → Receiver`)
/// across all four bus primitives (`request`, `request_stream`, `publish`, `gather`)
/// without blocking activation.
pub(super) fn collect_module_schema_warnings(
    consumer: &ModuleManifest,
    entries: &[(&ModuleState, Option<&ModuleManifest>)],
) -> Vec<String> {
    let Some(spec) = consumer.compiled_asyncapi() else {
        return Vec::new();
    };
    let mut warnings = Vec::new();
    for (op, _) in spec.external_access_operations() {
        if is_reserved_namespace(&op.pattern) {
            if let Some(rule) = lookup_builtin_rule(&op.pattern) {
                if rule.mode != op.mode {
                    warnings.push(format!(
                        "incompatible mode on `{}`: expected {:?}, host offers {:?}",
                        op.pattern, op.mode, rule.mode
                    ));
                } else if op.mode == OperationMode::Gather
                    && op.action == OperationAction::Receive
                    && let Err(err) =
                        check_sender_to_receiver(&op.reply_validator, &rule.reply_validator)
                {
                    warnings.push(format!(
                        "incompatible gather reply schema on `{}` with host: {err}",
                        op.pattern
                    ));
                }
            }
            continue;
        }
        for &(prov_state, prov_manifest) in entries {
            if prov_state.disabled || prov_state.id == consumer.id {
                continue;
            }
            let Some(pm) = prov_manifest else {
                continue;
            };
            let Some(p_spec) = pm.compiled_asyncapi() else {
                continue;
            };
            for p_op in p_spec
                .operations
                .iter()
                .filter(|cand| cand.is_authority() && patterns_overlap(&cand.pattern, &op.pattern))
            {
                check_op_pair_warnings(&mut warnings, op, p_op, &pm.id);
            }
        }
    }
    warnings.sort();
    warnings.dedup();
    warnings
}

fn check_op_pair_warnings(
    warnings: &mut Vec<String>,
    op: &crate::asyncapi::CompiledOperation,
    p_op: &crate::asyncapi::CompiledOperation,
    provider_id: &str,
) {
    if p_op.mode != op.mode {
        warnings.push(format!(
            "incompatible mode on `{}`: expected {:?}, provider `{provider_id}` offers {:?}",
            op.pattern, op.mode, p_op.mode
        ));
        return;
    }
    match (op.mode, op.action) {
        (OperationMode::Request | OperationMode::RequestStream, OperationAction::Send) => {
            if let Err(err) =
                check_sender_to_receiver(&op.request_validator, &p_op.request_validator)
            {
                warnings.push(format!(
                    "incompatible request schema on `{}` with `{provider_id}`: {err}",
                    op.pattern
                ));
            }
            if let Err(err) = check_sender_to_receiver(&p_op.reply_validator, &op.reply_validator) {
                warnings.push(format!(
                    "incompatible reply schema on `{}` with `{provider_id}`: {err}",
                    op.pattern
                ));
            }
        }
        (OperationMode::Publish, OperationAction::Receive) => {
            if let Err(err) =
                check_sender_to_receiver(&p_op.request_validator, &op.request_validator)
            {
                warnings.push(format!(
                    "incompatible event schema on `{}` with `{provider_id}`: {err}",
                    op.pattern
                ));
            }
        }
        (OperationMode::Gather, OperationAction::Receive) => {
            if let Err(err) =
                check_sender_to_receiver(&p_op.request_validator, &op.request_validator)
            {
                warnings.push(format!(
                    "incompatible gather query schema on `{}` with `{provider_id}`: {err}",
                    op.pattern
                ));
            }
            if let Err(err) = check_sender_to_receiver(&op.reply_validator, &p_op.reply_validator) {
                warnings.push(format!(
                    "incompatible gather reply schema on `{}` with `{provider_id}`: {err}",
                    op.pattern
                ));
            }
        }
        _ => {}
    }
}

pub(super) fn effective_required_dep_ids(
    manifest: &ModuleManifest,
    entries: &[(&ModuleState, Option<&ModuleManifest>)],
) -> Vec<String> {
    if manifest.is_meta_package() {
        manifest
            .packages
            .iter()
            .filter(|d| !d.optional && d.package != manifest.id)
            .map(|d| d.package.clone())
            .collect()
    } else {
        resolve_channel_providers(manifest, entries).0
    }
}

/// Computes topological startup order and effective activation state across all
/// installed modules. Meta-packages resolve via `packages`; WASM modules resolve
/// via required outbound AsyncAPI `request` / `request_stream` operations.
pub(super) fn compute_dependency_plan(
    entries: &[(&ModuleState, Option<&ModuleManifest>)],
) -> DependencyPlan {
    let mut all_defs = builtin_kernel_definitions();
    for &(_, manifest) in entries {
        if let Some(m) = manifest {
            all_defs.extend(module_defined_permissions(m));
        }
    }
    let by_id: HashMap<&str, (&ModuleState, Option<&ModuleManifest>)> = entries
        .iter()
        .map(|&(state, manifest)| (state.id.as_str(), (state, manifest)))
        .collect();

    // 1. Precompute effective dependency IDs per module.
    let mut dep_ids_map: HashMap<String, Vec<String>> = HashMap::with_capacity(entries.len());
    let mut channel_block_map: HashMap<String, DepBlockReason> = HashMap::new();
    for &(state, manifest) in entries {
        if let Some(m) = manifest {
            if m.is_meta_package() {
                let ids = m
                    .packages
                    .iter()
                    .filter(|d| !d.optional && d.package != state.id)
                    .map(|d| d.package.clone())
                    .collect();
                dep_ids_map.insert(state.id.clone(), ids);
            } else {
                let (ids, block) = resolve_channel_providers(m, entries);
                dep_ids_map.insert(state.id.clone(), ids);
                if let Some(reason) = block {
                    channel_block_map.insert(state.id.clone(), reason);
                }
            }
        }
    }

    // 2. Deterministic Kahn topological sort (dep -> dependent).
    let start_order = kahn_start_order(entries, &by_id, &dep_ids_map);

    // 3. Inductive (least fixed-point) effective activation.
    let mut locally_runnable: HashSet<String> = HashSet::new();
    for &(state, manifest) in entries {
        if let Some(m) = manifest
            && module_effectively_enabled(m, state, &all_defs)
            && state.last_error.is_none()
            && !channel_block_map.contains_key(&state.id)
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
            let deps_ok = if m.is_meta_package() {
                m.packages.iter().filter(|d| !d.optional).all(|dep| {
                    let Some((_, Some(dep_m))) = by_id.get(dep.package.as_str()) else {
                        return false;
                    };
                    dep.matches_version(&dep_m.version) && active_ids.contains(&dep.package)
                })
            } else {
                dep_ids_map
                    .get(id)
                    .is_some_and(|ids| ids.iter().all(|dep_id| active_ids.contains(dep_id)))
            };
            if deps_ok {
                active_ids.insert(id.clone());
                added = true;
            }
        }
        if !added {
            break;
        }
    }

    // 4. Classify block reasons in topological order.
    let mut blocked = HashMap::new();
    for id in &start_order {
        if active_ids.contains(id) {
            continue;
        }
        if let Some(reason) = channel_block_map.get(id) {
            if let Some((state, Some(m))) = by_id.get(id.as_str())
                && module_effectively_enabled(m, state, &all_defs)
                && state.last_error.is_none()
            {
                blocked.insert(id.clone(), reason.clone());
            }
            continue;
        }
        if !locally_runnable.contains(id) {
            continue;
        }
        if let Some((_, Some(m))) = by_id.get(id.as_str())
            && let Some(reason) = classify_block_reason(
                m,
                dep_ids_map.get(id).map(Vec::as_slice).unwrap_or(&[]),
                &by_id,
                &active_ids,
                &blocked,
                &all_defs,
            )
        {
            blocked.insert(id.clone(), reason);
        }
    }

    // 5. Collect non-blocking directional schema/mode compatibility warnings.
    let mut warnings = HashMap::new();
    for &(state, manifest) in entries {
        if state.disabled {
            continue;
        }
        if let Some(m) = manifest {
            let mod_warnings = collect_module_schema_warnings(m, entries);
            if !mod_warnings.is_empty() {
                warnings.insert(state.id.clone(), mod_warnings);
            }
        }
    }

    DependencyPlan {
        start_order,
        active_ids,
        blocked,
        warnings,
    }
}

fn kahn_start_order(
    entries: &[(&ModuleState, Option<&ModuleManifest>)],
    by_id: &HashMap<&str, (&ModuleState, Option<&ModuleManifest>)>,
    dep_ids_map: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    let mut indegree: HashMap<String, usize> = HashMap::with_capacity(entries.len());
    let mut dependents: HashMap<String, Vec<String>> = HashMap::new();
    for &(state, manifest) in entries {
        indegree.entry(state.id.clone()).or_insert(0);
        let mut seen_deps = HashSet::new();
        let dep_iter: Vec<&str> = if let Some(m) = manifest
            && m.is_meta_package()
        {
            m.packages.iter().map(|d| d.package.as_str()).collect()
        } else {
            dep_ids_map
                .get(&state.id)
                .map(|v| v.iter().map(String::as_str).collect())
                .unwrap_or_default()
        };
        for dep_id in dep_iter {
            if dep_id != state.id.as_str() && by_id.contains_key(dep_id) && seen_deps.insert(dep_id)
            {
                *indegree.entry(state.id.clone()).or_insert(0) += 1;
                dependents
                    .entry(dep_id.to_string())
                    .or_default()
                    .push(state.id.clone());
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
    start_order
}

fn classify_block_reason(
    manifest: &ModuleManifest,
    resolved_deps: &[String],
    by_id: &HashMap<&str, (&ModuleState, Option<&ModuleManifest>)>,
    active_ids: &HashSet<String>,
    blocked: &HashMap<String, DepBlockReason>,
    all_defs: &[PermissionDefinitionView],
) -> Option<DepBlockReason> {
    let mut pending_reason: Option<String> = None;
    let check_ids: Vec<&str> = if manifest.is_meta_package() {
        manifest
            .packages
            .iter()
            .filter(|d| !d.optional)
            .map(|d| d.package.as_str())
            .collect()
    } else {
        resolved_deps.iter().map(String::as_str).collect()
    };
    for dep_id in check_ids {
        match by_id.get(dep_id) {
            None => {
                return Some(DepBlockReason::Hard(format!(
                    "waiting for dependency `{dep_id}` (not installed)"
                )));
            }
            Some((_, None)) => {
                return Some(DepBlockReason::Hard(format!(
                    "waiting for dependency `{dep_id}` (invalid manifest)"
                )));
            }
            Some((dep_state, Some(dep_m))) => {
                if active_ids.contains(dep_id) {
                    continue;
                }
                match blocked.get(dep_id) {
                    Some(DepBlockReason::Hard(reason)) => {
                        return Some(DepBlockReason::Hard(format!(
                            "waiting for dependency `{dep_id}` ({reason})"
                        )));
                    }
                    Some(DepBlockReason::PendingApproval(_)) => {
                        pending_reason.get_or_insert_with(|| {
                            format!("waiting for dependency `{dep_id}` (pending approval)")
                        });
                    }
                    None => {
                        if !module_pending_permissions(dep_m, dep_state, all_defs).is_empty() {
                            pending_reason.get_or_insert_with(|| {
                                format!("waiting for dependency `{dep_id}` (pending approval)")
                            });
                        } else if dep_state.disabled {
                            return Some(DepBlockReason::Hard(format!(
                                "waiting for dependency `{dep_id}` (disabled)"
                            )));
                        } else if dep_state.last_error.is_some() {
                            return Some(DepBlockReason::Hard(format!(
                                "waiting for dependency `{dep_id}` (runtime error)"
                            )));
                        } else {
                            return Some(DepBlockReason::Hard(format!(
                                "circular dependency involving `{dep_id}`"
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
        let mut queue = VecDeque::from([root_manifest.clone()]);
        let mut visited = HashSet::from([root_manifest.id.clone()]);

        while let Some(manifest) = queue.pop_front() {
            let installed = self.installed_manifests();
            if manifest.is_meta_package() {
                for dep in &manifest.packages {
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
            } else if let Some(spec) = manifest.compiled_asyncapi() {
                for op in spec.required_upstream_calls() {
                    if is_reserved_namespace(&op.pattern) {
                        continue;
                    }
                    if let Some(existing) = installed.iter().find(|m| {
                        m.id != manifest.id
                            && m.compiled_asyncapi()
                                .is_some_and(|s| s.find_authority(&op.pattern).is_some())
                    }) {
                        if visited.insert(existing.id.clone()) {
                            queue.push_back(existing.clone());
                        }
                        continue;
                    }
                    let Some(target_id) =
                        self.find_provider_for_channel(&op.pattern, source_ctx, warnings)
                    else {
                        continue;
                    };
                    if !visited.insert(target_id.clone()) {
                        continue;
                    }
                    let dep = PackageDependency {
                        package: target_id,
                        version: None,
                        optional: false,
                    };
                    self.enqueue_dependency_install(
                        bus, &dep, source_ctx, approve, &mut queue, warnings,
                    )
                    .await;
                }
            }
        }
    }

    fn find_provider_for_channel(
        &self,
        channel_pattern: &str,
        source_ctx: &DepSourceContext,
        warnings: &mut Vec<String>,
    ) -> Option<String> {
        match source_ctx {
            DepSourceContext::LocalDir(dir) => {
                let mut matches = Vec::new();
                if let Ok(read) = std::fs::read_dir(dir) {
                    for entry in read.filter_map(Result::ok) {
                        let path = entry.path();
                        if !layout::is_oci_layout_path(&path) {
                            continue;
                        }
                        if let Ok(pkg) = layout::load_oci_layout(&path)
                            && pkg
                                .manifest
                                .authority_patterns()
                                .iter()
                                .any(|p| channel_pattern_matches(p, channel_pattern))
                            && !matches.contains(&pkg.manifest.id)
                        {
                            matches.push(pkg.manifest.id);
                        }
                    }
                }
                match matches.len() {
                    1 => matches.into_iter().next(),
                    0 => {
                        warnings.push(format!(
                            "no local sibling package provides channel `{channel_pattern}` in {}",
                            dir.display()
                        ));
                        None
                    }
                    _ => {
                        warnings.push(format!(
                            "multiple local packages provide channel `{channel_pattern}`: {}",
                            matches.join(", ")
                        ));
                        None
                    }
                }
            }
            DepSourceContext::Remote { .. } => {
                let Ok(snapshot) = self.candidate_snapshot() else {
                    warnings.push(format!(
                        "cannot resolve provider for channel `{channel_pattern}`: failed to read candidate catalogs"
                    ));
                    return None;
                };
                let enabled_sources: HashSet<&str> = snapshot
                    .sources
                    .iter()
                    .filter(|s| s.enabled)
                    .map(|s| s.reference.as_str())
                    .collect();
                let mut matches = Vec::new();
                for entry in snapshot
                    .modules
                    .iter()
                    .filter(|m| enabled_sources.contains(m.source_reference.as_str()))
                {
                    if entry
                        .provides_channels
                        .iter()
                        .any(|p| channel_pattern_matches(p, channel_pattern))
                        && !matches.contains(&entry.id)
                    {
                        matches.push(entry.id.clone());
                    }
                }
                match matches.len() {
                    1 => matches.into_iter().next(),
                    0 => {
                        warnings.push(format!(
                            "no subscribed candidate catalog provides channel `{channel_pattern}`"
                        ));
                        None
                    }
                    _ => {
                        warnings.push(format!(
                            "multiple candidate modules provide channel `{channel_pattern}`: {}",
                            matches.join(", ")
                        ));
                        None
                    }
                }
            }
            DepSourceContext::ArchiveOnly => {
                warnings.push(format!(
                    "cannot auto-fetch provider for channel `{channel_pattern}` when installing from standalone archive bytes"
                ));
                None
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
                match self.installed_manifest(&dirs) {
                    Ok(m) => Some(m),
                    Err(err) => {
                        eprintln!(
                            "warning: skipping unreadable manifest for `{}`: {err}",
                            state.id
                        );
                        None
                    }
                }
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

        let plan_refs: Vec<(&ModuleState, Option<&ModuleManifest>)> = states
            .iter()
            .zip(manifests.iter())
            .map(|(s, m)| (s, m.as_ref()))
            .collect();
        while let Some(manifest) = queue.pop_front() {
            for dep_id in effective_required_dep_ids(manifest, &plan_refs) {
                for (state, target_manifest) in states.iter().zip(manifests.iter()) {
                    if state.id == dep_id
                        && reachable.insert(state.id.clone())
                        && let Some(m) = target_manifest
                    {
                        queue.push_back(m);
                    }
                }
            }
        }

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

    fn test_asyncapi(
        channels: serde_json::Value,
        operations: serde_json::Value,
    ) -> crate::wasm::AsyncApiSpec {
        serde_json::from_value(json!({
            "asyncapi": "3.0.0",
            "info": { "title": "test", "version": "0.1.0" },
            "channels": channels,
            "operations": operations,
        }))
        .expect("valid test asyncapi")
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "single scenario testing topo order, disable, pending, mismatch, and cycles"
    )]
    fn compute_dependency_plan_orders_topologically_and_cascades_blocks() {
        let mut s_provider = ModuleState::new("ghcr.io/acme/provider", "0.1.2-dev.4");
        let s_agent = ModuleState::new("ghcr.io/acme/agent", "0.1.2-dev.4");
        let s_peer = ModuleState::new("ghcr.io/acme/peer", "0.1.2-dev.4");
        let s_meta = ModuleState::new("ghcr.io/acme/meta", "0.1.2-dev.4");

        let m_provider = ModuleManifest::new("ghcr.io/acme/provider")
            .with_version("0.1.2-dev.4")
            .with_wasm("provider.wasm")
            .with_asyncapi(test_asyncapi(
                json!({
                    "models": {
                        "address": "provider/models/list",
                        "x-default-permissions": "allow"
                    }
                }),
                json!({
                    "serveModels": {
                        "action": "receive",
                        "channel": { "$ref": "#/channels/models" },
                        "x-mode": "request"
                    }
                }),
            ))
            .unwrap();
        let m_agent = ModuleManifest::new("ghcr.io/acme/agent")
            .with_version("0.1.2-dev.4")
            .with_wasm("agent.wasm")
            .with_asyncapi(test_asyncapi(
                json!({
                    "models": { "address": "provider/models/list" },
                    "api": {
                        "address": "agent/session/api",
                        "x-default-permissions": "allow"
                    }
                }),
                json!({
                    "callModels": {
                        "action": "send",
                        "channel": { "$ref": "#/channels/models" },
                        "x-mode": "request"
                    },
                    "serveApi": {
                        "action": "receive",
                        "channel": { "$ref": "#/channels/api" },
                        "x-mode": "request"
                    }
                }),
            ))
            .unwrap();
        let m_peer = ModuleManifest::new("ghcr.io/acme/peer")
            .with_version("0.1.2-dev.4")
            .with_wasm("peer.wasm")
            .with_asyncapi(test_asyncapi(
                json!({ "api": { "address": "agent/session/api" } }),
                json!({
                    "callApi": {
                        "action": "send",
                        "channel": { "$ref": "#/channels/api" },
                        "x-mode": "request"
                    }
                }),
            ))
            .unwrap();
        let m_meta = ModuleManifest::new("ghcr.io/acme/meta")
            .with_version("0.1.2-dev.4")
            .with_package(PackageDependency {
                package: "ghcr.io/acme/agent".into(),
                version: Some("0.1.0".into()),
                optional: false,
            })
            .with_package(PackageDependency {
                package: "ghcr.io/acme/peer".into(),
                version: Some("0.1.0".into()),
                optional: true,
            });

        // All enabled: dependencies strictly precede dependents via AsyncAPI channels.
        let plan = compute_dependency_plan(&[
            (&s_meta, Some(&m_meta)),
            (&s_peer, Some(&m_peer)),
            (&s_agent, Some(&m_agent)),
            (&s_provider, Some(&m_provider)),
        ]);
        let pos = |id: &str| plan.start_order.iter().position(|x| x == id).unwrap();
        assert!(pos("ghcr.io/acme/provider") < pos("ghcr.io/acme/agent"));
        assert!(pos("ghcr.io/acme/agent") < pos("ghcr.io/acme/peer"));
        assert!(pos("ghcr.io/acme/agent") < pos("ghcr.io/acme/meta"));
        assert_eq!(plan.active_ids.len(), 4);
        assert!(plan.blocked.is_empty());

        // Disabling provider transitively hard-blocks agent, peer, and meta.
        s_provider.disabled = true;
        let blocked_plan = compute_dependency_plan(&[
            (&s_meta, Some(&m_meta)),
            (&s_peer, Some(&m_peer)),
            (&s_agent, Some(&m_agent)),
            (&s_provider, Some(&m_provider)),
        ]);
        assert!(blocked_plan.active_ids.is_empty());
        for id in [
            "ghcr.io/acme/agent",
            "ghcr.io/acme/peer",
            "ghcr.io/acme/meta",
        ] {
            assert!(
                matches!(blocked_plan.blocked.get(id), Some(DepBlockReason::Hard(_))),
                "expected Hard block for {id}, got {:?}",
                blocked_plan.blocked.get(id)
            );
        }

        // Pending approval on provider propagates PendingApproval transitively.
        s_provider.disabled = false;
        let m_provider_risky = m_provider
            .clone()
            .with_asyncapi(test_asyncapi(
                json!({
                    "models": {
                        "address": "provider/models/list",
                        "x-default-permissions": "allow"
                    },
                    "fs": { "address": "kernel/host/fs" }
                }),
                json!({
                    "serveModels": {
                        "action": "receive",
                        "channel": { "$ref": "#/channels/models" },
                        "x-mode": "request"
                    },
                    "useFs": {
                        "action": "send",
                        "channel": { "$ref": "#/channels/fs" },
                        "x-mode": "virtual"
                    }
                }),
            ))
            .unwrap();
        let pending_plan = compute_dependency_plan(&[
            (&s_meta, Some(&m_meta)),
            (&s_peer, Some(&m_peer)),
            (&s_agent, Some(&m_agent)),
            (&s_provider, Some(&m_provider_risky)),
        ]);
        assert!(pending_plan.active_ids.is_empty());
        for id in [
            "ghcr.io/acme/agent",
            "ghcr.io/acme/peer",
            "ghcr.io/acme/meta",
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

        // Schema mismatch hard-blocks consumer.
        let m_bad_agent = ModuleManifest::new("ghcr.io/acme/agent")
            .with_version("0.1.2-dev.4")
            .with_wasm("agent.wasm")
            .with_asyncapi(test_asyncapi(
                json!({
                    "models": {
                        "address": "provider/models/list",
                        "messages": { "req": { "payload": { "type": "string" } } }
                    }
                }),
                json!({
                    "callModels": {
                        "action": "send",
                        "channel": { "$ref": "#/channels/models" },
                        "x-mode": "request",
                        "messages": [{ "$ref": "#/channels/models/messages/req" }]
                    }
                }),
            ))
            .unwrap();
        let m_obj_provider = m_provider
            .clone()
            .with_asyncapi(test_asyncapi(
                json!({
                    "models": {
                        "address": "provider/models/list",
                        "x-default-permissions": "allow",
                        "messages": { "req": { "payload": { "type": "object" } } }
                    }
                }),
                json!({
                    "serveModels": {
                        "action": "receive",
                        "channel": { "$ref": "#/channels/models" },
                        "x-mode": "request",
                        "messages": [{ "$ref": "#/channels/models/messages/req" }]
                    }
                }),
            ))
            .unwrap();
        let mismatch = compute_dependency_plan(&[
            (&s_agent, Some(&m_bad_agent)),
            (&s_provider, Some(&m_obj_provider)),
        ]);
        assert!(
            !mismatch.blocked.contains_key("ghcr.io/acme/agent"),
            "payload schema drift must warn without hard-blocking activation: {:?}",
            mismatch.blocked
        );
        assert!(
            mismatch.active_ids.contains("ghcr.io/acme/agent"),
            "agent should remain active when only payload schema drifts"
        );
        assert!(
            mismatch
                .warnings
                .get("ghcr.io/acme/agent")
                .is_some_and(|w| w
                    .iter()
                    .any(|msg| msg.contains("incompatible request schema"))),
            "expected request schema warning, got {:?}",
            mismatch.warnings
        );

        // Publish event drift also warns without blocking.
        let m_pub_auth = m_provider
            .clone()
            .with_asyncapi(test_asyncapi(
                json!({
                    "ev": {
                        "address": "provider/events",
                        "x-default-permissions": "allow",
                        "messages": {
                            "e": { "payload": { "type": "object", "required": ["a"], "properties": { "a": { "type": "string" } } } }
                        }
                    }
                }),
                json!({
                    "pubEv": {
                        "action": "send",
                        "channel": { "$ref": "#/channels/ev" },
                        "x-mode": "publish",
                        "messages": [{ "$ref": "#/channels/ev/messages/e" }]
                    }
                }),
            ))
            .unwrap();
        let m_pub_sub = ModuleManifest::new("ghcr.io/acme/sub")
            .with_version("0.1.0")
            .with_wasm("sub.wasm")
            .with_asyncapi(test_asyncapi(
                json!({
                    "ev": {
                        "address": "provider/events",
                        "messages": {
                            "e": { "payload": { "type": "object", "required": ["a", "b"], "properties": { "a": { "type": "string" }, "b": { "type": "integer" } } } }
                        }
                    }
                }),
                json!({
                    "onEv": {
                        "action": "receive",
                        "channel": { "$ref": "#/channels/ev" },
                        "x-mode": "publish",
                        "messages": [{ "$ref": "#/channels/ev/messages/e" }]
                    }
                }),
            ))
            .unwrap();
        let s_sub = ModuleState::new("ghcr.io/acme/sub", "0.1.0");
        let pub_plan = compute_dependency_plan(&[
            (&s_provider, Some(&m_pub_auth)),
            (&s_sub, Some(&m_pub_sub)),
        ]);
        assert!(pub_plan.active_ids.contains("ghcr.io/acme/sub"));
        assert!(
            pub_plan.warnings.get("ghcr.io/acme/sub").is_some_and(|w| w
                .iter()
                .any(|msg| msg.contains("incompatible event schema"))),
            "{:?}",
            pub_plan.warnings
        );

        // Transport mode mismatch remains a Hard block.
        let m_wrong_mode = m_agent
            .clone()
            .with_asyncapi(test_asyncapi(
                json!({ "models": { "address": "provider/models/list" } }),
                json!({
                    "callModels": {
                        "action": "send",
                        "channel": { "$ref": "#/channels/models" },
                        "x-mode": "request_stream"
                    }
                }),
            ))
            .unwrap();
        let m_req_mode_prov = m_provider
            .clone()
            .with_asyncapi(test_asyncapi(
                json!({ "models": { "address": "provider/models/list", "x-default-permissions": "allow" } }),
                json!({
                    "serveModels": {
                        "action": "receive",
                        "channel": { "$ref": "#/channels/models" },
                        "x-mode": "request"
                    }
                }),
            ))
            .unwrap();
        let mode_plan = compute_dependency_plan(&[
            (&s_agent, Some(&m_wrong_mode)),
            (&s_provider, Some(&m_req_mode_prov)),
        ]);
        assert!(matches!(
            mode_plan.blocked.get("ghcr.io/acme/agent"),
            Some(DepBlockReason::Hard(msg)) if msg.contains("incompatible mode")
        ));

        // Required dependency cycle A <-> B hard-blocks both modules.
        let s_a = ModuleState::new("ghcr.io/acme/cyc-a", "0.1.0");
        let s_b = ModuleState::new("ghcr.io/acme/cyc-b", "0.1.0");
        let m_a = ModuleManifest::new("ghcr.io/acme/cyc-a")
            .with_version("0.1.0")
            .with_package(PackageDependency {
                package: "ghcr.io/acme/cyc-b".into(),
                version: Some("0.1.0".into()),
                optional: false,
            });
        let m_b = ModuleManifest::new("ghcr.io/acme/cyc-b")
            .with_version("0.1.0")
            .with_package(PackageDependency {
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
                "packages": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("m-mid.oci"),
            json!({
                "id": "ghcr.io/acme/m-mid",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "packages": [{ "package": "ghcr.io/acme/a-base", "version": "0.1.0" }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("z-top.oci"),
            json!({
                "id": "ghcr.io/acme/z-top",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "packages": [{ "package": "ghcr.io/acme/m-mid", "version": "0.1.0" }]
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
            orch.mount(Arc::new(RecordingModule {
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
            orch.mount(Arc::new(RecordingModule {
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
                "packages": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("mod-b.oci"),
            json!({
                "id": "ghcr.io/acme/mod-b",
                "version": "0.1.2-dev.4",
                "protocol": PROTOCOL_VERSION,
                "packages": [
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
                "packages": [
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
                "packages": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("mod-a.oci"),
            json!({
                "id": "ghcr.io/acme/mod-a",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "packages": [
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
                "packages": [{ "package": "ghcr.io/acme/cyc-b" }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("cyc-b.oci"),
            json!({
                "id": "ghcr.io/acme/cyc-b",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "packages": [{ "package": "ghcr.io/acme/cyc-a" }]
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
                "packages": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }],
                "asyncapi": {
                    "asyncapi": "3.0.0",
                    "info": { "title": "dispatch", "version": "0.1.2" },
                    "channels": {
                        "fs": { "address": "kernel/host/fs" },
                        "exec": { "address": "kernel/host/exec" }
                    },
                    "operations": {
                        "useFs": {
                            "action": "send",
                            "channel": { "$ref": "#/channels/fs" },
                            "x-mode": "virtual"
                        },
                        "useExec": {
                            "action": "send",
                            "channel": { "$ref": "#/channels/exec" },
                            "x-mode": "virtual"
                        }
                    }
                }
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("ride-std-ext.oci"),
            json!({
                "id": "ghcr.io/sheason2019/ride-std-ext",
                "version": "0.1.2",
                "protocol": PROTOCOL_VERSION,
                "packages": [
                    { "package": "ghcr.io/sheason2019/ride-std-ext-dispatch", "version": "0.1.0" }
                ]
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
                crate::permissions::VIRTUAL_HOST_EXEC.to_string(),
                crate::permissions::VIRTUAL_HOST_FS.to_string()
            ]
        );

        // Approving the dependency automatically activates both the dependency and the meta-package.
        loader
            .set_enabled(
                &orch.bus(),
                "ghcr.io/sheason2019/ride-std-ext-dispatch",
                true,
                &[
                    crate::permissions::VIRTUAL_HOST_FS.to_string(),
                    crate::permissions::VIRTUAL_HOST_EXEC.to_string(),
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
                "packages": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("mod-dropped.oci"),
            json!({
                "id": "ghcr.io/acme/mod-dropped",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "packages": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("mod-standalone.oci"),
            json!({
                "id": "ghcr.io/acme/mod-standalone",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "packages": [{ "package": "ghcr.io/acme/optional-stub", "optional": true }]
            }),
        );
        write_meta_oci_layout(
            &pkg_dir.join("meta.oci"),
            json!({
                "id": "ghcr.io/acme/meta",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "packages": [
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
                "packages": [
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

    #[test]
    fn all_eleven_real_ride_std_manifests_parse_have_no_authority_conflicts_and_order_topologically()
     {
        use crate::asyncapi::OperationMode;
        use crate::wasm::bus::patterns_overlap;
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let meta_paths = [
            "crates/ride-std/module.json",
            "crates/ride-std-ext/module.json",
        ];
        let wasm_paths = [
            "crates/ride-std/ride-std-provider/module.json",
            "crates/ride-std/ride-std-agent/module.json",
            "crates/ride-std/ride-std-peer/module.json",
            "crates/ride-std/ride-std-chat/module.json",
            "crates/ride-std-ext/ride-std-ext-dispatch/module.json",
            "crates/ride-std-ext/ride-std-ext-subagents/module.json",
            "crates/ride-std-ext/ride-std-ext-mcp/module.json",
            "crates/ride-std-ext/ride-std-ext-time/module.json",
            "crates/ride-std-ext/ride-std-ext-counter/module.json",
            "crates/ride-std-ext/ride-std-ext-novel/module.json",
            "crates/ride-std-ext/ride-std-ext-foundry/module.json",
        ];

        for rel in meta_paths {
            let raw = std::fs::read_to_string(repo_root.join(rel))
                .unwrap_or_else(|e| panic!("read {rel}: {e}"));
            let m = ModuleManifest::parse(&raw).unwrap_or_else(|e| panic!("parse {rel}: {e}"));
            assert!(m.is_meta_package(), "{rel} must be a meta-package");
            let expected = if rel.contains("ride-std-ext") { 6 } else { 4 };
            assert_eq!(
                m.packages.len(),
                expected,
                "{rel} must list {expected} packages"
            );
        }

        let mut parsed = Vec::with_capacity(wasm_paths.len());
        let mut states = Vec::with_capacity(wasm_paths.len());
        for rel in wasm_paths {
            let bundled = crate::asyncapi::bundle::bundle_manifest_file(&repo_root.join(rel), None)
                .unwrap_or_else(|e| panic!("bundle {rel}: {e}"));
            let m =
                ModuleManifest::parse(&bundled.json).unwrap_or_else(|e| panic!("parse {rel}: {e}"));
            assert!(
                m.compiled_asyncapi().is_some(),
                "{rel} must have compiled AsyncAPI 3.0 spec"
            );
            let st = ModuleState::new(&m.id, &m.version);
            parsed.push(m);
            states.push(st);
        }

        // Verify zero overlapping Request / RequestStream authorities across all 9 WASM modules.
        for i in 0..parsed.len() {
            let a_spec = parsed[i].compiled_asyncapi().unwrap();
            for j in (i + 1)..parsed.len() {
                let b_spec = parsed[j].compiled_asyncapi().unwrap();
                for a_op in a_spec.operations.iter().filter(|op| {
                    op.is_authority()
                        && matches!(
                            op.mode,
                            OperationMode::Request | OperationMode::RequestStream
                        )
                }) {
                    for b_op in b_spec.operations.iter().filter(|op| {
                        op.is_authority()
                            && matches!(
                                op.mode,
                                OperationMode::Request | OperationMode::RequestStream
                            )
                    }) {
                        assert!(
                            !patterns_overlap(&a_op.pattern, &b_op.pattern),
                            "authority conflict on `{}` ({}) vs `{}` ({})",
                            a_op.pattern,
                            parsed[i].id,
                            b_op.pattern,
                            parsed[j].id
                        );
                    }
                }
            }
        }

        let entries: Vec<(&ModuleState, Option<&ModuleManifest>)> = states
            .iter()
            .zip(parsed.iter())
            .map(|(s, m)| (s, Some(m)))
            .collect();
        let unapproved_plan = compute_dependency_plan(&entries);
        for (id, reason) in &unapproved_plan.blocked {
            assert!(
                !matches!(reason, DepBlockReason::Hard(_)),
                "module `{id}` has unexpected hard block: {reason:?}"
            );
        }

        let mut all_defs = builtin_kernel_definitions();
        for m in &parsed {
            all_defs.extend(module_defined_permissions(m));
        }
        for (st, m) in states.iter_mut().zip(parsed.iter()) {
            for perm in module_pending_permissions(m, st, &all_defs) {
                st.permission_grants
                    .insert(perm, crate::permissions::PermissionDecision::Allow);
            }
        }
        let approved_entries: Vec<(&ModuleState, Option<&ModuleManifest>)> = states
            .iter()
            .zip(parsed.iter())
            .map(|(s, m)| (s, Some(m)))
            .collect();
        let plan = compute_dependency_plan(&approved_entries);
        assert!(
            plan.blocked.is_empty(),
            "no real ride-std/ride-std-ext module should be blocked after approval: {:?}",
            plan.blocked
        );
        assert!(
            plan.warnings.is_empty(),
            "no real ride-std/ride-std-ext module should emit schema drift warnings: {:?}",
            plan.warnings
        );
        assert_eq!(
            plan.active_ids.len(),
            wasm_paths.len(),
            "all 9 WASM modules should activate after approval: {:?}",
            plan.active_ids
        );
        let pos = |id: &str| {
            plan.start_order
                .iter()
                .position(|x| x == id)
                .unwrap_or_else(|| panic!("missing {id} in start_order: {:?}", plan.start_order))
        };
        assert!(
            pos("ghcr.io/sheason2019/ride-std-provider")
                < pos("ghcr.io/sheason2019/ride-std-agent"),
            "provider must start before agent: {:?}",
            plan.start_order
        );
        assert!(
            pos("ghcr.io/sheason2019/ride-std-agent") < pos("ghcr.io/sheason2019/ride-std-peer"),
            "agent must start before peer: {:?}",
            plan.start_order
        );
        assert!(
            pos("ghcr.io/sheason2019/ride-std-peer") < pos("ghcr.io/sheason2019/ride-std-chat"),
            "peer must start before chat: {:?}",
            plan.start_order
        );
    }

    #[test]
    fn real_ride_std_core_channels_compile_validators_and_reject_bad_json() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let wasm_paths = [
            "crates/ride-std/ride-std-provider/module.json",
            "crates/ride-std/ride-std-agent/module.json",
            "crates/ride-std/ride-std-peer/module.json",
            "crates/ride-std/ride-std-chat/module.json",
            "crates/ride-std-ext/ride-std-ext-dispatch/module.json",
            "crates/ride-std-ext/ride-std-ext-subagents/module.json",
            "crates/ride-std-ext/ride-std-ext-mcp/module.json",
            "crates/ride-std-ext/ride-std-ext-time/module.json",
            "crates/ride-std-ext/ride-std-ext-counter/module.json",
            "crates/ride-std-ext/ride-std-ext-novel/module.json",
            "crates/ride-std-ext/ride-std-ext-foundry/module.json",
        ];
        for rel in wasm_paths {
            let bundled =
                crate::asyncapi::bundle::bundle_manifest_file(&repo_root.join(rel), None).unwrap();
            let m = ModuleManifest::parse(&bundled.json).unwrap();
            let compiled = m.compiled_asyncapi().unwrap();
            let has_real_validator = compiled.operations.iter().any(|op| {
                !matches!(op.request_validator, crate::asyncapi::PayloadValidator::Any)
                    || !matches!(op.reply_validator, crate::asyncapi::PayloadValidator::Any)
            });
            assert!(
                has_real_validator,
                "{rel} must compile at least one non-Any PayloadValidator"
            );
        }

        for (rel, channel) in [
            (
                "crates/ride-std/ride-std-provider/module.json",
                "provider/llm/stream",
            ),
            (
                "crates/ride-std/ride-std-agent/module.json",
                "agent/session/api",
            ),
            (
                "crates/ride-std/ride-std-peer/module.json",
                "peer/session/control",
            ),
        ] {
            let bundled =
                crate::asyncapi::bundle::bundle_manifest_file(&repo_root.join(rel), None).unwrap();
            let m = ModuleManifest::parse(&bundled.json).unwrap();
            let compiled = m.compiled_asyncapi().unwrap();
            let (op, _) = compiled
                .find_authority(channel)
                .unwrap_or_else(|| panic!("missing authority {channel} on {}", m.id));
            assert!(
                !matches!(op.request_validator, crate::asyncapi::PayloadValidator::Any),
                "{} {channel} must compile a real request validator",
                m.id
            );
            assert!(
                op.request_validator.validate_bytes(b"{not-json").is_err(),
                "{} {channel} must reject invalid JSON",
                m.id
            );
            assert!(
                op.request_validator.validate_bytes(b"{}").is_err(),
                "{} {channel} must reject empty object missing required fields",
                m.id
            );
            if channel == "provider/llm/stream" {
                assert!(
                    op.reply_validator
                        .validate_bytes(br#"[{"Text":"hi"}]"#)
                        .is_ok(),
                    "provider/llm/stream reply chunk must accept Vec<PromptDelta>"
                );
                assert!(
                    op.reply_validator
                        .validate_bytes(br#"{"Text":"hi"}"#)
                        .is_err(),
                    "provider/llm/stream reply chunk must reject single PromptDelta object"
                );
            }
        }
    }
}
