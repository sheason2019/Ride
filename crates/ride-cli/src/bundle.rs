//! `ride bundle …`: install, switch, and remove code bundles from a terminal.
//!
//! This is the primary door for the install surface, because it is the one
//! place that can ask a question and wait for an answer: a bundle that declares
//! `host_fs` must be approved item by item, and approval is the user's, not a
//! default. The `/bundle` slash command reaches the same endpoints from inside
//! a conversation; the CLI is what covers the case where no conversation is
//! open.
//!
//! Every call goes through the daemon (`KernelHttpClient`), never to a port
//! directly: the daemon's routing, authentication, and reconnection are what a
//! client here already has.

use std::io::{IsTerminal, Write};

use clap::{Args, Subcommand};
use ride_kernel::bundle::{
    BundleCatalogConfig, BundleReport, BundleSource, BundleView, LocalBundlePayload,
    RemoteBundlePreview, describe_permission, is_oci_spec, load_catalog, oci_auth,
    pack_module_dir_to_oci_tar_with_digest, parse_permission, permission_name,
    prepare_local_install, resolve_bundle_alias,
};
use ride_kernel::http_client::KernelHttpClient;
use ride_kernel::{DangerousPermission, ModuleManifest, PackageDependency, RidePaths, storage_key};
use serde_json::Value;

const DEFAULT_CATALOG_JSON: &str = include_str!("../../../config/bundle-catalog.default.json");

#[derive(Debug, Args)]
pub struct BundleArgs {
    /// Daemon to talk to [default: this machine's, or 127.0.0.1:17433]
    #[arg(long, global = true, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    url: Option<String>,

    /// That daemon's workspace home, when it is not `~/.ride`. A session is
    /// signed with this home's key, so a daemon started with `--home` needs its
    /// own home here to be talked to at all
    #[arg(long, global = true)]
    home: Option<std::path::PathBuf>,

    #[command(subcommand)]
    command: BundleCommand,
}

#[derive(Debug, Subcommand)]
enum BundleCommand {
    /// Every installed bundle, and whether it is running
    List,
    /// Install (or upgrade) a code module package from an OCI reference or alias, an OCI layout directory, a plain module directory, or a `.oci.tar` / `.oci.tar.gz` file
    Install {
        /// Package alias, OCI reference (`ghcr.io/org/mod`, `owner/repo[@tag]`), local OCI layout directory, plain module directory with `module.json` (packed automatically), or `.oci.tar` / `.oci.tar.gz` file
        source: String,
        /// Approve dangerous permissions (`host_fs`, comma-separated allowed); repeatable
        #[arg(long = "approve", value_parser = parse_approve_specs)]
        approve: Vec<Vec<String>>,
        /// Approve everything the module declares. Only with a non-interactive
        /// stdin, so a pipe cannot grant a capability silently
        #[arg(long)]
        yes: bool,
        /// Install and leave it off, approving nothing yet
        #[arg(long)]
        no_mount: bool,
    },
    /// Watch a local module or OCI layout directory and hot-install on change
    Dev {
        /// Local OCI layout directory, plain module directory (`module.json`), or `.oci.tar` / `.oci.tar.gz` archive
        source: String,
        /// Approve dangerous permissions (comma-separated allowed); repeatable
        #[arg(long = "approve", value_parser = parse_approve_specs)]
        approve: Vec<Vec<String>>,
        /// Approve everything the module declares on initial install (non-interactive stdin only)
        #[arg(long)]
        yes: bool,
        /// Polling interval in milliseconds
        #[arg(long, default_value_t = 300)]
        interval_ms: u64,
    },
    /// Pack a plain module directory (`module.json` + optional assets + wasm) into an OCI tar archive
    Pack {
        /// Plain module directory to pack
        dir: std::path::PathBuf,
        /// Output `.oci.tar` path [default: `<storage-key>.oci.tar` in the current directory]
        #[arg(short, long)]
        output: Option<std::path::PathBuf>,
    },
    /// Upgrade an installed module from its recorded remote source
    Upgrade {
        /// Canonical module ID (`local/<name>` or `<registry>/<repo>`) or catalog alias
        id: String,
        /// Approve dangerous permissions (comma-separated allowed); repeatable
        #[arg(long = "approve", value_parser = parse_approve_specs)]
        approve: Vec<Vec<String>>,
        /// Approve every newly declared permission (non-interactive stdin only)
        #[arg(long)]
        yes: bool,
    },
    /// Roll back an OCI-installed module offline to its previous good digest
    Rollback { id: String },
    /// Garbage-collect unreferenced blobs from `<home>/blobs/sha256/`
    Gc,
    /// Switch an installed module on
    Enable {
        id: String,
        /// Approve dangerous permissions or channel overrides while enabling; repeatable
        #[arg(long = "approve", value_parser = parse_approve_specs)]
        approve: Vec<Vec<String>>,
    },
    /// Switch an installed module off, keeping its data
    Disable { id: String },
    /// Remove an installed module's code, keeping its data unless `--purge`
    Remove {
        id: String,
        /// Delete the module's data as well
        #[arg(long)]
        purge: bool,
    },
    /// Inspect a remote OCI bundle manifest & permissions without downloading layers
    Info {
        /// OCI reference or configured alias (e.g. `ride-std` or `ghcr.io/org/bundle`)
        spec: String,
    },
    /// Manage OCI registry mirrors in `<home>/config.json`
    Mirror {
        #[command(subcommand)]
        action: MirrorCommand,
    },
    /// Save credentials for an OCI registry in `<home>/registry-auth.json`
    Login {
        /// Registry host (e.g. `ghcr.io`)
        registry: String,
        /// Registry username (omit for token-only auth)
        #[arg(long, short)]
        username: Option<String>,
        /// Password or personal access token (reads interactively if omitted)
        #[arg(long, short)]
        token: Option<String>,
    },
    /// Remove saved credentials for an OCI registry
    Logout {
        /// Registry host (e.g. `ghcr.io`)
        registry: String,
    },
}

