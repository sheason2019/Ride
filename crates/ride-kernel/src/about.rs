//! Canonical open-source license & dependency attribution model shared by
//! `ride-tauri` (`about_info`) and `ride-cli` (`ride about`).
//!
//! Modules declare their own license and third-party open-source attributions
//! statically via an optional package-root `license.json` file ([`LicenseManifest`]),
//! packed into OCI layer `application/vnd.ride.license.v1+json` and read by
//! Central over `kernel/modules` (`ModuleOp::Licenses`).

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::build_info::BuildInfo;
use crate::standard_licenses::standard_license_text;

/// Ride's own workspace license expression (matching root `Cargo.toml`).
pub const APP_LICENSE: &str = "MIT OR Apache-2.0";

/// One third-party dependency declared by a host binary or Ride module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclaredDependency {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub license: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ecosystem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authors: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

/// Static package-root `license.json` payload shared by host binaries and Ride modules.
///
/// Both fields are optional: a module may declare its own SPDX `license`, credit
/// bundled third-party open-source `dependencies`, both, or omit `license.json`
/// altogether when it bundles no third-party open-source software.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseManifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<DeclaredDependency>,
}

/// Static `license.json` record returned by Central for one installed module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledModuleLicense {
    pub id: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<LicenseManifest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Kind of attribution source contributing to an [`AboutReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AboutSourceKind {
    Host,
    Module,
}

/// Summary row for one host or module source that declared a license or dependencies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AboutSourceSummary {
    pub id: String,
    pub kind: AboutSourceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    pub dependency_count: usize,
}

/// Non-fatal failure observed while gathering or parsing license declarations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AboutGatherWarning {
    pub source: String,
    pub message: String,
}

/// Build provenance of the connected Central node, when reachable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CentralAboutInfo {
    pub url: String,
    pub is_remote: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_time: Option<String>,
}

/// Deduplicated dependency aggregated across host and module sources.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AggregatedDependency {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub license: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ecosystems: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authors: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
    pub used_by: Vec<String>,
}

/// One SPDX license group containing its unique dependencies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseGroup {
    pub license: String,
    pub spdx_ids: Vec<String>,
    pub dependencies: Vec<AggregatedDependency>,
}

/// Complete aggregated About & open-source license report returned by Tauri IPC
/// (`about_info`) and CLI (`ride about --json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AboutReport {
    pub app_license: String,
    pub peer: BuildInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub central: Option<CentralAboutInfo>,
    pub sources: Vec<AboutSourceSummary>,
    pub license_groups: Vec<LicenseGroup>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub license_texts: BTreeMap<String, String>,
    pub total_dependencies: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<AboutGatherWarning>,
}

fn non_empty_trimmed(opt: Option<&str>) -> Option<String> {
    opt.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn valid_http_url(opt: Option<&str>) -> Option<String> {
    let trimmed = opt?.trim();
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Normalizes an SPDX expression so equivalent legacy or reordered dual-license
/// expressions (e.g. `MIT/Apache-2.0`, `Apache-2.0 OR MIT`) group together.
pub fn normalize_spdx_license(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return String::new();
    }
    let replaced =
        if !collapsed.contains('(') && !collapsed.contains(')') && collapsed.contains('/') {
            collapsed
                .split('/')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" OR ")
        } else {
            collapsed
        };

    if replaced.contains('(') || replaced.contains(')') || replaced.contains(" WITH ") {
        return replaced;
    }
    let has_or = replaced.contains(" OR ");
    let has_and = replaced.contains(" AND ");
    if has_or && !has_and {
        let mut parts: Vec<&str> = replaced.split(" OR ").map(str::trim).collect();
        parts.retain(|p| !p.is_empty());
        if parts.len() == 2 && parts.contains(&"MIT") && parts.contains(&"Apache-2.0") {
            return APP_LICENSE.to_string();
        }
        parts.sort_unstable();
        parts.dedup();
        return parts.join(" OR ");
    }
    if has_and && !has_or {
        let mut parts: Vec<&str> = replaced.split(" AND ").map(str::trim).collect();
        parts.retain(|p| !p.is_empty());
        parts.sort_unstable();
        parts.dedup();
        return parts.join(" AND ");
    }
    replaced
}

/// Extracts unique atomic SPDX identifiers from a normalized license expression.
pub fn extract_spdx_ids(normalized_expr: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for raw_tok in normalized_expr
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .filter(|tok| !tok.is_empty())
    {
        if matches!(raw_tok, "OR" | "AND" | "WITH") {
            continue;
        }
        if seen.insert(raw_tok) {
            out.push(raw_tok.to_string());
        }
    }
    out
}

/// Parses a `license.json` payload without rejecting individual incomplete dependency rows
/// (those are surfaced as warnings when building an [`AboutReport`]).
pub fn parse_license_file(raw: &[u8]) -> Result<LicenseManifest, String> {
    serde_json::from_slice::<LicenseManifest>(raw)
        .map_err(|err| format!("invalid license.json: {err}"))
}

/// Strictly validates a `license.json` payload at check/pack time: valid JSON object,
/// non-empty SPDX expression if `license` is present, and non-empty `name` + `license`
/// on every dependency entry.
pub fn validate_license_file(raw: &[u8]) -> Result<LicenseManifest, String> {
    let mut manifest = parse_license_file(raw)?;
    if let Some(raw_lic) = manifest.license.as_deref() {
        let norm = normalize_spdx_license(raw_lic);
        if norm.is_empty() {
            return Err("license.json: `license` must be a non-empty SPDX expression".into());
        }
        manifest.license = Some(norm);
    }
    for (idx, dep) in manifest.dependencies.iter().enumerate() {
        if dep.name.trim().is_empty() {
            return Err(format!(
                "license.json: `dependencies[{idx}].name` must be non-empty"
            ));
        }
        if normalize_spdx_license(&dep.license).is_empty() {
            return Err(format!(
                "license.json: `dependencies[{idx}].license` for `{}` must be non-empty",
                dep.name.trim()
            ));
        }
    }
    Ok(manifest)
}

#[derive(Default)]
struct DepAccumulator {
    name: String,
    version: Option<String>,
    license: String,
    ecosystems: BTreeSet<String>,
    repository: Option<String>,
    authors: Option<String>,
    notices: BTreeSet<String>,
    used_by: BTreeSet<String>,
}

#[derive(Default)]
struct ReportAcc {
    deps: BTreeMap<(String, String, Option<String>), DepAccumulator>,
    sources: Vec<AboutSourceSummary>,
    license_texts: BTreeMap<String, String>,
    warnings: Vec<AboutGatherWarning>,
}

impl ReportAcc {
    fn collect_standard_texts(&mut self, expr: &str) {
        for id in extract_spdx_ids(expr) {
            if !self.license_texts.contains_key(&id)
                && let Some(text) = standard_license_text(&id)
            {
                self.license_texts.insert(id, text.to_string());
            }
        }
    }

    fn ingest(
        &mut self,
        source_id: &str,
        kind: AboutSourceKind,
        version: Option<String>,
        manifest: LicenseManifest,
    ) {
        let source_license = manifest
            .license
            .as_deref()
            .map(normalize_spdx_license)
            .filter(|s| !s.is_empty());
        if let Some(lic) = source_license.as_deref() {
            self.collect_standard_texts(lic);
        }

        let mut valid_count = 0usize;
        for dep in manifest.dependencies {
            let name = dep.name.trim().to_string();
            let license = normalize_spdx_license(&dep.license);
            if name.is_empty() || license.is_empty() {
                self.warnings.push(AboutGatherWarning {
                    source: source_id.to_string(),
                    message: format!(
                        "skipped dependency with empty name or license (`{}` / `{}`)",
                        dep.name, dep.license
                    ),
                });
                continue;
            }
            let dep_version = non_empty_trimmed(dep.version.as_deref());
            let key = (license.clone(), name.clone(), dep_version.clone());
            let entry = self.deps.entry(key).or_insert_with(|| DepAccumulator {
                name,
                version: dep_version,
                license,
                ..Default::default()
            });
            if let Some(eco) = non_empty_trimmed(dep.ecosystem.as_deref()) {
                entry.ecosystems.insert(eco);
            }
            if entry.repository.is_none() {
                entry.repository = valid_http_url(dep.repository.as_deref());
            }
            if entry.authors.is_none() {
                entry.authors = non_empty_trimmed(dep.authors.as_deref());
            }
            if let Some(notice) = non_empty_trimmed(dep.notice.as_deref()) {
                entry.notices.insert(notice);
            }
            entry.used_by.insert(source_id.to_string());
            valid_count += 1;
        }
        self.sources.push(AboutSourceSummary {
            id: source_id.to_string(),
            kind,
            version,
            license: source_license,
            dependency_count: valid_count,
        });
    }
}

/// Builds a canonical [`AboutReport`] from a host binary's embedded `license.json`
/// plus static `license.json` files read from installed Central modules.
pub fn build_about_report(
    peer: BuildInfo,
    central: Option<CentralAboutInfo>,
    host_source: (&str, &str, &[u8]),
    module_licenses: &[InstalledModuleLicense],
    warnings: Vec<AboutGatherWarning>,
) -> AboutReport {
    let mut acc = ReportAcc {
        warnings,
        ..Default::default()
    };
    acc.collect_standard_texts(APP_LICENSE);

    let (host_id, host_ver, host_raw) = host_source;
    match parse_license_file(host_raw) {
        Ok(manifest) => acc.ingest(
            host_id,
            AboutSourceKind::Host,
            Some(host_ver.to_string()),
            manifest,
        ),
        Err(err) => {
            eprintln!("about: failed to parse host `{host_id}` licenses: {err}");
            acc.warnings.push(AboutGatherWarning {
                source: host_id.to_string(),
                message: err,
            });
        }
    }

    for item in module_licenses {
        if let Some(err) = &item.error {
            eprintln!("about: invalid license.json for `{}`: {err}", item.id);
            acc.warnings.push(AboutGatherWarning {
                source: item.id.clone(),
                message: err.clone(),
            });
            continue;
        }
        let Some(manifest) = item.manifest.clone() else {
            continue;
        };
        let version = non_empty_trimmed(Some(item.version.as_str()));
        acc.ingest(&item.id, AboutSourceKind::Module, version, manifest);
    }

    acc.sources.sort_by(|a, b| {
        let rank = |k: AboutSourceKind| match k {
            AboutSourceKind::Host => 0u8,
            AboutSourceKind::Module => 1u8,
        };
        (rank(a.kind), &a.id).cmp(&(rank(b.kind), &b.id))
    });

    let total_dependencies = acc.deps.len();
    let mut grouped: BTreeMap<String, Vec<AggregatedDependency>> = BTreeMap::new();
    for ((license, _, _), dep) in acc.deps {
        grouped
            .entry(license)
            .or_default()
            .push(AggregatedDependency {
                name: dep.name,
                version: dep.version,
                license: dep.license,
                ecosystems: dep.ecosystems.into_iter().collect(),
                repository: dep.repository,
                authors: dep.authors,
                notices: dep.notices.into_iter().collect(),
                used_by: dep.used_by.into_iter().collect(),
            });
    }

    let mut license_groups: Vec<LicenseGroup> = grouped
        .into_iter()
        .map(|(license, mut dependencies)| {
            dependencies.sort_by(|a, b| {
                (a.name.to_ascii_lowercase(), &a.name, &a.version).cmp(&(
                    b.name.to_ascii_lowercase(),
                    &b.name,
                    &b.version,
                ))
            });
            let spdx_ids = extract_spdx_ids(&license);
            for id in &spdx_ids {
                if !acc.license_texts.contains_key(id)
                    && let Some(text) = standard_license_text(id)
                {
                    acc.license_texts.insert(id.clone(), text.to_string());
                }
            }
            LicenseGroup {
                license,
                spdx_ids,
                dependencies,
            }
        })
        .collect();
    license_groups.sort_by(|a, b| {
        (Reverse(a.dependencies.len()), &a.license)
            .cmp(&(Reverse(b.dependencies.len()), &b.license))
    });

    AboutReport {
        app_license: APP_LICENSE.to_string(),
        peer,
        central,
        sources: acc.sources,
        license_groups,
        license_texts: acc.license_texts,
        total_dependencies,
        warnings: acc.warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_equivalent_spdx_expressions_consistently() {
        assert_eq!(
            normalize_spdx_license("MIT/Apache-2.0"),
            "MIT OR Apache-2.0"
        );
        assert_eq!(
            normalize_spdx_license(" Apache-2.0 /  MIT "),
            "MIT OR Apache-2.0"
        );
        assert_eq!(
            normalize_spdx_license("Apache-2.0 OR MIT"),
            "MIT OR Apache-2.0"
        );
        assert_eq!(
            normalize_spdx_license("MIT OR Apache-2.0 OR Zlib"),
            "Apache-2.0 OR MIT OR Zlib"
        );
        assert_eq!(
            normalize_spdx_license("BSD-3-Clause AND MIT"),
            "BSD-3-Clause AND MIT"
        );
        assert_eq!(
            normalize_spdx_license("(MIT OR Apache-2.0) AND Unicode-3.0"),
            "(MIT OR Apache-2.0) AND Unicode-3.0"
        );
    }

    #[test]
    fn validates_optional_license_and_dependencies() {
        let only_lic = validate_license_file(br#"{"license":"Apache-2.0 / MIT"}"#).unwrap();
        assert_eq!(only_lic.license.as_deref(), Some("MIT OR Apache-2.0"));
        assert!(only_lic.dependencies.is_empty());

        assert!(validate_license_file(br#"{"license":"   "}"#).is_err());
        assert!(
            validate_license_file(br#"{"dependencies":[{"name":"","license":"MIT"}]}"#).is_err()
        );
        assert!(validate_license_file(br#"{"dependencies":[{"name":"x","license":""}]}"#).is_err());
    }

    #[test]
    fn deduplicates_dependencies_across_host_and_modules_and_surfaces_warnings() {
        let host_json = serde_json::to_vec(&json!({
            "license": "MIT OR Apache-2.0",
            "dependencies": [
                {
                    "name": "serde",
                    "version": "1.0.219",
                    "license": "MIT/Apache-2.0",
                    "ecosystem": "cargo",
                    "repository": "https://github.com/serde-rs/serde",
                    "authors": "Erick Tryzelaar, David Tolnay"
                },
                {
                    "name": "ring",
                    "version": "0.17.14",
                    "license": "ISC",
                    "ecosystem": "cargo",
                    "repository": "javascript:alert(1)"
                }
            ]
        }))
        .unwrap();

        let mod_ok = InstalledModuleLicense {
            id: "local/alpha".into(),
            version: "0.2.0".into(),
            manifest: Some(
                parse_license_file(
                    &serde_json::to_vec(&json!({
                        "license": "BSD-3-Clause",
                        "dependencies": [
                            {
                                "name": "serde",
                                "version": "1.0.219",
                                "license": "Apache-2.0 OR MIT",
                                "ecosystem": "cargo",
                                "notice": "Custom notice"
                            },
                            {
                                "name": "",
                                "license": "MIT"
                            }
                        ]
                    }))
                    .unwrap(),
                )
                .unwrap(),
            ),
            error: None,
        };
        let mod_undeclared = InstalledModuleLicense {
            id: "local/scratch".into(),
            version: "0.1.0".into(),
            manifest: None,
            error: None,
        };
        let mod_bad = InstalledModuleLicense {
            id: "local/broken".into(),
            version: "0.1.0".into(),
            manifest: None,
            error: Some("invalid license.json: expected value".into()),
        };

        let report = build_about_report(
            crate::build_info::BUILD_INFO,
            None,
            ("host/tauri", "0.1.2-dev.5", &host_json),
            &[mod_ok, mod_undeclared, mod_bad],
            Vec::new(),
        );

        assert_eq!(report.total_dependencies, 2);
        assert_eq!(report.sources.len(), 2);
        assert_eq!(report.sources[0].id, "host/tauri");
        assert_eq!(
            report.sources[0].license.as_deref(),
            Some("MIT OR Apache-2.0")
        );
        assert_eq!(report.sources[1].id, "local/alpha");
        assert_eq!(report.sources[1].version.as_deref(), Some("0.2.0"));
        assert_eq!(report.sources[1].license.as_deref(), Some("BSD-3-Clause"));
        assert_eq!(report.sources[1].dependency_count, 1);
        assert_eq!(report.warnings.len(), 2);

        let dual_group = report
            .license_groups
            .iter()
            .find(|g| g.license == "MIT OR Apache-2.0")
            .expect("merged MIT OR Apache-2.0 group");
        assert_eq!(dual_group.dependencies.len(), 1);
        assert_eq!(
            dual_group.dependencies[0].used_by,
            vec!["host/tauri".to_string(), "local/alpha".to_string()]
        );
        assert_eq!(
            dual_group.dependencies[0].notices,
            vec!["Custom notice".to_string()]
        );
        assert!(report.license_texts.contains_key("MIT"));
        assert!(report.license_texts.contains_key("Apache-2.0"));
        assert!(report.license_texts.contains_key("BSD-3-Clause"));
        assert!(report.license_texts.contains_key("ISC"));

        let isc_group = report
            .license_groups
            .iter()
            .find(|g| g.license == "ISC")
            .expect("ISC group");
        assert_eq!(isc_group.dependencies[0].repository, None);
    }

    #[test]
    fn bundles_all_standard_license_texts() {
        for id in [
            "MIT",
            "Apache-2.0",
            "BSD-2-Clause",
            "BSD-3-Clause",
            "ISC",
            "MPL-2.0",
            "Zlib",
            "Unicode-3.0",
            "0BSD",
            "BSL-1.0",
            "CC0-1.0",
            "Unlicense",
        ] {
            let text = standard_license_text(id).unwrap_or_else(|| panic!("missing {id}"));
            assert!(text.len() > 200, "unexpectedly short text for {id}");
        }
        assert!(standard_license_text("Proprietary").is_none());
    }
}
