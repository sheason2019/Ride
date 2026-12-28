//! Pure-Rust `Cargo.lock` + `Cargo.toml` runtime dependency closure walker.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use cfg_expr::expr::TargetMatcher;
use cfg_expr::targets::{Abi, Arch, Endian, Env, Family, Os, Vendor, get_builtin_target_by_triple};
use cfg_expr::{Expression, TargetPredicate};
use semver::{Version, VersionReq};
use toml::Value;

use crate::{
    DeclaredEntry, detect_license_from_file, format_authors, insert_entry, normalize_spdx_license,
    valid_http_url,
};

struct LockPackage {
    name: String,
    version: String,
    source: Option<String>,
    dependencies: Vec<String>,
}

struct DepSpec {
    pkg_name: String,
    version_req: Option<String>,
    optional: bool,
    default_features: bool,
    features: Vec<String>,
}

struct ManifestInfo {
    dir: PathBuf,
    license: Option<String>,
    license_file: Option<String>,
    repository: Option<String>,
    authors: Vec<String>,
    features: BTreeMap<String, Vec<String>>,
    deps: BTreeMap<String, DepSpec>,
}

struct TargetFallback {
    arch: String,
    os: String,
    env: String,
    vendor: String,
    families: Vec<String>,
    pointer_width: u8,
    endian: &'static str,
}

impl TargetFallback {
    fn from_triple(triple: &str) -> Self {
        let parts: Vec<&str> = triple.split('-').collect();
        let arch = parts.first().copied().unwrap_or("").to_string();
        let (vendor, os, env, families, pointer_width) =
            if triple == "wasm32-wasip3" || (arch == "wasm32" && triple.contains("wasi")) {
                let env = if triple.ends_with("wasip3") {
                    "p3"
                } else if triple.ends_with("wasip2") {
                    "p2"
                } else if triple.ends_with("wasip1") {
                    "p1"
                } else {
                    ""
                };
                ("unknown", "wasi", env, vec!["wasm".to_string()], 32)
            } else if arch == "wasm32" {
                ("unknown", "unknown", "", vec!["wasm".to_string()], 32)
            } else if triple.contains("windows") {
                let env = if triple.contains("gnu") {
                    "gnu"
                } else {
                    "msvc"
                };
                let pw = if arch == "x86_64" || arch == "aarch64" {
                    64
                } else {
                    32
                };
                ("pc", "windows", env, vec!["windows".to_string()], pw)
            } else if triple.contains("apple-darwin") {
                ("apple", "macos", "", vec!["unix".to_string()], 64)
            } else if triple.contains("apple-ios") {
                let env = if triple.ends_with("-sim") { "sim" } else { "" };
                ("apple", "ios", env, vec!["unix".to_string()], 64)
            } else if triple.contains("android") {
                let pw = if arch == "aarch64" || arch == "x86_64" {
                    64
                } else {
                    32
                };
                ("linux", "android", "", vec!["unix".to_string()], pw)
            } else {
                let env = if triple.contains("musl") {
                    "musl"
                } else {
                    "gnu"
                };
                let pw = if arch == "x86_64" || arch == "aarch64" {
                    64
                } else {
                    32
                };
                ("unknown", "linux", env, vec!["unix".to_string()], pw)
            };
        Self {
            arch,
            os: os.to_string(),
            env: env.to_string(),
            vendor: vendor.to_string(),
            families,
            pointer_width,
            endian: "little",
        }
    }
}

impl TargetMatcher for TargetFallback {
    fn matches(&self, tp: &TargetPredicate) -> bool {
        match tp {
            TargetPredicate::Arch(Arch(a)) => a == &self.arch,
            TargetPredicate::Os(Os(o)) => o == &self.os,
            TargetPredicate::Env(Env(e)) => e == &self.env,
            TargetPredicate::Vendor(Vendor(v)) => v == &self.vendor,
            TargetPredicate::Family(Family(f)) => self.families.iter().any(|x| x == f),
            TargetPredicate::PointerWidth(pw) => *pw == self.pointer_width,
            TargetPredicate::Endian(Endian::little) => self.endian == "little",
            TargetPredicate::Endian(Endian::big) => self.endian == "big",
            TargetPredicate::Abi(Abi(a)) => a.is_empty(),
            TargetPredicate::HasAtomic(_) | TargetPredicate::Panic(_) => false,
        }
    }
}

