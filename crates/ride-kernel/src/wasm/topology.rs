//! Deterministic channel routing topology (stage partitioning + priority Kahn
//! sort), host-side `bus-order.json` overrides, interface target expansion,
//! and cross-module boot DAG.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};
use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::bundle::parse_interface_target;

use super::manifest::{ListenRole, ListenSpec, ModuleManifest};

/// Unforgeable global module identifier (`CanonicalId` or `host/<name>`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModuleKey(pub String);

impl ModuleKey {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn host(name: impl AsRef<str>) -> Self {
        Self(format!("host/{}", name.as_ref()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_host(&self) -> bool {
        self.0.starts_with("host/") || self.0 == "host"
    }
}

impl fmt::Display for ModuleKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelMode {
    Call,
    Gather,
    Publish,
}

impl ChannelMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::Gather => "gather",
            Self::Publish => "publish",
        }
    }
}

/// Optional user-configured per-channel, per-role ordering stored in `<home>/bus-order.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BusOrderConfig {
    pub channels: BTreeMap<String, BTreeMap<String, Vec<String>>>,
}

impl BusOrderConfig {
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw =
            std::fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
        serde_json::from_str(&raw).map_err(|err| format!("{}: {err}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", path.display()))?;
        }
        let body = serde_json::to_string_pretty(self).map_err(|err| err.to_string())?;
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        std::fs::write(&tmp, body).map_err(|err| format!("{}: {err}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|err| format!("{}: {err}", path.display()))?;
        Ok(())
    }

    pub fn order_for(&self, channel: &str, role: ListenRole) -> Option<&[String]> {
        self.channels
            .get(channel)
            .and_then(|roles| roles.get(role.as_str()))
            .map(Vec::as_slice)
    }

    pub fn set_order(&mut self, channel: String, role: ListenRole, modules: Vec<String>) {
        if modules.is_empty() {
            if let Some(roles) = self.channels.get_mut(&channel) {
                roles.remove(role.as_str());
                if roles.is_empty() {
                    self.channels.remove(&channel);
                }
            }
            return;
        }
        self.channels
            .entry(channel)
            .or_default()
            .insert(role.as_str().to_string(), modules);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopologyEntry {
    pub id: String,
    pub role: ListenRole,
    pub priority: i32,
    pub active: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelTopology {
    pub channel: String,
    pub mode: ChannelMode,
    pub steps: Vec<TopologyEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingModule {
    pub id: String,
    pub missing_requires: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusTopology {
    pub channels: Vec<ChannelTopology>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<WaitingModule>,
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedSubscriber {
    pub(crate) key: ModuleKey,
    pub(crate) spec: ListenSpec,
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedChannel {
    pub(crate) mode: ChannelMode,
    pub(crate) has_default: bool,
    pub(crate) ordered: Vec<ResolvedSubscriber>,
    pub(crate) warnings: Vec<String>,
}

/// Validates and computes deterministic execution order for one channel's subscribers.
///
/// Pure function of `(active/mounted module manifests, user_orders, provides_by_iface)`:
/// independent of installation or hot-swap history.
pub(crate) fn resolve_channel_route(
    channel: &str,
    subscribers: &[(ModuleKey, ListenSpec)],
    user_roles: Option<&BTreeMap<String, Vec<String>>>,
    provides_by_iface: &HashMap<String, Vec<ModuleKey>>,
) -> Result<ResolvedChannel, String> {
    let has_publish = subscribers.iter().any(|(_, spec)| spec.role.is_publish());
    let has_request = subscribers.iter().any(|(_, spec)| !spec.role.is_publish());
    if has_publish && has_request {
        return Err(format!(
            "channel `{channel}` mixes publish (`projector`/`observer`) and request (`aspect`/`override`/`default`/`contributor`) listeners"
        ));
    }
    let has_default = subscribers
        .iter()
        .any(|(_, spec)| spec.role == ListenRole::Default);
    let has_contributor = subscribers
        .iter()
        .any(|(_, spec)| spec.role == ListenRole::Contributor);
    if has_default && has_contributor {
        return Err(format!(
            "channel `{channel}` mixes `default` and `contributor` listeners"
        ));
    }

    let mode = if has_publish {
        ChannelMode::Publish
    } else if has_contributor {
        ChannelMode::Gather
    } else {
        ChannelMode::Call
    };

    let roles: &[ListenRole] = match mode {
        ChannelMode::Call => &[
            ListenRole::Aspect,
            ListenRole::Override,
            ListenRole::Default,
        ],
        ChannelMode::Gather => &[
            ListenRole::Aspect,
            ListenRole::Override,
            ListenRole::Contributor,
        ],
        ChannelMode::Publish => &[ListenRole::Projector, ListenRole::Observer],
    };

    let mut ordered = Vec::with_capacity(subscribers.len());
    let mut warnings = Vec::new();
    for &role in roles {
        let bucket: Vec<&(ModuleKey, ListenSpec)> = subscribers
            .iter()
            .filter(|(_, spec)| spec.role == role)
            .collect();
        if bucket.is_empty() {
            continue;
        }
        let user_list = user_roles
            .and_then(|map| map.get(role.as_str()))
            .map(Vec::as_slice);
        if role == ListenRole::Override && bucket.len() >= 2 && user_list.is_none() {
            let names: Vec<String> = bucket.iter().map(|(k, _)| k.to_string()).collect();
            warnings.push(format!(
                "multiple overrides on `{channel}` ({}); order resolved deterministically unless pinned with `ride bus order`",
                names.join(", ")
            ));
        }
        let sorted = sort_role_bucket(channel, role, &bucket, user_list, provides_by_iface)?;
        for item in sorted {
            ordered.push(ResolvedSubscriber {
                key: item.0.clone(),
                spec: item.1.clone(),
            });
        }
    }

    Ok(ResolvedChannel {
        mode,
        has_default,
        ordered,
        warnings,
    })
}

fn expand_ordering_targets(
    raw: &str,
    provides_by_iface: &HashMap<String, Vec<ModuleKey>>,
) -> Vec<ModuleKey> {
    if let Some(iface) = parse_interface_target(raw) {
        return provides_by_iface.get(iface).cloned().unwrap_or_default();
    }
    vec![ModuleKey::new(raw.trim())]
}

fn sort_role_bucket<'a>(
    channel: &str,
    role: ListenRole,
    bucket: &[&'a (ModuleKey, ListenSpec)],
    user_order: Option<&[String]>,
    provides_by_iface: &HashMap<String, Vec<ModuleKey>>,
) -> Result<Vec<&'a (ModuleKey, ListenSpec)>, String> {
    let n = bucket.len();
    if n <= 1 {
        return Ok(bucket.to_vec());
    }

    let mut key_to_idx = HashMap::with_capacity(n);
    for (idx, (key, _)) in bucket.iter().enumerate() {
        key_to_idx.insert(key.clone(), idx);
    }

    // Track user-enforced relative positions (present_user order).
    let mut user_pos: Vec<Option<usize>> = vec![None; n];
    let mut present_user: Vec<usize> = Vec::new();
    if let Some(order) = user_order {
        for raw in order {
            let key = ModuleKey::new(raw.trim());
            if let Some(&idx) = key_to_idx.get(&key)
                && user_pos[idx].is_none()
            {
                user_pos[idx] = Some(present_user.len());
                present_user.push(idx);
            }
        }
    }

    let mut edges: HashSet<(usize, usize)> = HashSet::new();
    for pair in present_user.windows(2) {
        edges.insert((pair[0], pair[1]));
    }

    let user_conflicts = |src: usize, dst: usize| -> bool {
        matches!((user_pos[src], user_pos[dst]), (Some(ps), Some(pd)) if ps > pd)
    };

    for (idx_a, (_, spec_a)) in bucket.iter().enumerate() {
        for target in &spec_a.before {
            for key_b in expand_ordering_targets(target, provides_by_iface) {
                if let Some(&idx_b) = key_to_idx.get(&key_b)
                    && idx_a != idx_b
                    && !user_conflicts(idx_a, idx_b)
                {
                    edges.insert((idx_a, idx_b));
                }
            }
        }
        for target in &spec_a.after {
            for key_b in expand_ordering_targets(target, provides_by_iface) {
                if let Some(&idx_b) = key_to_idx.get(&key_b)
                    && idx_a != idx_b
                    && !user_conflicts(idx_b, idx_a)
                {
                    edges.insert((idx_b, idx_a));
                }
            }
        }
    }

    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_degree = vec![0usize; n];
    for (u, v) in edges {
        adj[u].push(v);
        in_degree[v] += 1;
    }

    // Priority queue keyed by (priority, id, index).
    let mut heap: BinaryHeap<Reverse<(i32, String, usize)>> = BinaryHeap::new();
    for idx in 0..n {
        if in_degree[idx] == 0 {
            let (key, spec) = bucket[idx];
            heap.push(Reverse((spec.priority, key.0.clone(), idx)));
        }
    }

    let mut out = Vec::with_capacity(n);
    while let Some(Reverse((_, _, u))) = heap.pop() {
        out.push(bucket[u]);
        for &v in &adj[u] {
            in_degree[v] -= 1;
            if in_degree[v] == 0 {
                let (key, spec) = bucket[v];
                heap.push(Reverse((spec.priority, key.0.clone(), v)));
            }
        }
    }

    if out.len() < n {
        let mut stuck: Vec<String> = (0..n)
            .filter(|&i| in_degree[i] > 0)
            .map(|i| bucket[i].0.to_string())
            .collect();
        stuck.sort();
        return Err(format!(
            "ordering cycle detected on channel `{channel}` ({role}): {}",
            stuck.join(" <-> "),
            role = role.as_str()
        ));
    }

    Ok(out)
}

pub(crate) fn build_provides_index(
    modules: &[(ModuleKey, ModuleManifest)],
) -> HashMap<String, Vec<ModuleKey>> {
    let mut index: HashMap<String, Vec<ModuleKey>> = HashMap::new();
    for (key, manifest) in modules {
        for provided in manifest.provided_interfaces() {
            index
                .entry(provided.interface)
                .or_default()
                .push(key.clone());
        }
    }
    index
}

/// Validates all channel routes affected by the given `(ModuleKey, ModuleManifest)` set.
pub(crate) fn validate_table_routes(
    modules: &[(ModuleKey, ModuleManifest)],
    user_orders: &BusOrderConfig,
) -> Result<HashMap<String, ResolvedChannel>, String> {
    let provides_by_iface = build_provides_index(modules);
    let mut by_channel: BTreeMap<String, Vec<(ModuleKey, ListenSpec)>> = BTreeMap::new();
    for (key, manifest) in modules {
        for spec in &manifest.listens {
            by_channel
                .entry(spec.channel.clone())
                .or_default()
                .push((key.clone(), spec.clone()));
        }
    }
    let mut resolved = HashMap::with_capacity(by_channel.len());
    for (channel, subs) in by_channel {
        let user_roles = user_orders.channels.get(&channel);
        let route = resolve_channel_route(&channel, &subs, user_roles, &provides_by_iface)?;
        resolved.insert(channel, route);
    }
    Ok(resolved)
}

pub(crate) struct BootPlan {
    /// Layers of modules ready to start in topological order (parallel within each layer).
    pub(crate) layers: Vec<Vec<ModuleKey>>,
    /// Modules whose `requires` cannot be satisfied by the mounted set (stay waiting).
    pub(crate) waiting: Vec<WaitingModule>,
}

/// Computes startup layers for mounted modules based on declared `requires` channels.
pub(crate) fn resolve_boot_layers(
    modules: &[(ModuleKey, &ModuleManifest)],
) -> Result<BootPlan, String> {
    let n = modules.len();
    let mut providers: HashMap<&str, Vec<usize>> = HashMap::new();
    for (idx, (_, manifest)) in modules.iter().enumerate() {
        for spec in &manifest.listens {
            if matches!(spec.role, ListenRole::Default | ListenRole::Override) {
                providers
                    .entry(spec.channel.as_str())
                    .or_default()
                    .push(idx);
            }
        }
    }

    let mut runnable = vec![true; n];
    let mut missing_for: Vec<Vec<String>> = vec![Vec::new(); n];
    for (idx, (_, manifest)) in modules.iter().enumerate() {
        for req in &manifest.requires {
            let has_other_provider = providers
                .get(req.as_str())
                .is_some_and(|list| list.iter().any(|&p| p != idx));
            if !has_other_provider {
                runnable[idx] = false;
                missing_for[idx].push(req.clone());
            }
        }
    }
    loop {
        let mut changed = false;
        for (idx, (_, manifest)) in modules.iter().enumerate() {
            if !runnable[idx] {
                continue;
            }
            for req in &manifest.requires {
                let any_runnable_provider = providers
                    .get(req.as_str())
                    .is_some_and(|list| list.iter().any(|&p| p != idx && runnable[p]));
                if !any_runnable_provider {
                    runnable[idx] = false;
                    missing_for[idx].push(req.clone());
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    let mut waiting = Vec::new();
    for (idx, (key, _)) in modules.iter().enumerate() {
        if !runnable[idx] {
            missing_for[idx].sort();
            missing_for[idx].dedup();
            waiting.push(WaitingModule {
                id: key.0.clone(),
                missing_requires: missing_for[idx].clone(),
            });
        }
    }

    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_degree = vec![0usize; n];
    let mut edges: HashSet<(usize, usize)> = HashSet::new();
    for (idx, (_, manifest)) in modules.iter().enumerate() {
        if !runnable[idx] {
            continue;
        }
        for req in &manifest.requires {
            if let Some(list) = providers.get(req.as_str()) {
                for &p in list {
                    if p != idx && runnable[p] && edges.insert((p, idx)) {
                        adj[p].push(idx);
                        in_degree[idx] += 1;
                    }
                }
            }
        }
    }

    let mut current: Vec<usize> = (0..n)
        .filter(|&i| runnable[i] && in_degree[i] == 0)
        .collect();
    current.sort_by(|&a, &b| modules[a].0.cmp(&modules[b].0));

    let runnable_total = runnable.iter().filter(|&&r| r).count();
    let mut started = 0usize;
    let mut layers = Vec::new();

    while !current.is_empty() {
        let layer_keys: Vec<ModuleKey> = current.iter().map(|&i| modules[i].0.clone()).collect();
        started += current.len();
        layers.push(layer_keys);

        let mut next = Vec::new();
        for u in current {
            for &v in &adj[u] {
                in_degree[v] -= 1;
                if in_degree[v] == 0 {
                    next.push(v);
                }
            }
        }
        next.sort_by(|&a, &b| modules[a].0.cmp(&modules[b].0));
        current = next;
    }

    if started < runnable_total {
        let mut stuck: Vec<String> = (0..n)
            .filter(|&i| runnable[i] && in_degree[i] > 0)
            .map(|i| modules[i].0.to_string())
            .collect();
        stuck.sort();
        return Err(format!(
            "startup `requires` cycle detected across modules: {}",
            stuck.join(" <-> ")
        ));
    }

    Ok(BootPlan { layers, waiting })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(id: &str, spec: ListenSpec) -> (ModuleKey, ListenSpec) {
        (ModuleKey::new(id), spec)
    }

    #[test]
    fn kahn_routing_partitions_stages_and_respects_constraints() {
        let subs = vec![
            sub(
                "ghcr.io/sheason2019/ride-std-dispatch",
                ListenSpec::new(
                    "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute",
                    ListenRole::Default,
                ),
            ),
            sub(
                "ghcr.io/acme/redact",
                ListenSpec::new(
                    "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute",
                    ListenRole::Aspect,
                )
                .with_after("ghcr.io/sheason2019/ride-std-ext-time"),
            ),
            sub(
                "ghcr.io/sheason2019/ride-std-ext-time",
                ListenSpec::new(
                    "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute",
                    ListenRole::Aspect,
                )
                .with_priority(10),
            ),
            sub(
                "ghcr.io/acme/audit",
                ListenSpec::new(
                    "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute",
                    ListenRole::Aspect,
                )
                .with_priority(-100),
            ),
            sub(
                "ghcr.io/my/safe-bash",
                ListenSpec::new(
                    "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute",
                    ListenRole::Override,
                ),
            ),
        ];

        let route = resolve_channel_route(
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute",
            &subs,
            None,
            &HashMap::new(),
        )
        .expect("valid topology");
        assert_eq!(route.mode, ChannelMode::Call);
        let names: Vec<String> = route.ordered.iter().map(|s| s.key.to_string()).collect();
        assert_eq!(
            names,
            vec![
                "ghcr.io/acme/audit",
                "ghcr.io/sheason2019/ride-std-ext-time",
                "ghcr.io/acme/redact",
                "ghcr.io/my/safe-bash",
                "ghcr.io/sheason2019/ride-std-dispatch",
            ]
        );
    }

    #[test]
    fn interface_targets_in_before_and_after_resolve_to_provider_modules() {
        let persist_clean = (
            ModuleKey::new("ghcr.io/community/fast-sqlite-persist"),
            ModuleManifest::new("ghcr.io/community/fast-sqlite-persist")
                .with_provides("ghcr.io/sheason2019/ride-api/persist@0.1.0")
                .with_listen_spec(
                    ListenSpec::new(
                        "ghcr.io/sheason2019/ride-api/agent#event",
                        ListenRole::Projector,
                    )
                    .with_priority(50),
                ),
        );
        let workspace = (
            ModuleKey::new("ghcr.io/sheason2019/ride-std-workspace"),
            ModuleManifest::new("ghcr.io/sheason2019/ride-std-workspace").with_listen_spec(
                ListenSpec::new(
                    "ghcr.io/sheason2019/ride-api/agent#event",
                    ListenRole::Projector,
                )
                .with_priority(-100)
                .with_after("interface:ghcr.io/sheason2019/ride-api/persist"),
            ),
        );
        let resolved =
            validate_table_routes(&[workspace, persist_clean], &BusOrderConfig::default())
                .expect("interface target resolves");
        let steps: Vec<&str> = resolved["ghcr.io/sheason2019/ride-api/agent#event"]
            .ordered
            .iter()
            .map(|s| s.key.as_str())
            .collect();
        assert_eq!(
            steps,
            vec![
                "ghcr.io/community/fast-sqlite-persist",
                "ghcr.io/sheason2019/ride-std-workspace",
            ]
        );
    }

    #[test]
    fn user_order_overrides_author_constraints_and_prevents_cycle() {
        let subs = vec![
            sub(
                "ghcr.io/acme/audit",
                ListenSpec::new(
                    "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute",
                    ListenRole::Aspect,
                )
                .with_before("ghcr.io/acme/redact"),
            ),
            sub(
                "ghcr.io/acme/redact",
                ListenSpec::new(
                    "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute",
                    ListenRole::Aspect,
                )
                .with_priority(50),
            ),
        ];
        let mut user = BTreeMap::new();
        user.insert(
            "aspect".to_string(),
            vec![
                "ghcr.io/acme/redact".to_string(),
                "ghcr.io/acme/audit".to_string(),
            ],
        );
        let route = resolve_channel_route(
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute",
            &subs,
            Some(&user),
            &HashMap::new(),
        )
        .expect("user override breaks conflicting author edge");
        let names: Vec<String> = route.ordered.iter().map(|s| s.key.to_string()).collect();
        assert_eq!(names, vec!["ghcr.io/acme/redact", "ghcr.io/acme/audit"]);
    }

    #[test]
    fn detects_cycles_and_mode_conflicts() {
        let cyc = vec![
            sub(
                "local/m1",
                ListenSpec::new("local/test#ch", ListenRole::Aspect).with_before("local/m2"),
            ),
            sub(
                "local/m2",
                ListenSpec::new("local/test#ch", ListenRole::Aspect).with_before("local/m1"),
            ),
        ];
        let err = resolve_channel_route("local/test#ch", &cyc, None, &HashMap::new()).unwrap_err();
        assert!(err.contains("cycle"), "{err}");

        let mix = vec![
            sub(
                "local/m1",
                ListenSpec::new("local/test#ch", ListenRole::Projector),
            ),
            sub(
                "local/m2",
                ListenSpec::new("local/test#ch", ListenRole::Default),
            ),
        ];
        let err = resolve_channel_route("local/test#ch", &mix, None, &HashMap::new()).unwrap_err();
        assert!(err.contains("mixes publish"), "{err}");

        let mix2 = vec![
            sub(
                "local/m1",
                ListenSpec::new("local/test#ch", ListenRole::Default),
            ),
            sub(
                "local/m2",
                ListenSpec::new("local/test#ch", ListenRole::Contributor),
            ),
        ];
        let err = resolve_channel_route("local/test#ch", &mix2, None, &HashMap::new()).unwrap_err();
        assert!(err.contains("mixes `default` and `contributor`"), "{err}");
    }

    #[test]
    fn boot_dag_layers_and_waiting_modules_work() {
        let storage =
            ModuleManifest::new("local/storage").with_listen("#storage", ListenRole::Default);
        let worker = ModuleManifest::new("local/worker")
            .with_require("local/storage#storage")
            .with_listen("#worker", ListenRole::Default);
        let observer =
            ModuleManifest::new("local/ext-consumer").with_require("local/worker#worker");
        let missing = ModuleManifest::new("local/orphan").with_require("local/missing#svc");

        let mods = vec![
            (ModuleKey::new("local/ext-consumer"), &observer),
            (ModuleKey::new("local/orphan"), &missing),
            (ModuleKey::new("local/worker"), &worker),
            (ModuleKey::new("local/storage"), &storage),
        ];
        let plan = resolve_boot_layers(&mods).expect("acyclic dag");
        assert_eq!(plan.layers.len(), 3);
        assert_eq!(plan.layers[0], vec![ModuleKey::new("local/storage")]);
        assert_eq!(plan.layers[1], vec![ModuleKey::new("local/worker")]);
        assert_eq!(plan.layers[2], vec![ModuleKey::new("local/ext-consumer")]);
        assert_eq!(plan.waiting.len(), 1);
        assert_eq!(plan.waiting[0].id, "local/orphan");
    }
}