#[derive(Debug, Subcommand)]
enum MirrorCommand {
    /// List configured OCI registry mirrors
    List,
    /// Set a mirror prefix for an OCI registry (e.g. `ghcr.io` -> `https://ghcr.mirror.example`)
    Set { registry: String, mirror: String },
    /// Remove a configured OCI registry mirror
    Remove { registry: String },
}

fn parse_approval_token(raw: &str) -> Result<String, String> {
    Ok(permission_name(parse_permission(raw)?).to_string())
}

fn parse_approve_specs(spec: &str) -> Result<Vec<String>, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("approval specification cannot be empty".into());
    }
    let mut tokens = Vec::new();
    for part in trimmed.split(',') {
        let token = parse_approval_token(part.trim())?;
        if !tokens.contains(&token) {
            tokens.push(token);
        }
    }
    Ok(tokens)
}

fn flatten_approvals(specs: Vec<Vec<String>>) -> Vec<String> {
    let mut out = Vec::new();
    for group in specs {
        for token in group {
            if !out.contains(&token) {
                out.push(token);
            }
        }
    }
    out
}

impl BundleArgs {
    pub async fn run(self) -> Result<(), Box<dyn std::error::Error>> {
        // A session is signed with the key of the home the client was built
        // for, and the daemon verifies it with its own: pointing at a daemon
        // under another `--home` therefore means naming that home too.
        let paths = self.home.clone().map(RidePaths::new).unwrap_or_default();
        match &self.command {
            BundleCommand::Login {
                registry,
                username,
                token,
            } => {
                let secret = match token {
                    Some(t) => t.clone(),
                    None => rpassword::prompt_password(format!("Token/password for {registry}: "))?,
                };
                oci_auth::login(&paths, registry, username.as_deref(), &secret)?;
                println!("logged in to {registry}");
                return Ok(());
            }
            BundleCommand::Logout { registry } => {
                if oci_auth::logout(&paths, registry)? {
                    println!("removed credentials for {registry}");
                } else {
                    println!("no saved credentials for {registry}");
                }
                return Ok(());
            }
            BundleCommand::Mirror { action } => {
                run_mirror(&paths, action)?;
                return Ok(());
            }
            // Packing is a pure local filesystem operation: no daemon, no
            // session, so it runs before the client is built.
            BundleCommand::Pack { dir, output } => {
                return run_pack(dir, output.as_deref());
            }
            _ => {}
        }
        let catalog = load_catalog(&paths, Some(DEFAULT_CATALOG_JSON));
        let client = ride_kernel::http_client::for_home(self.url, &paths)?;
        run_daemon_command(self.command, &client, &catalog).await
    }
}

