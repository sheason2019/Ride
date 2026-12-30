//! `ride about`: display build provenance and open-source dependency
//! attributions aggregated from the CLI binary and installed Central modules'
//! optional `license.json` files.

use std::collections::BTreeSet;
use std::path::PathBuf;

use clap::Args;
use ride_kernel::{
    AboutGatherWarning, AboutReport, CentralAboutInfo, ModuleRpcExt, MqClient, RidePaths,
    about::build_about_report, standard_license_text,
};

const HOST_CLI_LICENSES: &[u8] = include_bytes!("../license.json");

fn about_after_help() -> String {
    format!(
        "\
Module Open-Source Attribution (`license.json`):
  Modules may place an optional `license.json` next to `module.json` to declare
  their own SPDX license and credit bundled third-party open-source dependencies:
    {{\"license\":\"MIT\",\"dependencies\":[{{\"name\":\"pkg\",\"version\":\"1.0.0\",\"license\":\"MIT\",\"ecosystem\":\"cargo|npm\"}}]}}
  Optional dependency fields: `version`, `ecosystem`, `repository`, `authors`, `notice`.
  Packed automatically into OCI layer `application/vnd.ride.license.v1+json` (zero runtime code).
  Full guide: {}",
        crate::module::module_authoring_skill_url()
    )
}

#[derive(Debug, Args)]
#[command(after_help = about_after_help())]
pub struct AboutArgs {
    /// Central URL to gather mounted module licenses from [default: this machine's central]
    #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    url: Option<String>,

    /// Workspace home when it is not `~/.ride`
    #[arg(long)]
    home: Option<PathBuf>,

    /// Filter dependencies by SPDX license expression (case-insensitive substring)
    #[arg(long)]
    license: Option<String>,

    /// Include canonical standard license full texts in human-readable output
    #[arg(long)]
    text: bool,

    /// Show only CLI host dependencies without contacting a Central
    #[arg(long)]
    offline: bool,

    /// Print the aggregated report as JSON
    #[arg(long)]
    json: bool,
}

impl AboutArgs {
    pub async fn run(self) -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Write as _;

        let report = self.collect().await?;
        let mut out = if self.json {
            serde_json::to_string_pretty(&report)?
        } else {
            format_human_report(&report, self.text)
        };
        if !out.ends_with('\n') {
            out.push('\n');
        }
        match std::io::stdout().lock().write_all(out.as_bytes()) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    async fn collect(&self) -> Result<AboutReport, Box<dyn std::error::Error>> {
        let mut central_info: Option<CentralAboutInfo> = None;
        let mut module_licenses = Vec::new();
        let mut warnings = Vec::new();

        if !self.offline {
            let paths = self.home.clone().map(RidePaths::new).unwrap_or_default();
            let explicit_url = self.url.is_some();
            let peer = match MqClient::for_home(self.url.clone(), &paths) {
                Ok(peer) => Some(peer),
                Err(err) if explicit_url => return Err(err.reason().into()),
                Err(err) => {
                    warnings.push(AboutGatherWarning {
                        source: "central".to_string(),
                        message: err.reason(),
                    });
                    None
                }
            };
            if let Some(peer) = peer {
                let is_remote = explicit_url && !ride_kernel::locator_is_loopback(peer.locator());
                let (ver_res, lic_res) = tokio::join!(peer.version(), peer.licenses());
                match ver_res {
                    Ok(ver) => {
                        central_info = Some(CentralAboutInfo {
                            url: peer.locator().to_string(),
                            is_remote,
                            version: ver["version"].as_str().map(str::to_string),
                            protocol: ver["protocol"].as_str().map(str::to_string),
                            git_sha: ver["git_sha"].as_str().map(str::to_string),
                            build_time: ver["build_time"].as_str().map(str::to_string),
                        });
                    }
                    Err(err) if explicit_url => return Err(err.reason().into()),
                    Err(err) => warnings.push(AboutGatherWarning {
                        source: "central".to_string(),
                        message: err.reason(),
                    }),
                }
                match lic_res {
                    Ok(items) => module_licenses = items,
                    Err(err) if explicit_url => return Err(err.reason().into()),
                    Err(err) => warnings.push(AboutGatherWarning {
                        source: "central".to_string(),
                        message: err.reason(),
                    }),
                }
            }
        }

        let mut report = build_about_report(
            ride_kernel::BUILD_INFO,
            central_info,
            (
                "host/cli",
                ride_kernel::BUILD_INFO.version,
                HOST_CLI_LICENSES,
            ),
            &module_licenses,
            warnings,
        );
        if let Some(filter) = self.license.as_deref() {
            apply_license_filter(&mut report, filter);
        }
        Ok(report)
    }
}

pub(crate) fn apply_license_filter(report: &mut AboutReport, raw_filter: &str) {
    let needle = raw_filter.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return;
    }
    report
        .license_groups
        .retain(|g| g.license.to_ascii_lowercase().contains(&needle));
    let mut kept_ids = BTreeSet::new();
    let mut total = 0usize;
    for group in &report.license_groups {
        total += group.dependencies.len();
        for id in &group.spdx_ids {
            kept_ids.insert(id.as_str());
        }
    }
    report.total_dependencies = total;
    report
        .license_texts
        .retain(|id, _| kept_ids.contains(id.as_str()));
}

pub(crate) fn format_human_report(report: &AboutReport, include_texts: bool) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let _ = writeln!(
        out,
        "Ride {} (protocol {}, {}, {})",
        report.peer.version, report.peer.protocol, report.peer.git_sha, report.peer.build_time
    );
    let _ = writeln!(out, "License: {}", report.app_license);
    if let Some(central) = &report.central {
        let ver = central.version.as_deref().unwrap_or("unknown");
        let sha = central.git_sha.as_deref().unwrap_or("unknown");
        let _ = writeln!(out, "Central: {} (v{ver} {sha})", central.url);
    }
    let _ = writeln!(
        out,
        "Sources: {} ({} unique dependencies, {} license groups)",
        report.sources.len(),
        report.total_dependencies,
        report.license_groups.len()
    );
    for src in &report.sources {
        let ver = src
            .version
            .as_deref()
            .map(|v| format!(" v{v}"))
            .unwrap_or_default();
        let lic = src
            .license
            .as_deref()
            .map(|l| format!(" [{l}]"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "  - {}{ver}{lic} ({} deps)",
            src.id, src.dependency_count
        );
    }
    if !report.warnings.is_empty() {
        let _ = writeln!(out, "\nWarnings:");
        for w in &report.warnings {
            let _ = writeln!(out, "  ! {}: {}", w.source, w.message);
        }
    }

    for group in &report.license_groups {
        let _ = writeln!(out, "\n[{}] ({})", group.license, group.dependencies.len());
        for dep in &group.dependencies {
            let ver = dep
                .version
                .as_deref()
                .map(|v| format!(" {v}"))
                .unwrap_or_default();
            let repo = dep
                .repository
                .as_deref()
                .map(|r| format!("  {r}"))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "  {}{}  [{}]{repo}",
                dep.name,
                ver,
                dep.used_by.join(", ")
            );
        }
    }

    if include_texts {
        let mut emitted = BTreeSet::new();
        for group in &report.license_groups {
            for id in &group.spdx_ids {
                if !emitted.insert(id.as_str()) {
                    continue;
                }
                if let Some(text) = report
                    .license_texts
                    .get(id)
                    .map(String::as_str)
                    .or_else(|| standard_license_text(id))
                {
                    let _ = writeln!(out, "\n=== Standard License: {id} ===\n{text}");
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use ride_kernel::{InstalledModuleLicense, about::parse_license_file};

    #[derive(Parser)]
    struct TestCli {
        #[command(flatten)]
        about: AboutArgs,
    }

    #[test]
    fn parses_about_cli_flags() {
        let parsed = TestCli::try_parse_from([
            "ride-about",
            "--offline",
            "--license",
            "isc",
            "--text",
            "--json",
        ])
        .expect("parse about flags");
        assert!(parsed.about.offline);
        assert!(parsed.about.text);
        assert!(parsed.about.json);
        assert_eq!(parsed.about.license.as_deref(), Some("isc"));
    }

    #[test]
    fn embedded_cli_licenses_json_builds_valid_report_and_filters() {
        let mod_lic = InstalledModuleLicense {
            id: "local/demo".into(),
            version: "0.1.0".into(),
            manifest: Some(
                parse_license_file(
                    br#"{"license":"MIT","dependencies":[{"name":"demo-pkg","version":"1.2.3","license":"ISC","ecosystem":"cargo"}]}"#,
                )
                .unwrap(),
            ),
            error: None,
        };

        let mut report = build_about_report(
            ride_kernel::BUILD_INFO,
            None,
            (
                "host/cli",
                ride_kernel::BUILD_INFO.version,
                HOST_CLI_LICENSES,
            ),
            &[mod_lic],
            Vec::new(),
        );
        assert!(report.total_dependencies >= 10);
        assert!(report.warnings.is_empty());

        apply_license_filter(&mut report, "isc");
        assert!(!report.license_groups.is_empty());
        assert!(
            report
                .license_groups
                .iter()
                .all(|g| g.license.to_ascii_lowercase().contains("isc"))
        );
        let rendered = format_human_report(&report, true);
        assert!(rendered.contains("local/demo v0.1.0 [MIT] (1 deps)"));
        assert!(rendered.contains("demo-pkg 1.2.3"));
        assert!(rendered.contains("Standard License: ISC"));
        let json_out = serde_json::to_string(&report).expect("serialize report");
        assert!(json_out.contains("demo-pkg"));
    }
}
