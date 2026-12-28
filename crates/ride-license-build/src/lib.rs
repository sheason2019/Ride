//! Offline build-time dependency license collector producing compact JSON
//! matching `kernel/ext/licenses` (`{"dependencies":[...]}`).
//!
//! Reads `Cargo.lock`, workspace/registry `Cargo.toml` files, and
//! `pnpm-lock.yaml` / `node_modules/.pnpm` directly from disk without spawning
//! `cargo metadata` or `node`, avoiding Cargo package-cache lock contention
//! during parallel builds.

mod cargo_deps;
mod pnpm_deps;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

const APP_LICENSE: &str = "MIT OR Apache-2.0";

/// Frontend dependency root included alongside a crate's Cargo runtime closure.
#[derive(Debug, Clone, Copy)]
pub enum FrontendDeps<'a> {
    None,
    /// Workspace importer key inside `crates/ride-tauri/ui/pnpm-lock.yaml` (e.g. `"apps/shell"`).
    PnpmImporter(&'a str),
    /// Repo-relative entry file whose static import graph determines npm deps.
    StdUiEntry(&'a str),
}

/// One normalized third-party dependency attribution emitted into `$OUT_DIR/licenses.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeclaredEntry {
    pub name: String,
    pub version: String,
    pub license: String,
    pub ecosystem: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authors: Option<String>,
}

#[derive(Serialize)]
struct LicensesPayload {
    dependencies: Vec<DeclaredEntry>,
}

/// Collects the sorted, deduplicated runtime dependency inventory and the set
/// of input files to pass to `cargo:rerun-if-changed`.
pub fn collect_inventory(
    workspace_root: &Path,
    target_triple: &str,
    cargo_roots: &[&str],
    frontend: FrontendDeps<'_>,
) -> Result<(Vec<DeclaredEntry>, Vec<PathBuf>), String> {
    let mut deps: BTreeMap<(String, String, &'static str), DeclaredEntry> = BTreeMap::new();
    let mut watch: BTreeSet<PathBuf> = BTreeSet::new();

    cargo_deps::collect_cargo_closure(
        workspace_root,
        target_triple,
        cargo_roots,
        &mut deps,
        &mut watch,
    )?;

    match frontend {
        FrontendDeps::None => {}
        FrontendDeps::PnpmImporter(importer) => {
            pnpm_deps::collect_importer_closure(workspace_root, importer, &mut deps, &mut watch)?;
        }
        FrontendDeps::StdUiEntry(entry) => {
            pnpm_deps::collect_std_ui_entry_closure(workspace_root, entry, &mut deps, &mut watch)?;
        }
    }

    let mut list: Vec<DeclaredEntry> = deps.into_values().collect();
    list.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.version.cmp(&b.version))
            .then_with(|| a.ecosystem.cmp(b.ecosystem))
    });
    Ok((list, watch.into_iter().collect()))
}

/// Build-script entry point: writes compact `licenses.json` into `$OUT_DIR`
/// and prints `cargo:rerun-if-changed` directives for all inspected inputs.
pub fn emit_for_build_script(cargo_roots: &[&str], frontend: FrontendDeps<'_>) {
    let manifest_dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"),
    );
    let workspace_root = find_workspace_root(&manifest_dir).unwrap_or_else(|| {
        panic!(
            "ride-license-build: could not find workspace root (Cargo.lock) above {}",
            manifest_dir.display()
        )
    });
    let target = std::env::var("TARGET").expect("TARGET must be set");
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR must be set"));

    let (dependencies, watch_paths) =
        collect_inventory(&workspace_root, &target, cargo_roots, frontend).unwrap_or_else(|err| {
            panic!("ride-license-build failed for {cargo_roots:?} ({target}): {err}")
        });

    for path in watch_paths {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    let json =
        serde_json::to_vec(&LicensesPayload { dependencies }).expect("serialize LicensesPayload");
    let out_path = out_dir.join("licenses.json");
    fs::write(&out_path, json).unwrap_or_else(|err| {
        panic!(
            "ride-license-build failed to write {}: {err}",
            out_path.display()
        )
    });
}