async fn run_daemon_command(
    command: BundleCommand,
    client: &KernelHttpClient,
    catalog: &BundleCatalogConfig,
) -> Result<(), Box<dyn std::error::Error>> {
    match command {
        BundleCommand::List => {
            print_bundles(&client.bundles().await?);
            Ok(())
        }
        BundleCommand::Info { spec } => {
            let resolved = resolve_bundle_alias(&spec, catalog);
            let preview = client.bundles_inspect_remote(&resolved).await?;
            print_preview(&preview);
            Ok(())
        }
        BundleCommand::Install {
            source,
            approve,
            yes,
            no_mount,
        } => {
            install(
                client,
                catalog,
                &source,
                flatten_approvals(approve),
                yes,
                no_mount,
            )
            .await
        }
        BundleCommand::Dev {
            source,
            approve,
            yes,
            interval_ms,
        } => {
            dev(
                client,
                catalog,
                &source,
                flatten_approvals(approve),
                yes,
                interval_ms,
            )
            .await
        }
        BundleCommand::Upgrade { id, approve, yes } => {
            upgrade(client, &id, flatten_approvals(approve), yes).await
        }
        BundleCommand::Rollback { id } => {
            print_report(&client.bundles_rollback(&id).await?);
            Ok(())
        }
        BundleCommand::Gc => {
            let gc = client.bundles_gc().await?;
            println!(
                "gc complete: removed {} blobs ({} bytes freed), kept {} blobs",
                gc.removed_blobs, gc.freed_bytes, gc.kept_blobs
            );
            Ok(())
        }
        BundleCommand::Enable { id, approve } => {
            let flat = flatten_approvals(approve);
            print_report(&client.bundles_set_enabled(&id, true, &flat).await?);
            Ok(())
        }
        BundleCommand::Disable { id } => {
            print_report(&client.bundles_set_enabled(&id, false, &[]).await?);
            Ok(())
        }
        BundleCommand::Remove { id, purge } => {
            let value = client.bundles_remove(&id, purge).await?;
            println!(
                "removed {}{}",
                value.get("removed").and_then(Value::as_str).unwrap_or(&id),
                if purge {
                    ", data and all"
                } else {
                    ", its data kept"
                }
            );
            Ok(())
        }
        BundleCommand::Login { .. }
        | BundleCommand::Logout { .. }
        | BundleCommand::Mirror { .. }
        | BundleCommand::Pack { .. } => unreachable!(),
    }
}

fn run_mirror(paths: &RidePaths, action: &MirrorCommand) -> Result<(), Box<dyn std::error::Error>> {
    match action {
        MirrorCommand::List => {
            let mirrors = oci_auth::load_mirrors(paths);
            if mirrors.is_empty() {
                println!("no OCI mirrors configured");
            } else {
                for (reg, mirror) in mirrors {
                    println!("{reg:<24} -> {mirror}");
                }
            }
        }
        MirrorCommand::Set { registry, mirror } => {
            let key = oci_auth::normalize_registry_key(registry)?;
            let target = mirror.trim();
            if target.is_empty() {
                return Err("mirror URL or host cannot be empty".into());
            }
            update_config_mirrors(paths, |map| {
                map.insert(key.clone(), Value::String(target.to_string()));
                true
            })?;
            println!("set mirror: {key} -> {target}");
        }
        MirrorCommand::Remove { registry } => {
            let key = oci_auth::normalize_registry_key(registry)?;
            let removed = update_config_mirrors(paths, |map| map.remove(&key).is_some())?;
            if removed {
                println!("removed mirror for {key}");
            } else {
                println!("no mirror configured for {key}");
            }
        }
    }
    Ok(())
}

