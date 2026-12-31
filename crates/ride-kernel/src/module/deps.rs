//! Recursive AsyncAPI channel dependency resolution and concurrent background installation.
//!
//! Direct user installs commit with [`ExplicitMode::MarkExplicit`]; transitive
//! providers pulled to satisfy required outbound AsyncAPI calls commit with
//! [`ExplicitMode::AsDependency`], keeping `explicit: false` on new dependency
//! records while never stripping an existing explicit flag.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;

use super::install::{ExplicitMode, ModuleLoader, PreparedModuleWithFp, StagedBatchEntry};
use super::state::{ModuleSource, ModuleState};
use super::{ModuleDirs, layout, oci};
use crate::asyncapi::{
    OperationAction, OperationMode, check_sender_to_receiver,
    kernel_spec::{is_reserved_namespace, lookup_builtin_rule},
};
use crate::identity::channel_pattern_matches;
use crate::wasm::ModuleManifest;
use crate::wasm::bus::patterns_overlap;

const DEP_PULL_CONCURRENCY: usize = 4;

pub(super) struct DependencyPlan {
    /// Deterministic topological startup order (dependencies before dependents).
    pub(super) start_order: Vec<String>,
    /// Installed modules that are locally runnable and have every required
    /// (non-optional) dependency installed, SemVer-compatible, and active.
    pub(super) active_ids: HashSet<String>,
    /// Reason why a locally runnable module is blocked from activating.
    pub(super) blocked: HashMap<String, String>,
    /// Non-blocking directional AsyncAPI schema/mode compatibility warnings per module ID.
    pub(super) warnings: HashMap<String, Vec<String>>,
}

