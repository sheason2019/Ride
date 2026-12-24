//! `ride module candidate …`: subscribe to OCI candidate module catalogs,
//! browse available modules, batch-install selected packages, and pack
//! `candidates.json` into a deterministic OCI 1.1 Artifact tar archive.

use std::path::{Path, PathBuf};

use clap::Subcommand;
use ride_kernel::module::{
    BatchInstallReport, CandidateCatalogSnapshot, CandidateInstallStatus, CandidateSourceView,
    pack_candidate_catalog_to_oci_tar_with_digest, permission_name,
};
use ride_kernel::{ModuleRpcExt, ZenohRpcClient};

#[derive(Debug, Subcommand)]
pub(crate) enum CandidateCommand {
    /// Subscribe to a remote OCI candidate catalog (`ghcr.io/org/candidates`)
    Subscribe {
        /// OCI reference of the candidate catalog
        reference: String,
    },
    /// Remove a subscribed OCI candidate catalog
    Unsubscribe {
        /// OCI reference of the subscribed catalog
        reference: String,
    },
    /// List subscribed OCI candidate catalogs and sync state
    Sources,
    /// Enable a subscribed candidate catalog
    Enable {
        /// OCI reference of the subscribed catalog
        reference: String,
    },
    /// Disable a subscribed candidate catalog without removing it
    Disable {
        /// OCI reference of the subscribed catalog
        reference: String,
    },
    /// Refresh one or all enabled candidate catalogs from their OCI registries
    Refresh {
        /// Optional single catalog reference to refresh (refreshes all enabled if omitted)
        reference: Option<String>,
    },
    /// List available candidate modules across enabled catalogs
    List {
        /// Filter by category name
        #[arg(long)]
        category: Option<String>,
        /// Filter by substring match across id, name, summary, or tags
        #[arg(long)]
        query: Option<String>,
    },
    /// Batch-download and install one or more candidate modules (by canonical ID or OCI ref)
    Install {
        /// Module IDs (resolved from subscribed catalogs) or OCI references
        #[arg(required = true)]
        targets: Vec<String>,
    },
    /// Pack a local `candidates.json` into a deterministic OCI 1.1 Artifact `.oci.tar`
    Pack {
        /// Path to `candidates.json`
        file: PathBuf,
        /// Output `.oci.tar` path [default: `<file-stem>.oci.tar` in the current directory]
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
}

pub(crate) fn run_local_if_offline(
    action: &CandidateCommand,
) -> Result<bool, Box<dyn std::error::Error>> {
    if let CandidateCommand::Pack { file, output } = action {
        run_pack_catalog(file, output.as_deref())?;
        return Ok(true);
    }
    Ok(false)
}

pub(crate) async fn run_daemon_candidate(
    action: CandidateCommand,
    client: &ZenohRpcClient,
) -> Result<(), Box<dyn std::error::Error>> {
    match action {
        CandidateCommand::Subscribe { reference } => {
            let source = client.candidate_subscribe(reference.trim()).await?;
            println!(
                "subscribed {} ({}, {} modules)",
                source.reference, source.name, source.module_count
            );
        }
        CandidateCommand::Unsubscribe { reference } => {
            let val = client.candidate_unsubscribe(reference.trim()).await?;
            let removed = val
                .get("removed")
                .and_then(|v| v.as_str())
                .unwrap_or(reference.trim());
            println!("unsubscribed {removed}");
        }
        CandidateCommand::Sources => {
            let snap = client.candidate_list().await?;
            print_sources(&snap.sources);
        }
        CandidateCommand::Enable { reference } => {
            let source = client.candidate_set_enabled(reference.trim(), true).await?;
            println!("enabled candidate source {}", source.reference);
        }
        CandidateCommand::Disable { reference } => {
            let source = client
                .candidate_set_enabled(reference.trim(), false)
                .await?;
            println!("disabled candidate source {}", source.reference);
        }
        CandidateCommand::Refresh { reference } => {
            let snap = client.candidate_refresh(reference.as_deref()).await?;
            print_sources(&snap.sources);
        }
        CandidateCommand::List { category, query } => {
            let snap = client.candidate_list().await?;
            print_candidates(&snap, category.as_deref(), query.as_deref());
        }
        CandidateCommand::Install { targets } => {
            let snap = client.candidate_list().await?;
            let specs = resolve_candidate_specs(&targets, &snap);
            let report = client.install_batch(&specs).await?;
            print_batch_report(&report);
            if report.failed > 0 {
                return Err(format!(
                    "batch install completed with {} failure(s) ({} succeeded)",
                    report.failed, report.succeeded
                )
                .into());
            }
        }
        CandidateCommand::Pack { .. } => unreachable!("handled offline"),
    }
    Ok(())
}

fn run_pack_catalog(file: &Path, output: Option<&Path>) -> Result<(), Box<dyn std::error::Error>> {
    let (archive, digest) = pack_candidate_catalog_to_oci_tar_with_digest(file)?;
    let out = match output {
        Some(path) => path.to_path_buf(),
        None => {
            let stem = file
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("candidates");
            PathBuf::from(format!("{stem}.oci.tar"))
        }
    };
    std::fs::write(&out, archive)?;
    println!("packed {} -> {}", file.display(), out.display());
    println!("manifestDigest {digest}");
    Ok(())
}

fn resolve_candidate_specs(targets: &[String], snap: &CandidateCatalogSnapshot) -> Vec<String> {
    targets
        .iter()
        .map(|raw| {
            let trimmed = raw.trim();
            snap.modules
                .iter()
                .find(|m| m.id == trimmed || m.reference == trimmed)
                .map_or_else(|| trimmed.to_string(), |m| m.reference.clone())
        })
        .collect()
}

fn print_sources(sources: &[CandidateSourceView]) {
    if sources.is_empty() {
        println!("no candidate catalogs subscribed");
        return;
    }
    for src in sources {
        let state = if !src.enabled {
            "disabled"
        } else if src.last_error.is_some() {
            "error"
        } else {
            "active"
        };
        println!(
            "{:<48} {:<8} ({} modules)",
            src.reference, state, src.module_count
        );
        if src.name != src.reference {
            println!("  name: {}", src.name);
        }
        if let Some(err) = &src.last_error {
            println!("  error: {err}");
        }
    }
}

fn print_candidates(snap: &CandidateCatalogSnapshot, category: Option<&str>, query: Option<&str>) {
    let cat_filter = category.map(|c| c.trim().to_ascii_lowercase());
    let query_filter = query.map(|q| q.trim().to_ascii_lowercase());
    let filtered: Vec<_> = snap
        .modules
        .iter()
        .filter(|m| {
            if let Some(cat) = cat_filter.as_deref().filter(|s| !s.is_empty()) {
                let m_cat = m.category.as_deref().unwrap_or_default();
                if m_cat.to_ascii_lowercase() != cat {
                    return false;
                }
            }
            if let Some(q) = query_filter.as_deref().filter(|s| !s.is_empty()) {
                let hay = format!("{} {} {} {}", m.id, m.name, m.summary, m.tags.join(" "))
                    .to_ascii_lowercase();
                if !hay.contains(q) {
                    return false;
                }
            }
            true
        })
        .collect();

    if filtered.is_empty() {
        println!("no candidate modules found");
        return;
    }
    for m in filtered {
        let status = match m.status {
            CandidateInstallStatus::NotInstalled => "available".to_string(),
            CandidateInstallStatus::Installed => "installed".to_string(),
            CandidateInstallStatus::UpdateAvailable => match &m.installed_version {
                Some(cur) => format!("update ({cur} -> {})", m.version),
                None => "update".to_string(),
            },
            CandidateInstallStatus::Incompatible => format!("incompatible ({})", m.protocol),
        };
        println!("{:<42} {:<10} {status}", m.id, m.version);
        if !m.summary.is_empty() {
            println!("  {}", m.summary);
        }
        if !m.permissions.is_empty() {
            let perms: Vec<&str> = m.permissions.iter().map(|p| permission_name(*p)).collect();
            println!("  permissions: {} (approval required)", perms.join(", "));
        }
    }
}

pub(crate) fn print_batch_report(report: &BatchInstallReport) {
    for item in &report.results {
        if let Some(r) = &item.report {
            crate::module::print_report(r);
        } else if let Some(err) = &item.error {
            println!("{}: failed ({err})", item.spec);
        }
    }
    println!(
        "batch install summary: {} succeeded, {} failed",
        report.succeeded, report.failed
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use ride_kernel::module::{CandidateModuleEntry, CandidateModuleView};
    use ride_kernel::wasm::PROTOCOL_VERSION;

    #[derive(Parser)]
    struct TestCli {
        #[command(subcommand)]
        cmd: CandidateCommand,
    }

    #[test]
    fn parses_candidate_subcommands_and_resolves_ids() {
        let sub = TestCli::try_parse_from(["cand", "subscribe", "ghcr.io/org/catalog"]).unwrap();
        assert!(matches!(
            sub.cmd,
            CandidateCommand::Subscribe { reference } if reference == "ghcr.io/org/catalog"
        ));

        let inst = TestCli::try_parse_from([
            "cand",
            "install",
            "ghcr.io/org/mod-a",
            "ghcr.io/org/mod-b:0.2.0",
        ])
        .unwrap();
        assert!(matches!(
            inst.cmd,
            CandidateCommand::Install { targets } if targets.len() == 2
        ));

        let snap = CandidateCatalogSnapshot {
            sources: Vec::new(),
            modules: vec![CandidateModuleView {
                entry: CandidateModuleEntry {
                    id: "ghcr.io/org/mod-a".into(),
                    reference: "ghcr.io/org/mod-a:0.1.2".into(),
                    name: "Mod A".into(),
                    summary: String::new(),
                    version: "0.1.2".into(),
                    protocol: PROTOCOL_VERSION.into(),
                    category: None,
                    tags: Vec::new(),
                    permissions: Vec::new(),
                    is_meta: false,
                },
                source_reference: "ghcr.io/org/catalog:protocol-0.1.2".into(),
                source_name: "Catalog".into(),
                status: CandidateInstallStatus::NotInstalled,
                installed_version: None,
            }],
        };
        let resolved = resolve_candidate_specs(
            &["ghcr.io/org/mod-a".into(), "ghcr.io/org/mod-b:0.2.0".into()],
            &snap,
        );
        assert_eq!(
            resolved,
            vec!["ghcr.io/org/mod-a:0.1.2", "ghcr.io/org/mod-b:0.2.0"]
        );
    }

    #[test]
    fn offline_pack_writes_oci_tar_archive() {
        let dir = std::env::temp_dir().join(format!(
            "ride-cli-candidate-pack-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("store.json");
        let out = dir.join("store.oci.tar");
        std::fs::write(
            &src,
            serde_json::json!({
                "schema": 1,
                "name": "CLI Store",
                "modules": [{
                    "id": "ghcr.io/acme/hello",
                    "reference": "ghcr.io/acme/hello:0.1.0",
                    "name": "Hello",
                    "version": "0.1.0",
                    "protocol": PROTOCOL_VERSION
                }]
            })
            .to_string(),
        )
        .unwrap();
        let handled = run_local_if_offline(&CandidateCommand::Pack {
            file: src,
            output: Some(out.clone()),
        })
        .unwrap();
        assert!(handled);
        assert!(out.is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