fn update_config_mirrors(
    paths: &RidePaths,
    mutate: impl FnOnce(&mut serde_json::Map<String, Value>) -> bool,
) -> Result<bool, Box<dyn std::error::Error>> {
    let path = paths.config();
    let mut root = match std::fs::read_to_string(&path) {
        Ok(raw) => {
            let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
            serde_json::from_str::<Value>(stripped)?
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Value::Object(serde_json::Map::new())
        }
        Err(err) => return Err(err.into()),
    };
    let obj = root
        .as_object_mut()
        .ok_or_else(|| format!("{} must be a JSON object", path.display()))?;
    let mirrors_val = obj
        .entry("oci_mirrors")
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    let mirrors_map = mirrors_val
        .as_object_mut()
        .ok_or("`oci_mirrors` in config.json must be a JSON object")?;
    let changed = mutate(mirrors_map);
    if !changed {
        return Ok(false);
    }
    if mirrors_map.is_empty() {
        obj.remove("oci_mirrors");
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    std::fs::write(&tmp, format!("{}\n", serde_json::to_string_pretty(&root)?))?;
    if let Err(err) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(true)
}

fn run_pack(
    dir: &std::path::Path,
    output: Option<&std::path::Path>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (archive, manifest_digest) = pack_module_dir_to_oci_tar_with_digest(dir)?;
    let out = match output {
        Some(path) => path.to_path_buf(),
        None => {
            let raw = std::fs::read_to_string(dir.join("module.json"))?;
            let manifest = ModuleManifest::parse(&raw)?;
            std::path::PathBuf::from(format!("{}.oci.tar", storage_key(&manifest.id)))
        }
    };
    std::fs::write(&out, archive)?;
    println!("packed {} -> {}", dir.display(), out.display());
    println!("manifestDigest {manifest_digest}");
    Ok(())
}

async fn push_local_bundle(
    client: &KernelHttpClient,
    path: &std::path::Path,
    approve: &[String],
) -> Result<BundleReport, Box<dyn std::error::Error>> {
    let report =
        match prepare_local_install(path, ride_kernel::host::is_loopback(client.url()), true)? {
            LocalBundlePayload::Path(abs) => {
                client
                    .bundles_install_path(&abs.to_string_lossy(), approve)
                    .await?
            }
            LocalBundlePayload::Archive(archive) => {
                client.bundles_install(archive, approve).await?
            }
        };
    Ok(report)
}

async fn install(
    client: &KernelHttpClient,
    catalog: &BundleCatalogConfig,
    source: &str,
    mut approve: Vec<String>,
    yes: bool,
    no_mount: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let interactive = std::io::stdin().is_terminal();
    ensure_yes_flag(yes, interactive)?;
    if no_mount {
        approve.clear();
    }
    let ask_or_auto = !no_mount && approve.is_empty();
    let initial: &[String] = if ask_or_auto { &[] } else { &approve };
    let resolved_remote = resolve_bundle_alias(source, catalog);
    let report = if std::path::Path::new(source).exists() {
        push_local_bundle(client, std::path::Path::new(source), initial).await?
    } else if is_oci_spec(&resolved_remote) && interactive && ask_or_auto {
        let preview = client.bundles_inspect_remote(&resolved_remote).await?;
        print_preview(&preview);
        let pending_tokens = approval_tokens_from_pending(&preview.permissions);
        if !pending_tokens.is_empty() {
            let Some(preapproved) = prompt_approvals(
                "Download and grant permissions? [y=all, N=cancel] ",
                &pending_tokens,
            )?
            else {
                println!("cancelled");
                return Ok(());
            };
            let report = client
                .bundles_install_url(&resolved_remote, &preapproved)
                .await?;
            print_report(&report);
            return Ok(());
        }
        client
            .bundles_install_url(&resolved_remote, initial)
            .await?
    } else if is_oci_spec(&resolved_remote) {
        client
            .bundles_install_url(&resolved_remote, initial)
            .await?
    } else {
        return Err(format!(
            "`{source}` is not an existing file and not a valid OCI/URL package spec"
        )
        .into());
    };
    finish_approval(client, report, interactive, ask_or_auto, yes).await
}

fn snapshot_tree(
    root: &std::path::Path,
) -> std::collections::BTreeMap<std::path::PathBuf, (u64, u128)> {
    fn walk(
        root: &std::path::Path,
        dir: &std::path::Path,
        out: &mut std::collections::BTreeMap<std::path::PathBuf, (u64, u128)>,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let name = entry.file_name();
            if matches!(
                name.to_str(),
                Some(".git" | "node_modules" | "target" | ".determinism-check")
            ) {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                walk(root, &path, out);
            } else if meta.is_file() {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
                out.insert(rel, (meta.len(), mtime));
            }
        }
    }

    let mut out = std::collections::BTreeMap::new();
    if root.is_file() {
        if let Ok(meta) = std::fs::metadata(root) {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            out.insert(std::path::PathBuf::from("."), (meta.len(), mtime));
        }
        return out;
    }
    walk(root, root, &mut out);
    out
}

