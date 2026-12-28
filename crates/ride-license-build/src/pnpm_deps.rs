//! Pure-Rust `pnpm-lock.yaml` + `node_modules/.pnpm` license closure walker.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::{
    DeclaredEntry, detect_license_from_file, insert_entry, normalize_spdx_license,
    strip_angle_email, valid_http_url,
};

const UI_DIR: &str = "crates/ride-tauri/ui";

struct PnpmLock {
    importers: BTreeMap<String, BTreeMap<String, String>>,
    snapshots: BTreeMap<String, Vec<String>>,
}

pub(crate) fn collect_importer_closure(
    workspace_root: &Path,
    importer_key: &str,
    out: &mut BTreeMap<(String, String, &'static str), DeclaredEntry>,
    watch: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    let lock = load_pnpm_lock(workspace_root, watch)?;
    let mut seen_importers = BTreeSet::new();
    let mut start_snapshots = Vec::new();
    gather_importer(
        workspace_root,
        &lock,
        importer_key,
        &mut seen_importers,
        &mut start_snapshots,
    )?;
    walk_snapshots(workspace_root, &lock, start_snapshots, out)
}

pub(crate) fn collect_std_ui_entry_closure(
    workspace_root: &Path,
    entry_rel: &str,
    out: &mut BTreeMap<(String, String, &'static str), DeclaredEntry>,
    watch: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    let lock = load_pnpm_lock(workspace_root, watch)?;
    let pkgs_dir = workspace_root.join(UI_DIR).join("packages");
    let ws_map: BTreeMap<&str, PathBuf> = BTreeMap::from([
        ("@ride/sdk", pkgs_dir.join("sdk/src/index.ts")),
        ("@ride/ui", pkgs_dir.join("ui/src/index.ts")),
        ("@ride/ui/styles.css", pkgs_dir.join("ui/src/styles/ui.css")),
        ("@ride/tokens", pkgs_dir.join("tokens/src/index.ts")),
        (
            "@ride/tokens/theme.css",
            pkgs_dir.join("tokens/src/theme.css"),
        ),
        (
            "@ride/tokens/tailwind.css",
            pkgs_dir.join("tokens/src/tailwind.css"),
        ),
        (
            "@ride/tokens/tokens.css",
            pkgs_dir.join("tokens/src/tokens.css"),
        ),
        (
            "@ride/tokens/glass.css",
            pkgs_dir.join("tokens/src/glass.css"),
        ),
        (
            "@ride/tokens/glass-utilities.css",
            pkgs_dir.join("tokens/src/glass-utilities.css"),
        ),
        (
            "@ride/tokens/motion.css",
            pkgs_dir.join("tokens/src/motion.css"),
        ),
    ]);

    let mut visited = BTreeSet::new();
    let mut used_pkgs = BTreeSet::new();
    let mut queue = VecDeque::from([workspace_root.join(entry_rel)]);

    while let Some(file) = queue.pop_front() {
        if !visited.insert(file.clone()) || !file.is_file() {
            continue;
        }
        watch.insert(file.clone());
        let Ok(raw) = fs::read_to_string(&file) else {
            continue;
        };
        let clean = strip_comments(&raw);
        let is_css = file.extension().and_then(|e| e.to_str()) == Some("css");
        let specs = if is_css {
            extract_css_imports(&clean)
        } else {
            extract_js_imports(&clean)
        };
        for spec in specs {
            if spec.starts_with("node:") || spec.starts_with("virtual:") {
                continue;
            }
            if spec.starts_with('.') {
                if let Some(hit) = resolve_relative_source(&file, &spec) {
                    queue.push_back(hit);
                }
            } else if let Some(mapped) = ws_map.get(spec.as_str()) {
                queue.push_back(mapped.clone());
            } else if !spec.starts_with("@ride/") {
                used_pkgs.insert(split_pkg_name(&spec));
            }
        }
    }

    let lookup = [
        "../../ride-std/ui",
        "packages/ui",
        "packages/sdk",
        "packages/tokens",
    ];
    let mut starts = Vec::new();
    for pkg_name in used_pkgs {
        let mut found = None;
        for imp_key in lookup {
            if let Some(ver) = lock.importers.get(imp_key).and_then(|m| m.get(&pkg_name))
                && !ver.starts_with("link:")
            {
                found = Some(normalize_snap_target(&pkg_name, ver));
                break;
            }
        }
        match found {
            Some(snap) => starts.push(snap),
            None => {
                return Err(format!(
                    "UI entry `{entry_rel}` imports `{pkg_name}` missing from pnpm-lock.yaml runtime dependencies"
                ));
            }
        }
    }
    walk_snapshots(workspace_root, &lock, starts, out)
}

fn load_pnpm_lock(
    workspace_root: &Path,
    watch: &mut BTreeSet<PathBuf>,
) -> Result<PnpmLock, String> {
    let lock_path = workspace_root.join(UI_DIR).join("pnpm-lock.yaml");
    watch.insert(lock_path.clone());
    let text =
        fs::read_to_string(&lock_path).map_err(|e| format!("read {}: {e}", lock_path.display()))?;
    Ok(parse_pnpm_lock(&text))
}

fn gather_importer(
    workspace_root: &Path,
    lock: &PnpmLock,
    importer_key: &str,
    seen: &mut BTreeSet<String>,
    starts: &mut Vec<String>,
) -> Result<(), String> {
    if !seen.insert(importer_key.to_string()) {
        return Ok(());
    }
    let deps = lock
        .importers
        .get(importer_key)
        .ok_or_else(|| format!("pnpm-lock.yaml missing importer `{importer_key}`"))?;
    let ui_root = workspace_root.join(UI_DIR);
    for (dep_name, dep_ver) in deps {
        if let Some(rel) = dep_ver.strip_prefix("link:") {
            let next_abs = normalize_path(&ui_root.join(importer_key).join(rel));
            let next_imp = next_abs
                .strip_prefix(&ui_root)
                .map_err(|_| format!("link dep `{rel}` escapes {UI_DIR}"))?
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            gather_importer(workspace_root, lock, &next_imp, seen, starts)?;
        } else {
            starts.push(normalize_snap_target(dep_name, dep_ver));
        }
    }
    Ok(())
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn normalize_snap_target(dep_name: &str, dep_ver: &str) -> String {
    if dep_ver.starts_with(&format!("{dep_name}@")) {
        dep_ver.to_string()
    } else {
        format!("{dep_name}@{dep_ver}")
    }
}

fn walk_snapshots(
    workspace_root: &Path,
    lock: &PnpmLock,
    starts: Vec<String>,
    out: &mut BTreeMap<(String, String, &'static str), DeclaredEntry>,
) -> Result<(), String> {
    let pnpm_store = workspace_root.join(UI_DIR).join("node_modules/.pnpm");
    if !pnpm_store.is_dir() {
        return Err(format!(
            "missing {}; run `pnpm --dir {UI_DIR} install --frozen-lockfile`",
            pnpm_store.display()
        ));
    }
    let mut visited = BTreeSet::new();
    let mut queue: VecDeque<String> = starts.into_iter().collect();
    while let Some(snap_key) = queue.pop_front() {
        if !visited.insert(snap_key.clone()) {
            continue;
        }
        let Some(children) = lock.snapshots.get(&snap_key) else {
            continue;
        };
        let entry = read_npm_license(&pnpm_store, &snap_key)?;
        insert_entry(out, entry);
        for child in children {
            if !visited.contains(child) {
                queue.push_back(child.clone());
            }
        }
    }
    Ok(())
}

fn split_snapshot_key(snap_key: &str) -> (&str, &str) {
    let base = snap_key.split('(').next().unwrap_or(snap_key);
    match base.rfind('@') {
        Some(idx) if idx > 0 => (&base[..idx], &base[idx + 1..]),
        _ => (base, ""),
    }
}

fn resolve_pnpm_pkg_dir(pnpm_store: &Path, snap_key: &str) -> Option<PathBuf> {
    let (name, version) = split_snapshot_key(snap_key);
    let exact_dir = snap_key.replace(['/', ':'], "+");
    let exact = pnpm_store.join(exact_dir).join("node_modules").join(name);
    if exact.join("package.json").is_file() {
        return Some(exact);
    }
    let prefix = format!("{}@{version}", name.replace('/', "+"));
    if let Ok(rd) = fs::read_dir(pnpm_store) {
        for ent in rd.flatten() {
            let fname = ent.file_name().to_string_lossy().into_owned();
            if fname == prefix
                || fname.starts_with(&format!("{prefix}_"))
                || fname.starts_with(&format!("{prefix}("))
            {
                let cand = ent.path().join("node_modules").join(name);
                if cand.join("package.json").is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn read_npm_license(pnpm_store: &Path, snap_key: &str) -> Result<DeclaredEntry, String> {
    let (name, version) = split_snapshot_key(snap_key);
    let pkg_dir = resolve_pnpm_pkg_dir(pnpm_store, snap_key)
        .ok_or_else(|| format!("pnpm package directory not found for snapshot `{snap_key}`"))?;
    let pkg_json = pkg_dir.join("package.json");
    let text =
        fs::read_to_string(&pkg_json).map_err(|e| format!("read {}: {e}", pkg_json.display()))?;
    let pkg: Value =
        serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", pkg_json.display()))?;

    let raw_license = if let Some(s) = pkg.get("license").and_then(Value::as_str) {
        s.to_string()
    } else if let Some(t) = pkg
        .get("license")
        .and_then(|l| l.get("type"))
        .and_then(Value::as_str)
    {
        t.to_string()
    } else if let Some(arr) = pkg.get("licenses").and_then(Value::as_array) {
        arr.iter()
            .filter_map(|item| {
                item.as_str()
                    .or_else(|| item.get("type").and_then(Value::as_str))
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" OR ")
    } else {
        detect_license_from_file(&pkg_dir, None)
    };
    let license = normalize_spdx_license(&raw_license);
    if license.is_empty() {
        return Err(format!(
            "npm package {name}@{version} has no detectable SPDX license ({})",
            pkg_dir.display()
        ));
    }

    let repo_raw = pkg
        .get("repository")
        .and_then(|r| r.as_str().or_else(|| r.get("url").and_then(Value::as_str)));
    let authors = pkg
        .get("author")
        .or_else(|| pkg.get("authors"))
        .and_then(|v| {
            if let Some(s) = v.as_str() {
                let cleaned = strip_angle_email(s);
                (!cleaned.is_empty()).then_some(cleaned)
            } else if let Some(n) = v.get("name").and_then(Value::as_str) {
                let trimmed = n.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            } else {
                None
            }
        });

    Ok(DeclaredEntry {
        name: pkg
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(name)
            .to_string(),
        version: pkg
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or(version)
            .to_string(),
        license,
        ecosystem: "npm",
        repository: valid_http_url(repo_raw),
        authors,
    })
}

fn unquote_yaml(raw: &str) -> &str {
    let s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('\'') && s.ends_with('\'')) || (s.starts_with('"') && s.ends_with('"')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn parse_pnpm_lock(text: &str) -> PnpmLock {
    let mut importers: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut snapshots: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut section = "";
    let mut cur_imp: Option<String> = None;
    let mut cur_field = "";
    let mut cur_dep: Option<String> = None;
    let mut cur_snap: Option<String> = None;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if line.as_bytes()[0].is_ascii_alphabetic() {
            section = if line.starts_with("importers:") {
                "importers"
            } else if line.starts_with("snapshots:") {
                "snapshots"
            } else {
                ""
            };
            cur_imp = None;
            cur_field = "";
            cur_dep = None;
            cur_snap = None;
            continue;
        }

        match section {
            "importers" => {
                if let Some(rest) = line.strip_prefix("  ")
                    && !rest.starts_with(' ')
                    && let Some(key) = rest.trim_end().strip_suffix(':')
                {
                    let name = unquote_yaml(key).to_string();
                    importers.entry(name.clone()).or_default();
                    cur_imp = Some(name);
                    cur_field = "";
                    cur_dep = None;
                } else if let Some(rest) = line.strip_prefix("    ")
                    && !rest.starts_with(' ')
                    && let Some(field) = rest.trim_end().strip_suffix(':')
                {
                    cur_field = if matches!(field, "dependencies" | "optionalDependencies") {
                        field
                    } else {
                        ""
                    };
                    cur_dep = None;
                } else if !cur_field.is_empty() {
                    if let Some(rest) = line.strip_prefix("      ")
                        && !rest.starts_with(' ')
                        && let Some(dep) = rest.trim_end().strip_suffix(':')
                    {
                        cur_dep = Some(unquote_yaml(dep).to_string());
                    } else if let Some(ver) =
                        line.strip_prefix("        version:").map(unquote_yaml)
                        && let (Some(imp), Some(dep)) = (&cur_imp, &cur_dep)
                    {
                        importers
                            .entry(imp.clone())
                            .or_default()
                            .insert(dep.clone(), ver.to_string());
                    }
                }
            }
            "snapshots" => {
                if let Some(rest) = line.strip_prefix("  ")
                    && !rest.starts_with(' ')
                    && let Some((key, _)) = rest.split_once(':')
                {
                    let name = unquote_yaml(key).to_string();
                    snapshots.entry(name.clone()).or_default();
                    cur_snap = Some(name);
                    cur_field = "";
                } else if let Some(rest) = line.strip_prefix("    ")
                    && !rest.starts_with(' ')
                    && let Some(field) = rest.trim_end().strip_suffix(':')
                {
                    cur_field = if matches!(field, "dependencies" | "optionalDependencies") {
                        field
                    } else {
                        ""
                    };
                } else if !cur_field.is_empty()
                    && let Some(rest) = line.strip_prefix("      ")
                    && !rest.starts_with(' ')
                    && let Some((dep, ver)) = rest.split_once(':')
                    && let Some(snap) = &cur_snap
                {
                    let target = normalize_snap_target(unquote_yaml(dep), unquote_yaml(ver));
                    snapshots.entry(snap.clone()).or_default().push(target);
                }
            }
            _ => {}
        }
    }

    PnpmLock {
        importers,
        snapshots,
    }
}

fn strip_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        let ch = src[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn extract_css_imports(clean: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = clean;
    while let Some(pos) = rest.find("@import") {
        let after = rest[pos + 7..].trim_start();
        if let Some((lit, next)) = read_quoted(after) {
            out.push(lit);
            rest = next;
        } else {
            rest = after;
        }
    }
    out
}

fn extract_js_imports(clean: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = clean.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        for kw in ["from", "import"] {
            let kb = kw.as_bytes();
            if bytes[i..].starts_with(kb) {
                let prev_ok = i == 0
                    || !(bytes[i - 1].is_ascii_alphanumeric()
                        || bytes[i - 1] == b'_'
                        || bytes[i - 1] == b'$');
                if !prev_ok {
                    continue;
                }
                let after = clean[i + kb.len()..].trim_start();
                let target = if kw == "import" && after.starts_with('(') {
                    after[1..].trim_start()
                } else {
                    after
                };
                if let Some((lit, _)) = read_quoted(target) {
                    out.push(lit);
                }
            }
        }
        let ch = clean[i..].chars().next().unwrap_or('\0');
        i += ch.len_utf8();
    }
    out
}

fn read_quoted(s: &str) -> Option<(String, &str)> {
    let quote = s.as_bytes().first().copied()?;
    if quote != b'\'' && quote != b'"' {
        return None;
    }
    let inner = &s[1..];
    let end = inner.find(quote as char)?;
    Some((inner[..end].to_string(), &inner[end + 1..]))
}

fn resolve_relative_source(from_file: &Path, spec: &str) -> Option<PathBuf> {
    let base = from_file.parent()?.join(spec);
    let candidates = [
        base.clone(),
        base.with_extension("ts"),
        base.with_extension("tsx"),
        base.with_extension("js"),
        base.with_extension("jsx"),
        base.with_extension("css"),
        base.join("index.ts"),
        base.join("index.tsx"),
    ];
    candidates.into_iter().find(|c| c.is_file())
}

fn split_pkg_name(spec: &str) -> String {
    if let Some(rest) = spec.strip_prefix('@') {
        let mut parts = rest.split('/');
        if let (Some(scope), Some(name)) = (parts.next(), parts.next()) {
            return format!("@{scope}/{name}");
        }
    }
    spec.split('/').next().unwrap_or(spec).to_string()
}