pub(super) fn resolve_channel_providers(
    consumer: &ModuleManifest,
    entries: &[(&ModuleState, Option<&ModuleManifest>)],
) -> (Vec<String>, Option<String>) {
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
            return (deps, Some(err));
        } else {
            return (
                deps,
                Some(format!(
                    "waiting for provider of channel `{}` (not installed)",
                    op.pattern
                )),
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
            if let Some(rule) = lookup_builtin_rule(&op.pattern)
                && rule.mode != op.mode
            {
                warnings.push(format!(
                    "incompatible mode on `{}`: expected {:?}, host offers {:?}",
                    op.pattern, op.mode, rule.mode
                ));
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
    resolve_channel_providers(manifest, entries).0
}

/// Computes topological startup order and effective activation state across all
/// installed modules via required outbound AsyncAPI `request` / `request_stream`
/// operations.
pub(super) fn compute_dependency_plan(
    entries: &[(&ModuleState, Option<&ModuleManifest>)],
) -> DependencyPlan {
    let by_id: HashMap<&str, (&ModuleState, Option<&ModuleManifest>)> = entries
        .iter()
        .map(|&(state, manifest)| (state.id.as_str(), (state, manifest)))
        .collect();

    // 1. Precompute effective dependency IDs per module.
    let mut dep_ids_map: HashMap<String, Vec<String>> = HashMap::with_capacity(entries.len());
    let mut channel_block_map: HashMap<String, String> = HashMap::new();
    for &(state, manifest) in entries {
        if let Some(m) = manifest {
            let (ids, block) = resolve_channel_providers(m, entries);
            dep_ids_map.insert(state.id.clone(), ids);
            if let Some(reason) = block {
                channel_block_map.insert(state.id.clone(), reason);
            }
        }
    }

    // 2. Deterministic Kahn topological sort (dep -> dependent).
    let start_order = kahn_start_order(entries, &by_id, &dep_ids_map);

    // 3. Inductive (least fixed-point) effective activation.
    let mut locally_runnable: HashSet<String> = HashSet::new();
    for &(state, manifest) in entries {
        if manifest.is_some()
            && !state.disabled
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
            let deps_ok = dep_ids_map
                .get(id)
                .is_some_and(|ids| ids.iter().all(|dep_id| active_ids.contains(dep_id)));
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
            if let Some((state, Some(_))) = by_id.get(id.as_str())
                && !state.disabled
                && state.last_error.is_none()
            {
                blocked.insert(id.clone(), reason.clone());
            }
            continue;
        }
        if !locally_runnable.contains(id) {
            continue;
        }
        if let Some(reason) = classify_block_reason(
            dep_ids_map.get(id).map(Vec::as_slice).unwrap_or(&[]),
            &by_id,
            &active_ids,
            &blocked,
        ) {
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
    for &(state, _) in entries {
        indegree.entry(state.id.clone()).or_insert(0);
        let mut seen_deps = HashSet::new();
        let dep_iter: &[String] = dep_ids_map.get(&state.id).map(Vec::as_slice).unwrap_or(&[]);
        for dep_id in dep_iter.iter().map(String::as_str) {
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
    resolved_deps: &[String],
    by_id: &HashMap<&str, (&ModuleState, Option<&ModuleManifest>)>,
    active_ids: &HashSet<String>,
    blocked: &HashMap<String, String>,
) -> Option<String> {
    for dep_id in resolved_deps.iter().map(String::as_str) {
        match by_id.get(dep_id) {
            None => {
                return Some(format!("waiting for dependency `{dep_id}` (not installed)"));
            }
            Some((_, None)) => {
                return Some(format!(
                    "waiting for dependency `{dep_id}` (invalid manifest)"
                ));
            }
            Some((dep_state, Some(_))) => {
                if active_ids.contains(dep_id) {
                    continue;
                }
                if let Some(reason) = blocked.get(dep_id) {
                    return Some(format!("waiting for dependency `{dep_id}` ({reason})"));
                }
                if dep_state.disabled {
                    return Some(format!("waiting for dependency `{dep_id}` (disabled)"));
                }
                if dep_state.last_error.is_some() {
                    return Some(format!("waiting for dependency `{dep_id}` (runtime error)"));
                }
                return Some(format!("circular dependency involving `{dep_id}`"));
            }
        }
    }
    None
}

pub(super) enum DepSourceContext {
    Remote { tag_hint: Option<String> },
    LocalDir(PathBuf),
    ArchiveOnly,
}

enum DiscoveredProvider {
    Local {
        id: String,
        path: PathBuf,
    },
    Remote {
        id: String,
        candidate_ref: Option<String>,
    },
}

impl DiscoveredProvider {
    fn id(&self) -> &str {
        match self {
            Self::Local { id, .. } | Self::Remote { id, .. } => id,
        }
    }
}

impl ModuleLoader {
    /// Resolve and install missing transitive AsyncAPI channel dependencies wave by wave,
    /// fetching remote providers concurrently and compiling each wave's WASM modules in parallel.
    /// Caller must already hold `self.lock`.
    pub(super) async fn resolve_and_install_dependencies(
        &self,
        bus: &crate::wasm::Bus,
        roots: &[ModuleManifest],
        source_ctx: &DepSourceContext,
        approve: &[String],
        precompiled: &mut HashMap<String, PreparedModuleWithFp>,
        warnings: &mut Vec<String>,
    ) {
        let mut frontier: Vec<ModuleManifest> = roots.to_vec();
        let mut visited: HashSet<String> = roots.iter().map(|m| m.id.clone()).collect();

        while !frontier.is_empty() {
            let installed = self.installed_manifests();
            let mut next_frontier = Vec::new();
            let mut missing_targets: Vec<DiscoveredProvider> = Vec::new();
            let mut queued_ids: HashSet<String> = HashSet::new();

            for manifest in frontier {
                let Some(spec) = manifest.compiled_asyncapi() else {
                    continue;
                };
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
                            next_frontier.push(existing.clone());
                        }
                        continue;
                    }
                    let Some(provider) =
                        self.find_provider_for_channel(&op.pattern, source_ctx, warnings)
                    else {
                        continue;
                    };
                    let id = provider.id().to_string();
                    if visited.insert(id.clone()) && queued_ids.insert(id) {
                        missing_targets.push(provider);
                    }
                }
            }

            if !missing_targets.is_empty() {
                let staged = self
                    .fetch_and_stage_dependency_wave(missing_targets, source_ctx, warnings)
                    .await;
                if !staged.is_empty() {
                    let entry_refs: Vec<&StagedBatchEntry> = staged.iter().collect();
                    let mut compiled_map = self
                        .compile_staged_entries_parallel(bus, &entry_refs, approve, true)
                        .await;
                    for entry in staged {
                        let target_id = entry.manifest.id.clone();
                        let manifest = entry.manifest.clone();
                        let compiled_entry = compiled_map.remove(&target_id);
                        match self
                            .commit_staged_entry_deferred(
                                bus,
                                entry,
                                approve,
                                true,
                                compiled_entry,
                                precompiled,
                            )
                            .await
                        {
                            Ok(_) => next_frontier.push(manifest),
                            Err(err) => warnings.push(format!("dependency `{target_id}`: {err}")),
                        }
                    }
                }
            }

            frontier = next_frontier;
        }
    }

    fn find_provider_for_channel(
        &self,
        channel_pattern: &str,
        source_ctx: &DepSourceContext,
        warnings: &mut Vec<String>,
    ) -> Option<DiscoveredProvider> {
        match source_ctx {
            DepSourceContext::LocalDir(dir) => {
                let mut matches: Vec<(String, PathBuf)> = Vec::new();
                if let Ok(read) = std::fs::read_dir(dir) {
                    let mut paths: Vec<PathBuf> =
                        read.filter_map(Result::ok).map(|e| e.path()).collect();
                    paths.sort();
                    for path in paths {
                        if !layout::is_oci_layout_path(&path) {
                            continue;
                        }
                        if let Ok(pkg) = layout::load_oci_layout(&path)
                            && pkg
                                .manifest
                                .authority_patterns()
                                .iter()
                                .any(|p| channel_pattern_matches(p, channel_pattern))
                            && !matches.iter().any(|(id, _)| id == &pkg.manifest.id)
                        {
                            matches.push((pkg.manifest.id, path));
                        }
                    }
                }
                match matches.len() {
                    1 => {
                        let (id, path) = matches.into_iter().next()?;
                        Some(DiscoveredProvider::Local { id, path })
                    }
                    0 => {
                        warnings.push(format!(
                            "no local sibling package provides channel `{channel_pattern}` in {}",
                            dir.display()
                        ));
                        None
                    }
                    _ => {
                        let ids: Vec<&str> = matches.iter().map(|(id, _)| id.as_str()).collect();
                        warnings.push(format!(
                            "multiple local packages provide channel `{channel_pattern}`: {}",
                            ids.join(", ")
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
                let mut matches: Vec<(String, Option<String>)> = Vec::new();
                for entry in snapshot
                    .modules
                    .iter()
                    .filter(|m| enabled_sources.contains(m.source_reference.as_str()))
                {
                    if entry
                        .provides_channels
                        .iter()
                        .any(|p| channel_pattern_matches(p, channel_pattern))
                        && !matches.iter().any(|(id, _)| id == &entry.id)
                    {
                        let cand_ref = (!entry.entry.reference.trim().is_empty())
                            .then(|| entry.entry.reference.clone());
                        matches.push((entry.id.clone(), cand_ref));
                    }
                }
                match matches.len() {
                    1 => {
                        let (id, candidate_ref) = matches.into_iter().next()?;
                        Some(DiscoveredProvider::Remote { id, candidate_ref })
                    }
                    0 => {
                        warnings.push(format!(
                            "no subscribed candidate catalog provides channel `{channel_pattern}`"
                        ));
                        None
                    }
                    _ => {
                        let ids: Vec<&str> = matches.iter().map(|(id, _)| id.as_str()).collect();
                        warnings.push(format!(
                            "multiple candidate modules provide channel `{channel_pattern}`: {}",
                            ids.join(", ")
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

    async fn fetch_and_stage_dependency_wave(
        &self,
        targets: Vec<DiscoveredProvider>,
        source_ctx: &DepSourceContext,
        warnings: &mut Vec<String>,
    ) -> Vec<StagedBatchEntry> {
        use futures::stream::{self, StreamExt};

        match source_ctx {
            DepSourceContext::LocalDir(_) => {
                let mut staged = Vec::with_capacity(targets.len());
                for target in targets {
                    let DiscoveredProvider::Local { id, path } = target else {
                        continue;
                    };
                    match layout::load_oci_layout(&path).and_then(|pkg| {
                        let staging_dir = layout::stage_oci_package(&self.context.paths, &pkg)?;
                        Ok((pkg, staging_dir))
                    }) {
                        Ok((pkg, staging_dir)) => staged.push(StagedBatchEntry {
                            manifest: pkg.manifest,
                            staging_dir,
                            source: ModuleSource::Oci {
                                reference: path.display().to_string(),
                                digest: pkg.manifest_digest,
                                config_digest: pkg.config_digest,
                                metadata_digest: pkg.metadata_digest,
                                last_good_digest: None,
                            },
                            expected_id: Some(id),
                            explicit: ExplicitMode::AsDependency,
                            preserve_last_good: true,
                        }),
                        Err(err) => warnings.push(format!("dependency `{id}`: {err}")),
                    }
                }
                staged
            }
            DepSourceContext::Remote { tag_hint } => {
                let paths = self.context.paths.clone();
                let tag_hint = tag_hint.clone();
                let mut pulled_slots: Vec<(
                    usize,
                    String,
                    String,
                    Result<oci::CachedOciModule, String>,
                )> = stream::iter(targets.into_iter().enumerate())
                    .map(|(idx, target)| {
                        let paths = paths.clone();
                        let tag_hint = tag_hint.clone();
                        async move {
                            let (id, candidate_ref) = match target {
                                DiscoveredProvider::Remote { id, candidate_ref } => {
                                    (id, candidate_ref)
                                }
                                DiscoveredProvider::Local { id, .. } => (id, None),
                            };
                            let spec = match tag_hint.as_deref() {
                                Some(tag) => append_tag_hint_if_untagged(&id, Some(tag)),
                                None => candidate_ref.unwrap_or_else(|| id.clone()),
                            };
                            let res = oci::pull_to_cas(&paths, &spec).await;
                            (idx, id, spec, res)
                        }
                    })
                    .buffer_unordered(DEP_PULL_CONCURRENCY)
                    .collect()
                    .await;
                pulled_slots.sort_by_key(|(idx, _, _, _)| *idx);

                let mut staged = Vec::with_capacity(pulled_slots.len());
                for (_, id, spec, res) in pulled_slots {
                    let pulled = match res {
                        Ok(cached) => match cached.stage(&self.context.paths) {
                            Ok(pulled) => Ok(pulled),
                            Err(_) => oci::pull_and_stage(&self.context.paths, &spec).await,
                        },
                        Err(err) => Err(err),
                    };
                    match pulled {
                        Ok(pulled) => staged.push(StagedBatchEntry {
                            manifest: pulled.manifest,
                            staging_dir: pulled.staging_dir,
                            source: ModuleSource::Oci {
                                reference: pulled.reference,
                                digest: pulled.manifest_digest,
                                config_digest: pulled.config_digest,
                                metadata_digest: pulled.metadata_digest,
                                last_good_digest: None,
                            },
                            expected_id: Some(id),
                            explicit: ExplicitMode::AsDependency,
                            preserve_last_good: true,
                        }),
                        Err(err) => warnings.push(format!("dependency `{id}`: {err}")),
                    }
                }
                staged
            }
            DepSourceContext::ArchiveOnly => Vec::new(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module::oci_contract::{
        OCI_INDEX_MEDIA_TYPE, OCI_MANIFEST_MEDIA_TYPE, RIDE_MODULE_METADATA_MEDIA_TYPE,
        RIDE_WASM_MEDIA_TYPE, WASM_CONFIG_MEDIA_TYPE, WasmOciConfig,
    };
    use crate::module::{LoaderContext, sha256_hex};
    use crate::wasm::PROTOCOL_VERSION;
    use crate::{NodeRole, Orchestrator, RidePaths, WasmRuntime};
    use serde_json::json;
    use std::path::Path;
    use std::sync::Arc;

    fn write_wasm_oci_layout(layout_dir: &Path, mut metadata_json: serde_json::Value) {
        let wasm_bytes = crate::module::test_network_listener_wasm();
        let wasm_sha = sha256_hex(&wasm_bytes);
        if let Some(obj) = metadata_json.as_object_mut() {
            obj.entry("wasm".to_string())
                .or_insert_with(|| json!("module.wasm"));
        }
        let metadata_bytes = serde_json::to_vec_pretty(&metadata_json).unwrap();
        let meta_sha = sha256_hex(&metadata_bytes);
        let cfg = WasmOciConfig {
            created: None,
            architecture: "wasm".to_string(),
            os: "wasip3".to_string(),
            layer_digests: vec![format!("sha256:{wasm_sha}")],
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
            "layers": [
                {
                    "mediaType": RIDE_WASM_MEDIA_TYPE,
                    "digest": format!("sha256:{wasm_sha}"),
                    "size": wasm_bytes.len(),
                    "annotations": {
                        "org.opencontainers.image.title": "module.wasm"
                    }
                },
                {
                    "mediaType": RIDE_MODULE_METADATA_MEDIA_TYPE,
                    "digest": format!("sha256:{meta_sha}"),
                    "size": metadata_bytes.len(),
                    "annotations": {
                        "org.opencontainers.image.title": "module.json"
                    }
                }
            ]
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
        std::fs::write(blobs.join(&wasm_sha), wasm_bytes).unwrap();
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

    fn rpc_asyncapi(provides: Option<&str>, requires: &[&str]) -> serde_json::Value {
        let mut channels = serde_json::Map::new();
        let mut operations = serde_json::Map::new();
        if let Some(addr) = provides {
            channels.insert(
                "serve".into(),
                json!({ "address": addr, "x-default-permissions": "allow" }),
            );
            operations.insert(
                "serveOp".into(),
                json!({
                    "action": "receive",
                    "channel": { "$ref": "#/channels/serve" },
                    "x-mode": "request"
                }),
            );
        }
        for (idx, addr) in requires.iter().enumerate() {
            let ch = format!("req{idx}");
            channels.insert(ch.clone(), json!({ "address": addr }));
            operations.insert(
                format!("call{idx}"),
                json!({
                    "action": "send",
                    "channel": { "$ref": format!("#/channels/{ch}") },
                    "x-mode": "request"
                }),
            );
        }
        json!({
            "asyncapi": "3.0.0",
            "info": { "title": "test", "version": "0.1.0" },
            "channels": channels,
            "operations": operations,
        })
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
        reason = "single scenario testing topo order, disable, sandbox, mismatch, and cycles"
    )]
    fn compute_dependency_plan_orders_topologically_and_cascades_blocks() {
        let mut s_provider = ModuleState::new("ghcr.io/acme/provider", "0.1.2-dev.4");
        let s_agent = ModuleState::new("ghcr.io/acme/agent", "0.1.2-dev.4");
        let s_peer = ModuleState::new("ghcr.io/acme/peer", "0.1.2-dev.4");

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

        // All enabled: dependencies strictly precede dependents via AsyncAPI channels.
        let plan = compute_dependency_plan(&[
            (&s_peer, Some(&m_peer)),
            (&s_agent, Some(&m_agent)),
            (&s_provider, Some(&m_provider)),
        ]);
        let pos = |id: &str| plan.start_order.iter().position(|x| x == id).unwrap();
        assert!(pos("ghcr.io/acme/provider") < pos("ghcr.io/acme/agent"));
        assert!(pos("ghcr.io/acme/agent") < pos("ghcr.io/acme/peer"));
        assert_eq!(plan.active_ids.len(), 3);
        assert!(plan.blocked.is_empty());

        // Disabling provider transitively hard-blocks agent and peer.
        s_provider.disabled = true;
        let blocked_plan = compute_dependency_plan(&[
            (&s_peer, Some(&m_peer)),
            (&s_agent, Some(&m_agent)),
            (&s_provider, Some(&m_provider)),
        ]);
        assert!(blocked_plan.active_ids.is_empty());
        for id in ["ghcr.io/acme/agent", "ghcr.io/acme/peer"] {
            assert!(
                blocked_plan.blocked.contains_key(id),
                "expected block for {id}, got {:?}",
                blocked_plan.blocked.get(id)
            );
        }

        // Unapproved permissions do not block activation in sandbox-first mode.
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
        let sandbox_plan = compute_dependency_plan(&[
            (&s_peer, Some(&m_peer)),
            (&s_agent, Some(&m_agent)),
            (&s_provider, Some(&m_provider_risky)),
        ]);
        assert!(
            sandbox_plan.blocked.is_empty(),
            "unapproved permissions must not block module or dependency activation: {:?}",
            sandbox_plan.blocked
        );
        for id in [
            "ghcr.io/acme/provider",
            "ghcr.io/acme/agent",
            "ghcr.io/acme/peer",
        ] {
            assert!(
                sandbox_plan.active_ids.contains(id),
                "expected {id} active in sandbox without pre-approval"
            );
        }

        // Payload schema mismatch warns without hard-blocking consumer.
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
            Some(msg) if msg.contains("incompatible mode")
        ));

        // Required AsyncAPI dependency cycle A <-> B hard-blocks both modules.
        let s_a = ModuleState::new("ghcr.io/acme/cyc-a", "0.1.0");
        let s_b = ModuleState::new("ghcr.io/acme/cyc-b", "0.1.0");
        let m_a = ModuleManifest::new("ghcr.io/acme/cyc-a")
            .with_version("0.1.0")
            .with_wasm("a.wasm")
            .with_asyncapi(
                serde_json::from_value(rpc_asyncapi(Some("cyc-a/rpc"), &["cyc-b/rpc"])).unwrap(),
            )
            .unwrap();
        let m_b = ModuleManifest::new("ghcr.io/acme/cyc-b")
            .with_version("0.1.0")
            .with_wasm("b.wasm")
            .with_asyncapi(
                serde_json::from_value(rpc_asyncapi(Some("cyc-b/rpc"), &["cyc-a/rpc"])).unwrap(),
            )
            .unwrap();
        let cycle_plan = compute_dependency_plan(&[(&s_a, Some(&m_a)), (&s_b, Some(&m_b))]);
        assert!(cycle_plan.active_ids.is_empty());
        for id in ["ghcr.io/acme/cyc-a", "ghcr.io/acme/cyc-b"] {
            assert!(
                matches!(
                    cycle_plan.blocked.get(id),
                    Some(msg) if msg.contains("circular")
                ),
                "expected circular block for {id}, got {:?}",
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
        write_wasm_oci_layout(
            &pkg_dir.join("a-base.oci"),
            json!({
                "id": "ghcr.io/acme/a-base",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": rpc_asyncapi(Some("acme/base/rpc"), &[])
            }),
        );
        write_wasm_oci_layout(
            &pkg_dir.join("m-mid.oci"),
            json!({
                "id": "ghcr.io/acme/m-mid",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": rpc_asyncapi(Some("acme/mid/rpc"), &["acme/base/rpc"])
            }),
        );
        write_wasm_oci_layout(
            &pkg_dir.join("z-top.oci"),
            json!({
                "id": "ghcr.io/acme/z-top",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": rpc_asyncapi(None, &["acme/mid/rpc"])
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
            let _ = orch.bus().unmount(id).await;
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
            let _ = orch.bus().unmount(id).await;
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
    async fn installs_transitive_diamond_dependencies_in_waves_and_promotes_on_direct_install() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg_dir = tmp.path().join("packages");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&pkg_dir).unwrap();

        write_wasm_oci_layout(
            &pkg_dir.join("mod-shared.oci"),
            json!({
                "id": "ghcr.io/acme/mod-shared",
                "version": "0.1.2-dev.4",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": rpc_asyncapi(Some("acme/shared/rpc"), &[])
            }),
        );
        write_wasm_oci_layout(
            &pkg_dir.join("mod-left.oci"),
            json!({
                "id": "ghcr.io/acme/mod-left",
                "version": "0.1.2-dev.4",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": rpc_asyncapi(Some("acme/left/rpc"), &["acme/shared/rpc"])
            }),
        );
        write_wasm_oci_layout(
            &pkg_dir.join("mod-right.oci"),
            json!({
                "id": "ghcr.io/acme/mod-right",
                "version": "0.1.2-dev.4",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": rpc_asyncapi(Some("acme/right/rpc"), &["acme/shared/rpc"])
            }),
        );
        write_wasm_oci_layout(
            &pkg_dir.join("mod-root.oci"),
            json!({
                "id": "ghcr.io/acme/mod-root",
                "version": "0.1.2-dev.4",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": rpc_asyncapi(None, &["acme/left/rpc", "acme/right/rpc"])
            }),
        );

        let (orch, loader) = setup_loader(&home);
        let report = loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("mod-root.oci"), &[])
            .await
            .expect("install diamond root");
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert!(report.enabled);

        let views = loader.list_views().expect("list views");
        let view_of = |id: &str| views.iter().find(|v| v.id == id).expect(id);
        assert!(view_of("ghcr.io/acme/mod-root").explicit);
        assert!(!view_of("ghcr.io/acme/mod-left").explicit);
        assert!(!view_of("ghcr.io/acme/mod-right").explicit);
        assert!(!view_of("ghcr.io/acme/mod-shared").explicit);

        // Explicitly installing mod-left promotes it to explicit: true while mod-shared stays explicit: false.
        loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("mod-left.oci"), &[])
            .await
            .expect("promote mod-left");
        let views = loader.list_views().expect("list views after promotion");
        let view_of = |id: &str| views.iter().find(|v| v.id == id).expect(id);
        assert!(view_of("ghcr.io/acme/mod-left").explicit);
        assert!(!view_of("ghcr.io/acme/mod-shared").explicit);
    }

    #[tokio::test]
    async fn handles_cyclic_asyncapi_dependencies_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg_dir = tmp.path().join("packages");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&pkg_dir).unwrap();

        write_wasm_oci_layout(
            &pkg_dir.join("cyc-a.oci"),
            json!({
                "id": "ghcr.io/acme/cyc-a",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": rpc_asyncapi(Some("cyc-a/rpc"), &["cyc-b/rpc"])
            }),
        );
        write_wasm_oci_layout(
            &pkg_dir.join("cyc-b.oci"),
            json!({
                "id": "ghcr.io/acme/cyc-b",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": rpc_asyncapi(Some("cyc-b/rpc"), &["cyc-a/rpc"])
            }),
        );
        let (orch, loader) = setup_loader(&home);
        let cyc_report = loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("cyc-a.oci"), &[])
            .await
            .expect("install cyc-a");
        assert!(cyc_report.warnings.is_empty(), "{:?}", cyc_report.warnings);
        assert!(!cyc_report.enabled);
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
    async fn consumer_activates_in_sandbox_with_unapproved_dependency_and_persists_grants() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg_dir = tmp.path().join("packages");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&pkg_dir).unwrap();

        write_wasm_oci_layout(
            &pkg_dir.join("ride-std-ext-dispatch.oci"),
            json!({
                "id": "ghcr.io/sheason2019/ride-std-ext-dispatch",
                "version": "0.1.2",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": {
                    "asyncapi": "3.0.0",
                    "info": { "title": "dispatch", "version": "0.1.2" },
                    "channels": {
                        "api": { "address": "dispatch/api", "x-default-permissions": "allow" },
                        "fs": { "address": "kernel/host/fs" },
                        "exec": { "address": "kernel/host/exec" }
                    },
                    "operations": {
                        "serveApi": {
                            "action": "receive",
                            "channel": { "$ref": "#/channels/api" },
                            "x-mode": "request"
                        },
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
        write_wasm_oci_layout(
            &pkg_dir.join("consumer.oci"),
            json!({
                "id": "ghcr.io/sheason2019/consumer",
                "version": "0.1.2",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": rpc_asyncapi(None, &["dispatch/api"])
            }),
        );

        let (orch, loader) = setup_loader(&home);
        let report = loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("consumer.oci"), &[])
            .await
            .expect("install consumer");
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert!(report.enabled);

        let views = loader.list_views().expect("views");
        let consumer = views
            .iter()
            .find(|v| v.id == "ghcr.io/sheason2019/consumer")
            .unwrap();
        assert!(consumer.explicit);
        assert!(consumer.enabled);
        assert!(consumer.last_error.is_none());

        let dep = views
            .iter()
            .find(|v| v.id == "ghcr.io/sheason2019/ride-std-ext-dispatch")
            .unwrap();
        assert!(!dep.explicit);
        assert!(dep.enabled);
        assert!(
            dep.required_permissions
                .iter()
                .all(|g| g.decision.is_none())
        );

        // Granting permissions later keeps both modules active and persists Allow.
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
            .expect("grant dispatch permissions");
        let views_after = loader.list_views().expect("views after grant");
        let dep_after = views_after
            .iter()
            .find(|v| v.id == "ghcr.io/sheason2019/ride-std-ext-dispatch")
            .unwrap();
        assert!(dep_after.enabled);
        assert!(
            dep_after
                .required_permissions
                .iter()
                .all(|g| { g.decision == Some(crate::permissions::PermissionDecision::Allow) })
        );
    }

    #[tokio::test]
    async fn prunes_unreachable_non_explicit_dependencies_on_upgrade_and_remove() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg_dir = tmp.path().join("packages");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&pkg_dir).unwrap();

        write_wasm_oci_layout(
            &pkg_dir.join("mod-kept.oci"),
            json!({
                "id": "ghcr.io/acme/mod-kept",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": rpc_asyncapi(Some("acme/kept/rpc"), &[])
            }),
        );
        write_wasm_oci_layout(
            &pkg_dir.join("mod-dropped.oci"),
            json!({
                "id": "ghcr.io/acme/mod-dropped",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": rpc_asyncapi(Some("acme/dropped/rpc"), &[])
            }),
        );
        write_wasm_oci_layout(
            &pkg_dir.join("mod-standalone.oci"),
            json!({
                "id": "ghcr.io/acme/mod-standalone",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": rpc_asyncapi(Some("acme/standalone/rpc"), &[])
            }),
        );
        write_wasm_oci_layout(
            &pkg_dir.join("consumer.oci"),
            json!({
                "id": "ghcr.io/acme/consumer",
                "version": "0.1.0",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": rpc_asyncapi(None, &["acme/kept/rpc", "acme/dropped/rpc"])
            }),
        );

        let (orch, loader) = setup_loader(&home);
        loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("mod-standalone.oci"), &[])
            .await
            .expect("install standalone");
        loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("consumer.oci"), &[])
            .await
            .expect("install consumer v1");

        let ids = |views: &[crate::module::ModuleView]| -> Vec<String> {
            views.iter().map(|v| v.id.clone()).collect()
        };
        let initial = loader.list_views().unwrap();
        assert_eq!(
            ids(&initial),
            vec![
                "ghcr.io/acme/consumer",
                "ghcr.io/acme/mod-dropped",
                "ghcr.io/acme/mod-kept",
                "ghcr.io/acme/mod-standalone",
            ]
        );

        // Upgrade consumer to drop `acme/dropped/rpc`.
        write_wasm_oci_layout(
            &pkg_dir.join("consumer.oci"),
            json!({
                "id": "ghcr.io/acme/consumer",
                "version": "0.2.0",
                "protocol": PROTOCOL_VERSION,
                "asyncapi": rpc_asyncapi(None, &["acme/kept/rpc"])
            }),
        );
        loader
            .install_oci_layout(&orch.bus(), &pkg_dir.join("consumer.oci"), &[])
            .await
            .expect("upgrade consumer v2");

        let after_upgrade = loader.list_views().unwrap();
        assert_eq!(
            ids(&after_upgrade),
            vec![
                "ghcr.io/acme/consumer",
                "ghcr.io/acme/mod-kept",
                "ghcr.io/acme/mod-standalone",
            ]
        );

        // Removing consumer prunes `mod-kept` (`explicit: false`), keeps `mod-standalone` (`explicit: true`).
        loader
            .remove(&orch.bus(), "ghcr.io/acme/consumer", false)
            .await
            .expect("remove consumer");
        let after_remove = loader.list_views().unwrap();
        assert_eq!(ids(&after_remove), vec!["ghcr.io/acme/mod-standalone"]);
    }

    #[test]
    fn all_ten_real_ride_std_manifests_parse_have_no_authority_conflicts_and_order_topologically() {
        use crate::asyncapi::OperationMode;
        use crate::wasm::bus::patterns_overlap;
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
            "crates/ride-std-ext/ride-std-ext-novel/module.json",
            "crates/ride-std-ext/ride-std-ext-foundry/module.json",
        ];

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
            let desc_warnings = m.permission_description_warnings();
            assert!(
                desc_warnings.is_empty(),
                "{rel} must document every authority channel and external permission: {desc_warnings:?}"
            );
            let st = ModuleState::new(&m.id, &m.version);
            parsed.push(m);
            states.push(st);
        }

        // Verify zero overlapping Request / RequestStream authorities across all 10 WASM modules.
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
        let plan = compute_dependency_plan(&entries);
        assert!(
            plan.blocked.is_empty(),
            "no real ride-std/ride-std-ext module should be blocked without pre-approval: {:?}",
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
            "all 10 WASM modules should activate immediately in sandbox: {:?}",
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