async fn dev(
    client: &KernelHttpClient,
    catalog: &BundleCatalogConfig,
    source: &str,
    approve: Vec<String>,
    yes: bool,
    interval_ms: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let source_path = std::path::Path::new(source);
    if !source_path.exists() {
        return Err(format!("`{source}` does not exist on disk").into());
    }
    install(client, catalog, source, approve.clone(), yes, false).await?;
    println!("watching {source} -> {} (Ctrl+C to stop)", client.url());
    let mut baseline = snapshot_tree(source_path);
    let period = std::time::Duration::from_millis(interval_ms.max(100));
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                println!("stopped watching {source}");
                return Ok(());
            }
            _ = tokio::time::sleep(period) => {}
        }
        let next = snapshot_tree(source_path);
        if next == baseline {
            continue;
        }
        let mut settled = next;
        for _ in 0..5 {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let probe = snapshot_tree(source_path);
            if probe == settled {
                break;
            }
            settled = probe;
        }
        baseline = settled;
        let started = std::time::Instant::now();
        match push_local_bundle(client, source_path, &approve).await {
            Ok(report) => {
                let ms = started.elapsed().as_millis();
                print!("[{ms}ms] reloaded ");
                print_report(&report);
            }
            Err(err) => {
                eprintln!("[error] reload {source} failed: {err}");
            }
        }
    }
}

async fn upgrade(
    client: &KernelHttpClient,
    id: &str,
    approve: Vec<String>,
    yes: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let interactive = std::io::stdin().is_terminal();
    ensure_yes_flag(yes, interactive)?;
    let ask_or_auto = approve.is_empty();
    let report = client.bundles_upgrade(id, &approve).await?;
    finish_approval(client, report, interactive, ask_or_auto, yes).await
}

fn approval_tokens_from_pending(pending: &[DangerousPermission]) -> Vec<String> {
    pending
        .iter()
        .map(|p| permission_name(*p).to_string())
        .collect()
}

fn prompt_approvals(
    prompt: &str,
    tokens: &[String],
) -> Result<Option<Vec<String>>, Box<dyn std::error::Error>> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    match answer.trim() {
        "y" | "Y" | "yes" => Ok(Some(tokens.to_vec())),
        _ => Ok(None),
    }
}

fn print_pending(pending: &[DangerousPermission]) {
    if !pending.is_empty() {
        let names: Vec<&str> = pending.iter().map(|p| permission_name(*p)).collect();
        println!("    permissions: {}", names.join(", "));
        for permission in pending {
            println!(
                "      {:<10} {}",
                permission_name(*permission),
                describe_permission(*permission)
            );
        }
    }
}

fn ensure_yes_flag(yes: bool, interactive: bool) -> Result<(), Box<dyn std::error::Error>> {
    if yes && interactive {
        return Err(
            "`--yes` approves every declared permission; run it with a non-interactive stdin, or name them with `--approve`"
                .into(),
        );
    }
    Ok(())
}

fn find_dep_bundle<'a>(dep: &PackageDependency, all: &'a [BundleView]) -> Option<&'a BundleView> {
    match dep {
        PackageDependency::Interface {
            interface,
            default_impl,
            ..
        } => all
            .iter()
            .find(|b| {
                b.provides
                    .iter()
                    .any(|p| p.rsplit_once('@').map_or(p.as_str(), |(name, _)| name) == interface)
            })
            .or_else(|| {
                default_impl
                    .as_deref()
                    .and_then(|id| all.iter().find(|b| b.id == id))
            }),
        PackageDependency::Package { package, .. } => all.iter().find(|b| b.id == *package),
    }
}