fn target_spec_matches(spec: &str, triple: &str) -> bool {
    let trimmed = spec.trim();
    if trimmed == triple {
        return true;
    }
    let Some(cfg_inner) = trimmed
        .strip_prefix("cfg(")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return false;
    };
    let Ok(expr) = Expression::parse(cfg_inner) else {
        return false;
    };
    if let Some(info) = get_builtin_target_by_triple(triple) {
        return expr
            .eval(|pred| matches!(pred, cfg_expr::Predicate::Target(tp) if tp.matches(info)));
    }
    let fallback = TargetFallback::from_triple(triple);
    expr.eval(|pred| matches!(pred, cfg_expr::Predicate::Target(tp) if tp.matches(&fallback)))
}

pub(crate) fn collect_cargo_closure(
    workspace_root: &Path,
    target_triple: &str,
    root_names: &[&str],
    out: &mut BTreeMap<(String, String, &'static str), DeclaredEntry>,
    watch: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    let lock_path = workspace_root.join("Cargo.lock");
    let root_toml_path = workspace_root.join("Cargo.toml");
    watch.insert(lock_path.clone());
    watch.insert(root_toml_path.clone());

    let lock_text =
        fs::read_to_string(&lock_path).map_err(|e| format!("read {}: {e}", lock_path.display()))?;
    let lock_packages = parse_cargo_lock(&lock_text)?;

    let root_toml: Value = toml::from_str(
        &fs::read_to_string(&root_toml_path)
            .map_err(|e| format!("read {}: {e}", root_toml_path.display()))?,
    )
    .map_err(|e| format!("parse {}: {e}", root_toml_path.display()))?;
    let ws_deps = root_toml
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .and_then(Value::as_table)
        .cloned()
        .unwrap_or_default();

    let mut ws_manifest_paths = BTreeMap::new();
    if let Some(members) = root_toml
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(Value::as_array)
    {
        for m in members.iter().filter_map(Value::as_str) {
            let path = workspace_root.join(m).join("Cargo.toml");
            let text =
                fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
            let val: Value =
                toml::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
            if let Some(name) = val
                .get("package")
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
            {
                ws_manifest_paths.insert(name.to_string(), path);
            }
        }
    }

    let registry_roots = discover_registry_src_roots(workspace_root);
    let mut manifest_cache: BTreeMap<usize, ManifestInfo> = BTreeMap::new();
    let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (idx, pkg) in lock_packages.iter().enumerate() {
        by_name.entry(pkg.name.as_str()).or_default().push(idx);
    }

    let mut active_features: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
    let mut want_default: BTreeSet<usize> = BTreeSet::new();
    let mut seen_pkgs: BTreeSet<usize> = BTreeSet::new();
    let mut queue: VecDeque<usize> = VecDeque::new();

    for &root_name in root_names {
        let Some(indices) = by_name.get(root_name) else {
            return Err(format!(
                "workspace root crate `{root_name}` not found in Cargo.lock"
            ));
        };
        for &idx in indices {
            if lock_packages[idx].source.is_none() {
                want_default.insert(idx);
                active_features.entry(idx).or_default();
                seen_pkgs.insert(idx);
                queue.push_back(idx);
            }
        }
    }

    while let Some(idx) = queue.pop_front() {
        let pkg = &lock_packages[idx];
        let manifest = if let Some(cached) = manifest_cache.get(&idx) {
            cached
        } else {
            let path = if pkg.source.is_none() {
                let p = ws_manifest_paths
                    .get(&pkg.name)
                    .ok_or_else(|| format!("workspace manifest not found for `{}`", pkg.name))?
                    .clone();
                watch.insert(p.clone());
                p
            } else {
                locate_external_manifest(&registry_roots, &pkg.name, &pkg.version)?
            };
            let info = parse_manifest(&path, target_triple, &ws_deps)?;
            manifest_cache.entry(idx).or_insert(info)
        };

        if pkg.source.is_some() {
            let raw_license = manifest.license.clone().unwrap_or_else(|| {
                detect_license_from_file(&manifest.dir, manifest.license_file.as_deref())
            });
            let license = normalize_spdx_license(&raw_license);
            if license.is_empty() {
                return Err(format!(
                    "Cargo package {}@{} has no detectable SPDX license ({})",
                    pkg.name,
                    pkg.version,
                    manifest.dir.display()
                ));
            }
            insert_entry(
                out,
                DeclaredEntry {
                    name: pkg.name.clone(),
                    version: pkg.version.clone(),
                    license,
                    ecosystem: "cargo",
                    repository: valid_http_url(manifest.repository.as_deref()),
                    authors: format_authors(&manifest.authors),
                },
            );
        }

        let mut feats = active_features.get(&idx).cloned().unwrap_or_default();
        if want_default.contains(&idx) && manifest.features.contains_key("default") {
            feats.insert("default".to_string());
        }
        let (seen_feats, enabled_opt_deps, forwarded_dep_feats) =
            propagate_package_features(manifest, feats);
        active_features.insert(idx, seen_feats);

        for (dep_key, spec) in &manifest.deps {
            if spec.optional && !enabled_opt_deps.contains(dep_key) {
                continue;
            }
            let Some(dep_idx) = resolve_lock_dep(&lock_packages, &by_name, pkg, spec) else {
                continue;
            };
            let mut changed = false;
            if spec.default_features && want_default.insert(dep_idx) {
                changed = true;
            }
            let target_feats = active_features.entry(dep_idx).or_default();
            for f in &spec.features {
                if target_feats.insert(f.clone()) {
                    changed = true;
                }
            }
            if let Some(extra) = forwarded_dep_feats.get(dep_key) {
                for f in extra {
                    if target_feats.insert(f.clone()) {
                        changed = true;
                    }
                }
            }
            if changed || seen_pkgs.insert(dep_idx) {
                queue.push_back(dep_idx);
            }
        }
    }

    Ok(())
}

type FeatureClosure = (
    BTreeSet<String>,
    BTreeSet<String>,
    BTreeMap<String, BTreeSet<String>>,
);

fn propagate_package_features(
    manifest: &ManifestInfo,
    initial: BTreeSet<String>,
) -> FeatureClosure {
    let mut enabled_opt_deps: BTreeSet<String> = BTreeSet::new();
    let mut forwarded_dep_feats: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut feat_queue: VecDeque<String> = initial.iter().cloned().collect();
    let mut seen_feats: BTreeSet<String> = initial;
    while let Some(feat) = feat_queue.pop_front() {
        if manifest.deps.get(&feat).is_some_and(|d| d.optional) {
            enabled_opt_deps.insert(feat.clone());
        }
        let Some(items) = manifest.features.get(&feat) else {
            continue;
        };
        for item in items {
            if let Some(dep_name) = item.strip_prefix("dep:") {
                if manifest.deps.contains_key(dep_name) {
                    enabled_opt_deps.insert(dep_name.to_string());
                }
            } else if let Some((dep_raw, sub_feat)) = item.split_once('/') {
                let dep_name = dep_raw.strip_suffix('?').unwrap_or_else(|| {
                    if manifest.deps.contains_key(dep_raw) {
                        enabled_opt_deps.insert(dep_raw.to_string());
                    }
                    dep_raw
                });
                forwarded_dep_feats
                    .entry(dep_name.to_string())
                    .or_default()
                    .insert(sub_feat.to_string());
            } else if seen_feats.insert(item.clone()) {
                feat_queue.push_back(item.clone());
            }
        }
    }
    (seen_feats, enabled_opt_deps, forwarded_dep_feats)
}

fn resolve_lock_dep(
    all: &[LockPackage],
    by_name: &BTreeMap<&str, Vec<usize>>,
    owner: &LockPackage,
    spec: &DepSpec,
) -> Option<usize> {
    let mut candidates = Vec::new();
    for dep_ref in &owner.dependencies {
        let mut parts = dep_ref.split_whitespace();
        let name = parts.next()?;
        if name != spec.pkg_name {
            continue;
        }
        let ver = parts.next();
        if let Some(ver_str) = ver {
            if let Some(indices) = by_name.get(name) {
                for &idx in indices {
                    if all[idx].version == ver_str {
                        candidates.push(idx);
                    }
                }
            }
        } else if let Some(indices) = by_name.get(name) {
            candidates.extend(indices.iter().copied());
        }
    }
    if candidates.len() <= 1 {
        return candidates.into_iter().next();
    }
    if let Some(req_str) = spec.version_req.as_deref()
        && let Ok(req) = VersionReq::parse(req_str)
    {
        for &idx in &candidates {
            if let Ok(v) = Version::parse(&all[idx].version)
                && req.matches(&v)
            {
                return Some(idx);
            }
        }
    }
    candidates.into_iter().next()
}

fn parse_cargo_lock(text: &str) -> Result<Vec<LockPackage>, String> {
    let val: Value = toml::from_str(text).map_err(|e| format!("parse Cargo.lock: {e}"))?;
    let Some(arr) = val.get("package").and_then(Value::as_array) else {
        return Err("Cargo.lock missing [[package]] entries".to_string());
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(tbl) = item.as_table() else { continue };
        let name = tbl
            .get("name")
            .and_then(Value::as_str)
            .ok_or("Cargo.lock package missing name")?
            .to_string();
        let version = tbl
            .get("version")
            .and_then(Value::as_str)
            .ok_or("Cargo.lock package missing version")?
            .to_string();
        let source = tbl
            .get("source")
            .and_then(Value::as_str)
            .map(str::to_string);
        let dependencies = tbl
            .get("dependencies")
            .and_then(Value::as_array)
            .map(|deps| {
                deps.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        out.push(LockPackage {
            name,
            version,
            source,
            dependencies,
        });
    }
    Ok(out)
}

fn discover_registry_src_roots(workspace_root: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))
        .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".cargo")));
    if let Some(home) = cargo_home {
        let src_dir = home.join("registry").join("src");
        if let Ok(rd) = fs::read_dir(src_dir) {
            for ent in rd.flatten() {
                if ent.path().is_dir() {
                    roots.push(ent.path());
                }
            }
        }
    }
    roots.sort();
    let vendor = workspace_root.join("vendor");
    if vendor.is_dir() {
        roots.push(vendor);
    }
    roots
}