fn find_workspace_root(start: &Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        if dir.join("Cargo.lock").is_file() {
            return Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

pub(crate) fn insert_entry(
    out: &mut BTreeMap<(String, String, &'static str), DeclaredEntry>,
    entry: DeclaredEntry,
) {
    let key = (entry.name.clone(), entry.version.clone(), entry.ecosystem);
    out.entry(key).or_insert(entry);
}

pub(crate) fn normalize_spdx_license(raw: &str) -> String {
    let words = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.is_empty() {
        return String::new();
    }
    let expr = if !words.contains(['(', ')']) && words.contains('/') {
        words
            .split('/')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" OR ")
    } else {
        words
    };
    if expr.contains(['(', ')']) || expr.contains(" WITH ") {
        return expr;
    }
    let op = match (expr.contains(" OR "), expr.contains(" AND ")) {
        (true, false) => " OR ",
        (false, true) => " AND ",
        _ => return expr,
    };
    let mut terms: Vec<&str> = expr
        .split(op)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    terms.sort_unstable();
    terms.dedup();
    if op == " OR " && terms.as_slice() == ["Apache-2.0", "MIT"] {
        return APP_LICENSE.to_string();
    }
    terms.join(op)
}

pub(crate) fn valid_http_url(raw: Option<&str>) -> Option<String> {
    let mut url = raw?.trim().to_string();
    if url.is_empty() {
        return None;
    }
    if let Some(rest) = url.strip_prefix("git+") {
        url = rest.to_string();
    }
    if let Some(rest) = url.strip_prefix("git://github.com/") {
        url = format!("https://github.com/{rest}");
    } else if let Some(rest) = url.strip_prefix("ssh://git@github.com/") {
        url = format!("https://github.com/{rest}");
    } else if let Some(rest) = url.strip_prefix("github:") {
        url = format!("https://github.com/{rest}");
    } else if is_github_shorthand(&url) {
        url = format!("https://github.com/{url}");
    }
    if let Some(stripped) = url.strip_suffix(".git") {
        url = stripped.to_string();
    }
    (url.starts_with("https://") || url.starts_with("http://")).then_some(url)
}

fn is_github_shorthand(s: &str) -> bool {
    let Some((owner, repo)) = s.split_once('/') else {
        return false;
    };
    !owner.is_empty()
        && !repo.is_empty()
        && !repo.contains('/')
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
}

pub(crate) fn format_authors(raw: &[String]) -> Option<String> {
    let cleaned: Vec<String> = raw
        .iter()
        .map(|s| strip_angle_email(s))
        .filter(|s| !s.is_empty())
        .collect();
    (!cleaned.is_empty()).then(|| cleaned.join(", "))
}

pub(crate) fn strip_angle_email(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_angle = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_angle = true,
            '>' => in_angle = false,
            _ if !in_angle => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn detect_license_from_file(dir: &Path, explicit_file: Option<&str>) -> String {
    let mut candidates = Vec::new();
    if let Some(rel) = explicit_file {
        candidates.push(dir.join(rel));
    }
    if let Ok(rd) = fs::read_dir(dir) {
        let mut discovered = Vec::new();
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_ascii_lowercase();
            if name.starts_with("license")
                || name.starts_with("licence")
                || name.starts_with("copying")
                || name.starts_with("unlicense")
            {
                discovered.push(ent.path());
            }
        }
        discovered.sort();
        candidates.extend(discovered);
    }

    for path in candidates {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let snippet: String = raw.chars().take(6144).collect();
        let lower = snippet.to_ascii_lowercase();
        let has_apache = lower.contains("apache license") && lower.contains("version 2.0");
        let has_isc =
            lower.contains("permission to use, copy, modify, and/or distribute this software");
        let has_mit = lower.contains("the mit license")
            || lower.contains("permission is hereby granted, free of charge");
        if has_apache && has_isc {
            return "Apache-2.0 AND ISC".to_string();
        }
        if has_mit && has_apache {
            return APP_LICENSE.to_string();
        }
        if has_mit {
            return "MIT".to_string();
        }
        if has_apache {
            return "Apache-2.0".to_string();
        }
        if has_isc || lower.contains("the isc license") || lower.contains("isc license") {
            return "ISC".to_string();
        }
        if lower.contains("mozilla public license") && lower.contains("version 2.0") {
            return "MPL-2.0".to_string();
        }
        if lower.contains("bsd zero clause") || lower.contains("0bsd") {
            return "0BSD".to_string();
        }
        if lower.contains("boost software license") {
            return "BSL-1.0".to_string();
        }
        if lower.contains("community data license agreement") && lower.contains("permissive") {
            return "CDLA-Permissive-2.0".to_string();
        }
        if lower.contains("free and unencumbered software released into the public domain") {
            return "Unlicense".to_string();
        }
        if lower.contains("neither the name of") && lower.contains("endorse or promote") {
            return "BSD-3-Clause".to_string();
        }
        if lower.contains("redistribution and use in source and binary forms") {
            return "BSD-2-Clause".to_string();
        }
        if lower.contains("altered source versions must be plainly marked") {
            return "Zlib".to_string();
        }
        if lower.contains("unicode, inc.") && lower.contains("permission is hereby granted") {
            return "Unicode-3.0".to_string();
        }
        if lower.contains("creative commons") && lower.contains("cc0 1.0") {
            return "CC0-1.0".to_string();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf()
    }

    #[test]
    fn collects_native_cli_cargo_closure_without_dev_deps() {
        let (deps, watch) = collect_inventory(
            &ws_root(),
            "aarch64-apple-darwin",
            &["ride-cli"],
            FrontendDeps::None,
        )
        .expect("ride-cli closure");
        assert!(deps.len() > 100, "got {} deps", deps.len());
        assert!(
            deps.iter()
                .any(|d| d.name == "rustls-webpki" && d.license == "ISC"),
            "expected rustls-webpki ISC"
        );
        assert!(
            !deps.iter().any(|d| d.name == "tempfile"),
            "dev-only dep tempfile must not leak into runtime closure"
        );
        assert!(watch.iter().any(|p| p.ends_with("Cargo.lock")));
    }

    #[test]
    fn collects_wasm_time_closure_without_native_only_deps() {
        let (deps, _) = collect_inventory(
            &ws_root(),
            "wasm32-wasip3",
            &["ride-std-ext-time"],
            FrontendDeps::None,
        )
        .expect("ride-std-ext-time closure");
        assert!(deps.iter().any(|d| d.name == "chrono"));
        assert!(!deps.iter().any(|d| d.name == "rusqlite"));
        assert!(!deps.iter().any(|d| d.name == "tokio"));
    }

    #[test]
    fn collects_counter_cargo_and_npm_closure() {
        let (deps, _) = collect_inventory(
            &ws_root(),
            "wasm32-wasip3",
            &["ride-std-ext-counter"],
            FrontendDeps::StdUiEntry("crates/ride-std/ui/src/counter/main.tsx"),
        )
        .expect("ride-std-ext-counter closure");
        assert!(deps.iter().any(|d| d.ecosystem == "cargo"));
        assert!(
            deps.iter()
                .any(|d| d.ecosystem == "npm" && d.name == "react")
        );
    }
}