fn collect_pending_dependencies(root_id: &str, all: &[BundleView]) -> Vec<BundleView> {
    let Some(root) = all.iter().find(|b| b.id == root_id) else {
        return Vec::new();
    };
    let mut queue = std::collections::VecDeque::from([root]);
    let mut visited = std::collections::HashSet::from([root.id.clone()]);
    let mut pending = Vec::new();
    while let Some(cur) = queue.pop_front() {
        for dep in &cur.dependencies {
            let Some(child) = find_dep_bundle(dep, all) else {
                continue;
            };
            if !visited.insert(child.id.clone()) {
                continue;
            }
            if !child.pending_permissions.is_empty() {
                pending.push(child.clone());
            }
            queue.push_back(child);
        }
    }
    pending
}

async fn approve_or_print_pending(
    client: &KernelHttpClient,
    id: &str,
    version: &str,
    pending: &[DangerousPermission],
    interactive: bool,
    ask_or_auto: bool,
    yes: bool,
) -> Result<Option<BundleReport>, Box<dyn std::error::Error>> {
    if pending.is_empty() {
        return Ok(None);
    }
    let all = approval_tokens_from_pending(pending);
    if ask_or_auto && interactive {
        println!("{id} {version} has pending approvals:");
        print_pending(pending);
        if let Some(selected) =
            prompt_approvals("Grant these? Unapproved modules stay off. [y/N] ", &all)?
        {
            return Ok(Some(client.bundles_set_enabled(id, true, &selected).await?));
        }
        return Ok(None);
    }
    if ask_or_auto && yes {
        eprintln!("approving without asking: {}", all.join(" "));
        return Ok(Some(client.bundles_set_enabled(id, true, &all).await?));
    }
    println!("{id} {version} has pending dependency approvals:");
    print_pending(pending);
    if let Some(token) = pending.first().map(|p| permission_name(*p)) {
        println!("  `ride bundle enable {id} --approve {token}`");
    }
    Ok(None)
}

async fn finish_approval(
    client: &KernelHttpClient,
    report: BundleReport,
    interactive: bool,
    ask_or_auto: bool,
    yes: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let report = if !report.pending.is_empty() && ask_or_auto {
        approve_or_print_pending(
            client,
            &report.id,
            &report.version,
            &report.pending,
            interactive,
            ask_or_auto,
            yes,
        )
        .await?
        .unwrap_or(report)
    } else {
        report
    };
    print_report(&report);
    if let Ok(all) = client.bundles().await {
        for dep in collect_pending_dependencies(&report.id, &all) {
            if let Some(dep_report) = approve_or_print_pending(
                client,
                &dep.id,
                &dep.version,
                &dep.pending_permissions,
                interactive,
                ask_or_auto,
                yes,
            )
            .await?
            {
                print_report(&dep_report);
            }
        }
    }
    Ok(())
}

fn print_preview(preview: &RemoteBundlePreview) {
    println!(
        "{} {} (protocol {}, {}, signed: {}{})",
        preview.id,
        preview.version,
        preview.protocol,
        preview.digest,
        if preview.signed { "yes" } else { "no" },
        if preview.is_meta {
            ", meta-package"
        } else {
            ""
        }
    );
    if !preview.provides.is_empty() {
        println!("  provides: {}", preview.provides.join(", "));
    }
    println!(
        "  layers: {} total ({} bytes), {} to download ({} bytes)",
        preview.layer_count,
        preview.total_layer_bytes,
        preview.missing_layer_count,
        preview.missing_layer_bytes
    );
    if !preview.permissions.is_empty() {
        println!("  declared approvals:");
        print_pending(&preview.permissions);
    }
}

fn print_report(report: &BundleReport) {
    println!(
        "{} {}: {}",
        report.id,
        report.version,
        if let Some(err) = &report.last_error {
            format!("enabled, runtime error: {err}")
        } else if report.enabled {
            "running".to_string()
        } else {
            "installed, not running".to_string()
        }
    );
    if !report.pending.is_empty() {
        println!("  waiting for approval:");
        print_pending(&report.pending);
        if let Some(token) = report.pending.first().map(|p| permission_name(*p)) {
            println!("  `ride bundle enable {} --approve {token}`", report.id);
        }
    }
    for warning in &report.warnings {
        println!("  warning: {warning}");
    }
}