fn locate_external_manifest(
    registry_roots: &[PathBuf],
    name: &str,
    version: &str,
) -> Result<PathBuf, String> {
    let dir_name = format!("{name}-{version}");
    for root in registry_roots {
        let cand = root.join(&dir_name).join("Cargo.toml");
        if cand.is_file() {
            return Ok(cand);
        }
    }
    Err(format!(
        "registry crate `{dir_name}/Cargo.toml` not found under CARGO_HOME/registry/src or vendor/"
    ))
}

fn parse_manifest(
    path: &Path,
    target_triple: &str,
    ws_deps: &toml::map::Map<String, Value>,
) -> Result<ManifestInfo, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let val: Value = toml::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
    let pkg = val
        .get("package")
        .and_then(Value::as_table)
        .ok_or_else(|| format!("{} missing [package]", path.display()))?;

    let mut features = BTreeMap::new();
    if let Some(tbl) = val.get("features").and_then(Value::as_table) {
        for (k, v) in tbl {
            let list = v
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            features.insert(k.clone(), list);
        }
    }

    let mut deps = BTreeMap::new();
    if let Some(tbl) = val.get("dependencies").and_then(Value::as_table) {
        insert_deps(tbl, ws_deps, &mut deps);
    }
    if let Some(targets) = val.get("target").and_then(Value::as_table) {
        for (spec, tval) in targets {
            if target_spec_matches(spec, target_triple)
                && let Some(tbl) = tval.get("dependencies").and_then(Value::as_table)
            {
                insert_deps(tbl, ws_deps, &mut deps);
            }
        }
    }

    Ok(ManifestInfo {
        dir: path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf(),
        license: pkg
            .get("license")
            .and_then(Value::as_str)
            .map(str::to_string),
        license_file: pkg
            .get("license-file")
            .and_then(Value::as_str)
            .map(str::to_string),
        repository: pkg
            .get("repository")
            .and_then(Value::as_str)
            .map(str::to_string),
        authors: pkg
            .get("authors")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        features,
        deps,
    })
}

fn insert_deps(
    tbl: &toml::map::Map<String, Value>,
    ws_deps: &toml::map::Map<String, Value>,
    out: &mut BTreeMap<String, DepSpec>,
) {
    for (key, raw) in tbl {
        let spec = match raw {
            Value::String(ver) => DepSpec {
                pkg_name: key.clone(),
                version_req: Some(ver.clone()),
                optional: false,
                default_features: true,
                features: Vec::new(),
            },
            Value::Table(t) => {
                let ws_entry = if t.get("workspace").and_then(Value::as_bool) == Some(true) {
                    ws_deps.get(key)
                } else {
                    None
                };
                let pkg_name = t
                    .get("package")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        ws_entry
                            .and_then(|w| w.get("package"))
                            .and_then(Value::as_str)
                    })
                    .unwrap_or(key)
                    .to_string();
                let version_req = t
                    .get("version")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        ws_entry.and_then(|w| match w {
                            Value::String(s) => Some(s.as_str()),
                            Value::Table(wt) => wt.get("version").and_then(Value::as_str),
                            _ => None,
                        })
                    })
                    .map(str::to_string);
                let optional = t.get("optional").and_then(Value::as_bool).unwrap_or(false);
                let ws_default = ws_entry
                    .and_then(Value::as_table)
                    .and_then(|wt| wt.get("default-features"))
                    .and_then(Value::as_bool);
                let default_features = t
                    .get("default-features")
                    .and_then(Value::as_bool)
                    .or(ws_default)
                    .unwrap_or(true);
                let mut features: Vec<String> = ws_entry
                    .and_then(Value::as_table)
                    .and_then(|wt| wt.get("features"))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(arr) = t.get("features").and_then(Value::as_array) {
                    for f in arr.iter().filter_map(Value::as_str) {
                        if !features.iter().any(|x| x == f) {
                            features.push(f.to_string());
                        }
                    }
                }
                DepSpec {
                    pkg_name,
                    version_req,
                    optional,
                    default_features,
                    features,
                }
            }
            _ => continue,
        };
        out.insert(key.clone(), spec);
    }
}