fn format_dep(dep: &PackageDependency) -> String {
    match dep {
        PackageDependency::Interface {
            interface, version, ..
        } => format!("interface:{interface}@{version}"),
        PackageDependency::Package {
            package, version, ..
        } => match version {
            Some(v) => format!("{package}@{v}"),
            None => package.clone(),
        },
    }
}

fn print_bundles(bundles: &[BundleView]) {
    if bundles.is_empty() {
        println!("no bundles installed");
        return;
    }
    let format_perms = |list: &[DangerousPermission]| {
        if list.is_empty() {
            "none".to_string()
        } else {
            list.iter()
                .map(|p| permission_name(*p))
                .collect::<Vec<_>>()
                .join(",")
        }
    };
    for bundle in bundles {
        let status = if bundle.disabled {
            "disabled"
        } else if bundle.enabled {
            if bundle.is_meta {
                "meta (enabled)"
            } else {
                "enabled"
            }
        } else if !bundle.pending_permissions.is_empty() {
            "pending"
        } else {
            "disabled"
        };
        println!("{:<40} {:<10} {status}", bundle.id, bundle.version);
        if !bundle.provides.is_empty() {
            println!("  provides: {}", bundle.provides.join(", "));
        }
        if !bundle.dependencies.is_empty() {
            let deps: Vec<String> = bundle.dependencies.iter().map(format_dep).collect();
            println!("  dependencies: {}", deps.join(", "));
        }
        if !bundle.approved_permissions.is_empty() || !bundle.pending_permissions.is_empty() {
            println!(
                "  permissions: approved: {} pending: {}",
                format_perms(&bundle.approved_permissions),
                format_perms(&bundle.pending_permissions)
            );
        }
        if !bundle.pending_permissions.is_empty() {
            println!("  waiting for approval:");
            print_pending(&bundle.pending_permissions);
        }
        match &bundle.source {
            BundleSource::Oci {
                reference,
                digest,
                last_good_digest,
                ..
            } => {
                let label = if reference.is_empty() {
                    "local"
                } else {
                    reference.as_str()
                };
                let short = digest.get(..19).unwrap_or(digest);
                match last_good_digest {
                    Some(prev) => {
                        let prev_short = prev.get(..19).unwrap_or(prev);
                        println!("  source: oci {label} ({short}, rollback: {prev_short})");
                    }
                    None => println!("  source: oci {label} ({short})"),
                }
            }
            BundleSource::Binary => {}
        }
        if let Some(error) = &bundle.last_error {
            println!("  last error: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_permission_a_manifest_could_declare_is_accepted() {
        for name in ["host_fs", "host_exec", "host_env"] {
            let perms = parse_approve_specs(name).expect("approve parses");
            assert_eq!(perms, vec![name]);
        }
        assert!(parse_approve_specs("").is_err());
        assert!(parse_approve_specs("host_disk").is_err());
        assert!(parse_approve_specs("ghcr.io/sheason2019/ride-api/provider#stream").is_err());
        assert_eq!(
            parse_approve_specs("host_fs,host_exec").expect("multi"),
            vec!["host_fs", "host_exec"]
        );
    }

    #[test]
    fn pending_is_read_from_the_report_without_inventing_any() {
        let report: BundleReport = serde_json::from_value(serde_json::json!({
            "id": "local/hello-bundle",
            "version": "0.1.0",
            "installed": true,
            "enabled": false,
            "pending": ["host_fs", "host_exec"],
            "warnings": [],
        }))
        .expect("report decodes");
        assert_eq!(
            report.pending,
            vec![DangerousPermission::HostFs, DangerousPermission::HostExec]
        );
        let empty: BundleReport = serde_json::from_value(serde_json::json!({
            "id": "local/x",
            "version": "0.1.0",
            "installed": true,
            "enabled": true,
            "warnings": [],
        }))
        .expect("empty report decodes");
        assert!(empty.pending.is_empty());
    }

    #[test]
    fn cli_parses_remote_install_and_upgrade_subcommands() {
        use clap::Parser;

        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            bundle: BundleArgs,
        }

        let parsed = Cli::try_parse_from([
            "ride-bundle",
            "install",
            "owner/repo@v0.1.0",
            "--approve",
            "host_exec",
        ])
        .expect("parses install");
        assert!(matches!(
            parsed.bundle.command,
            BundleCommand::Install { source, approve, .. }
                if source == "owner/repo@v0.1.0"
                    && approve == vec![vec!["host_exec".to_string()]]
        ));

        let module_enable = Cli::try_parse_from([
            "ride-bundle",
            "enable",
            "local/persona",
            "--approve",
            "host_fs",
        ])
        .expect("parses module enable");
        assert!(matches!(
            module_enable.bundle.command,
            BundleCommand::Enable { id, approve }
                if id == "local/persona" && approve == vec![vec!["host_fs".to_string()]]
        ));
        let module_disable = Cli::try_parse_from(["ride-bundle", "disable", "local/persona"])
            .expect("parses module disable");
        assert!(matches!(
            module_disable.bundle.command,
            BundleCommand::Disable { id } if id == "local/persona"
        ));

        let pack = Cli::try_parse_from(["ride-bundle", "pack", "./my-mod", "-o", "out.oci.tar"])
            .expect("parses pack");
        assert!(matches!(
            pack.bundle.command,
            BundleCommand::Pack { dir, output }
                if dir.as_path() == std::path::Path::new("./my-mod")
                    && output.as_deref() == Some(std::path::Path::new("out.oci.tar"))
        ));

        let dev_cmd =
            Cli::try_parse_from(["ride-bundle", "dev", "./my-mod", "--interval-ms", "200"])
                .expect("parses dev");
        assert!(matches!(
            dev_cmd.bundle.command,
            BundleCommand::Dev { source, interval_ms: 200, .. } if source == "./my-mod"
        ));

        let upgrade = Cli::try_parse_from(["ride-bundle", "upgrade", "local/persona"])
            .expect("parses upgrade");
        assert!(matches!(
            upgrade.bundle.command,
            BundleCommand::Upgrade { id, .. } if id == "local/persona"
        ));

        let mirror_set = Cli::try_parse_from([
            "ride-bundle",
            "mirror",
            "set",
            "ghcr.io",
            "https://mirror.example/ghcr",
        ])
        .expect("parses mirror set");
        assert!(matches!(
            mirror_set.bundle.command,
            BundleCommand::Mirror {
                action: MirrorCommand::Set { registry, mirror }
            } if registry == "ghcr.io" && mirror == "https://mirror.example/ghcr"
        ));
    }

    #[test]
    fn mirror_subcommand_roundtrips_config_json() {
        let dir = std::env::temp_dir().join(format!(
            "ride-cli-mirror-test-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = RidePaths::new(&dir);
        run_mirror(
            &paths,
            &MirrorCommand::Set {
                registry: "https://ghcr.io/org".into(),
                mirror: "https://ghcr.mirror.example".into(),
            },
        )
        .unwrap();
        let loaded = oci_auth::load_mirrors(&paths);
        assert_eq!(
            loaded.get("ghcr.io").map(String::as_str),
            Some("https://ghcr.mirror.example")
        );
        run_mirror(
            &paths,
            &MirrorCommand::Remove {
                registry: "ghcr.io".into(),
            },
        )
        .unwrap();
        assert!(oci_auth::load_mirrors(&paths).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_tree_detects_edits_and_ignores_build_artifacts() {
        let dir = std::env::temp_dir().join(format!("ride-cli-snap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("ui")).unwrap();
        std::fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
        std::fs::write(dir.join("module.json"), "{}").unwrap();
        std::fs::write(dir.join("ui/entry.js"), "v1").unwrap();
        std::fs::write(dir.join("node_modules/pkg/ignored.js"), "x").unwrap();

        let first = snapshot_tree(&dir);
        assert_eq!(first.len(), 2);

        std::fs::write(dir.join("ui/entry.js"), "v2-updated").unwrap();
        let second = snapshot_tree(&dir);
        assert_ne!(first, second);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
