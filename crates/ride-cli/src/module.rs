//! `ride module …`: install, switch, and remove code modules from a terminal.
//!
//! This is the primary door for the install surface, because it is the one
//! place that can ask a question and wait for an answer: a module that declares
//! `host/kernel:fs` must be approved item by item, and approval is the user's, not a
//! default. The `/module` slash command reaches the same endpoints from inside
//! a conversation; the CLI is what covers the case where no conversation is
//! open.
//!
//! Every call goes through the central (`ZenohRpc`), never to a port
//! directly: the central's routing, authentication, and reconnection are what a
//! peer here already has.

#[path = "module_authoring.rs"]
mod authoring;
#[path = "module_permissions.rs"]
mod permissions;

use std::io::{IsTerminal, Write};

use clap::{Args, Subcommand};
use ride_kernel::module::{
    LocalModulePayload, ModuleReport, ModuleSource, ModuleView, RemoteModulePreview, is_oci_spec,
    oci_auth, pack_module_dir_to_oci_tar_with_digest_and_cache, prepare_local_install,
};
use ride_kernel::permissions::resolve_channel_definition;
use ride_kernel::{
    ModuleRpcExt, PackageDependency, PermissionDecision, PermissionDefinitionView,
    PermissionRpcExt, RidePaths, ZenohRpc,
};
use serde_json::Value;

use permissions::{GrantDecisionArg, RuntimeDecisionArg, run_permissions};

pub(crate) fn module_authoring_skill_url() -> String {
    format!(
        "{}/raw/main/.agents/skills/ride-module-authoring/SKILL.md",
        ride_kernel::REPO_URL
    )
}

fn module_after_help() -> String {
    format!(
        "Module Authoring Guide (for developers and Agents):\n  {}",
        module_authoring_skill_url()
    )
}

#[derive(Debug, Args)]
#[command(after_help = module_after_help())]
pub struct ModuleArgs {
    /// Central to talk to [default: this machine's, or 127.0.0.1:17433]
    #[arg(long, global = true, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    url: Option<String>,

    /// That central's workspace home, when it is not `~/.ride`. A session is
    /// signed with this home's key, so a central started with `--home` needs its
    /// own home here to be talked to at all
    #[arg(long, global = true)]
    home: Option<std::path::PathBuf>,

    #[command(subcommand)]
    command: ModuleCommand,
}

#[derive(Debug, Subcommand)]
enum ModuleCommand {
    /// Every installed module, and whether it is running
    List,
    /// Install (or upgrade) a code module package from an OCI reference, an OCI layout directory, a plain module directory, or a `.oci.tar` / `.oci.tar.gz` file
    Install {
        /// OCI reference (`ghcr.io/org/mod`, `owner/repo[:tag|@sha256:<digest>]`), local OCI layout directory, plain module directory with `module.json` (packed automatically), or `.oci.tar` / `.oci.tar.gz` file
        source: String,
        /// Approve channel permissions (slash-delimited channel path, e.g. `kernel/host/fs`; comma-separated allowed); repeatable
        #[arg(long = "approve", value_parser = parse_approve_specs)]
        approve: Vec<Vec<String>>,
        /// Approve every declared permission without prompting (requires non-interactive stdin such as CI/scripts; interactive terminals must omit `--yes` or pass `--approve`)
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
        /// Approve channel permissions (slash-delimited channel path, e.g. `kernel/host/fs`; comma-separated allowed); repeatable
        #[arg(long = "approve", value_parser = parse_approve_specs)]
        approve: Vec<Vec<String>>,
        /// Approve every declared permission on initial install without prompting (requires non-interactive stdin)
        #[arg(long)]
        yes: bool,
        /// Polling interval in milliseconds
        #[arg(long, default_value_t = 300)]
        interval_ms: u64,
    },
    /// Validate a local module directory offline (and optionally check Central conflicts)
    Check(authoring::CheckArgs),
    /// Pull and cache external `oci://` AsyncAPI schema references declared in `module.json`
    PullDeps(authoring::PullDepsArgs),
    /// Compile/bundle a local `module.json` (resolving relative and `oci://` `$ref`s) into a complete self-contained manifest
    Bundle(authoring::BundleArgs),
    /// Print the complete self-contained `module.json` of an installed module on Central or a remote `oci://` module
    Manifest(authoring::ManifestArgs),
    /// Probe a mounted module's bus receive channel or loopback HTTP route on Central
    Probe(authoring::ProbeArgs),
    /// Read a mounted module's runtime log and Central mount diagnostics
    Logs(authoring::LogsArgs),
    /// Export an installed module's `module.json` and UTF-8 assets into a local directory (binary files like `.wasm` are skipped)
    Export(authoring::ExportArgs),
    /// Pack a plain module directory (`module.json` + optional assets + wasm) into an OCI tar archive
    Pack {
        /// Plain module directory to pack
        dir: std::path::PathBuf,
        /// Output `.oci.tar` path [default: `<storage-key>.oci.tar` in the current directory]
        #[arg(short, long)]
        output: Option<std::path::PathBuf>,
    },
    /// Upgrade installed modules from subscribed OCI candidate catalogs
    Upgrade {
        /// Skip refreshing subscribed catalogs before upgrading (use local cache)
        #[arg(long)]
        no_refresh: bool,
    },
    /// Roll back an OCI-installed module offline to its previous good digest
    Rollback { id: String },
    /// Garbage-collect unreferenced blobs from `<home>/blobs/sha256/`
    Gc,
    /// Switch an installed module on
    Enable {
        id: String,
        /// Approve channel permissions (e.g. `kernel/host/fs`) while enabling; repeatable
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
    /// Inspect pending runtime permission prompts and module permission grants
    Permissions {
        /// Optional module ID to filter by
        id: Option<String>,
    },
    /// Set a persisted permission grant (`allow`, `ask`, or `deny`) for an installed module
    Grant {
        /// Target module ID
        id: String,
        /// Canonical channel permission path (e.g. `kernel/host/fs`, `agent/session/api`)
        #[arg(value_parser = parse_approval_token)]
        permission: String,
        /// Grant decision
        #[arg(value_enum)]
        decision: GrantDecisionArg,
    },
    /// Resolve a pending runtime permission prompt
    Approve {
        /// Pending approval request ID (from `ride module permissions`)
        request_id: String,
        /// Approval decision (`allow-once`, `allow-always`, `deny-once`, `deny-always`)
        #[arg(value_enum)]
        decision: RuntimeDecisionArg,
    },
    /// Inspect a remote OCI module manifest & permissions without downloading layers
    Info {
        /// OCI reference (e.g. `ghcr.io/org/module` or `owner/repo`)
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
    /// Subscribe to OCI candidate catalogs, browse available modules, and batch-install
    Candidate {
        #[command(subcommand)]
        action: crate::candidate::CandidateCommand,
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
    let token = ride_kernel::identity::parse_channel_pattern(raw)?;
    if token.starts_with("host/") && token.contains(':') {
        return Err(format!(
            "legacy permission token `{token}` is no longer supported; use slash-delimited channel paths like `kernel/host/fs`"
        ));
    }
    Ok(token)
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

/// Watch parameters returned by `ride module dev` after initial install so
/// `cli.rs` can launch `live::dev_push_loop` without a `module <-> live` cycle.
pub struct DevWatch {
    pub peer: ZenohRpc,
    pub paths: RidePaths,
    pub source: String,
    pub approve: Vec<String>,
    pub interval_ms: u64,
}

impl ModuleArgs {
    pub async fn run(self) -> Result<Option<DevWatch>, Box<dyn std::error::Error>> {
        // A session is signed with the key of the home the peer was built
        // for, and the central verifies it with its own: pointing at a central
        // under another `--home` therefore means naming that home too.
        let paths = self.home.clone().map(RidePaths::new).unwrap_or_default();
        match &self.command {
            ModuleCommand::Login {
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
                return Ok(None);
            }
            ModuleCommand::Logout { registry } => {
                if oci_auth::logout(&paths, registry)? {
                    println!("removed credentials for {registry}");
                } else {
                    println!("no saved credentials for {registry}");
                }
                return Ok(None);
            }
            ModuleCommand::Mirror { action } => {
                run_mirror(&paths, action)?;
                return Ok(None);
            }
            // Pure local/offline commands run before building a Central peer.
            ModuleCommand::Check(args) if !args.online => {
                authoring::run_check(&paths, args, None).await?;
                return Ok(None);
            }
            ModuleCommand::PullDeps(args) => {
                authoring::run_pull_deps(&paths, args).await?;
                return Ok(None);
            }
            ModuleCommand::Bundle(args) => {
                authoring::run_bundle(&paths, args).await?;
                return Ok(None);
            }
            ModuleCommand::Manifest(args) if args.id.trim().starts_with("oci://") => {
                authoring::run_manifest(&paths, args, None).await?;
                return Ok(None);
            }
            ModuleCommand::Pack { dir, output } => {
                authoring::run_pack(&paths, dir, output.as_deref()).await?;
                return Ok(None);
            }
            ModuleCommand::Candidate { action }
                if crate::candidate::run_local_if_offline(action)? =>
            {
                return Ok(None);
            }
            _ => {}
        }
        let peer = ride_kernel::ZenohRpc::for_home(self.url, &paths)?;
        run_central_command(self.command, peer, &paths).await
    }
}

async fn run_central_command(
    command: ModuleCommand,
    peer: ZenohRpc,
    paths: &RidePaths,
) -> Result<Option<DevWatch>, Box<dyn std::error::Error>> {
    match command {
        ModuleCommand::List => {
            print_modules(&peer.list().await?);
            Ok(None)
        }
        ModuleCommand::Info { spec } => {
            let preview = peer.inspect_remote(spec.trim()).await?;
            let defs = peer.list_permission_definitions().await.unwrap_or_default();
            print_preview(&preview, &defs);
            Ok(None)
        }
        ModuleCommand::Install {
            source,
            approve,
            yes,
            no_mount,
        } => {
            install(
                &peer,
                paths,
                &source,
                flatten_approvals(approve),
                yes,
                no_mount,
            )
            .await?;
            Ok(None)
        }
        ModuleCommand::Dev {
            source,
            approve,
            yes,
            interval_ms,
        } => {
            let flat = flatten_approvals(approve);
            let source_path = std::path::Path::new(&source);
            if !source_path.exists() {
                return Err(format!("`{source}` does not exist on disk").into());
            }
            install(&peer, paths, &source, flat.clone(), yes, false).await?;
            Ok(Some(DevWatch {
                peer,
                paths: paths.clone(),
                source,
                approve: flat,
                interval_ms,
            }))
        }
        ModuleCommand::Upgrade { no_refresh } => {
            upgrade(&peer, !no_refresh).await?;
            Ok(None)
        }
        ModuleCommand::Rollback { id } => {
            print_report(&peer.rollback(&id).await?);
            Ok(None)
        }
        ModuleCommand::Gc => {
            let gc = peer.gc().await?;
            println!(
                "gc complete: removed {} blobs ({} bytes freed), kept {} blobs",
                gc.removed_blobs, gc.freed_bytes, gc.kept_blobs
            );
            Ok(None)
        }
        ModuleCommand::Enable { id, approve } => {
            let flat = flatten_approvals(approve);
            print_report(&peer.set_enabled(&id, true, &flat).await?);
            Ok(None)
        }
        ModuleCommand::Disable { id } => {
            print_report(&peer.set_enabled(&id, false, &[]).await?);
            Ok(None)
        }
        ModuleCommand::Remove { id, purge } => {
            let value = peer.remove(&id, purge).await?;
            println!(
                "removed {}{}",
                value.get("removed").and_then(Value::as_str).unwrap_or(&id),
                if purge {
                    ", data and all"
                } else {
                    ", its data kept"
                }
            );
            Ok(None)
        }
        ModuleCommand::Permissions { id } => {
            run_permissions(&peer, id.as_deref()).await?;
            Ok(None)
        }
        ModuleCommand::Grant {
            id,
            permission,
            decision,
        } => {
            let report = peer
                .set_permission_grant(&id, &permission, decision.into())
                .await?;
            print_report(&report);
            Ok(None)
        }
        ModuleCommand::Approve {
            request_id,
            decision,
        } => {
            let resolved = peer
                .resolve_permission(&request_id, decision.into())
                .await?;
            if resolved {
                println!("resolved permission request `{request_id}`");
            } else {
                println!("no pending permission request `{request_id}`");
            }
            Ok(None)
        }
        ModuleCommand::Candidate { action } => {
            crate::candidate::run_central_candidate(action, &peer).await?;
            Ok(None)
        }
        ModuleCommand::Check(args) => {
            authoring::run_check(paths, &args, Some(&peer)).await?;
            Ok(None)
        }
        ModuleCommand::Manifest(args) => {
            authoring::run_manifest(paths, &args, Some(&peer)).await?;
            Ok(None)
        }
        ModuleCommand::Probe(args) => {
            authoring::run_probe(&args, &peer).await?;
            Ok(None)
        }
        ModuleCommand::Logs(args) => {
            authoring::run_logs(&args, &peer).await?;
            Ok(None)
        }
        ModuleCommand::Export(args) => {
            authoring::run_export(&args, &peer).await?;
            Ok(None)
        }
        ModuleCommand::Login { .. }
        | ModuleCommand::Logout { .. }
        | ModuleCommand::Mirror { .. }
        | ModuleCommand::PullDeps(_)
        | ModuleCommand::Bundle(_)
        | ModuleCommand::Pack { .. } => unreachable!(),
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
    let changed = ride_kernel::update_config_object(&path, |obj| {
        let mirrors_val = obj
            .entry("oci_mirrors")
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        let mirrors_map = mirrors_val
            .as_object_mut()
            .ok_or("`oci_mirrors` in config.json must be a JSON object")?;
        let changed = mutate(mirrors_map);
        if changed && mirrors_map.is_empty() {
            obj.remove("oci_mirrors");
        }
        Ok((changed, changed))
    })?;
    Ok(changed)
}

pub(crate) async fn push_local_module(
    peer: &ZenohRpc,
    paths: &RidePaths,
    path: &std::path::Path,
    approve: &[String],
) -> Result<ModuleReport, Box<dyn std::error::Error>> {
    if path.is_dir()
        && !ride_kernel::module::is_oci_layout_path(path)
        && path.join("module.json").is_file()
    {
        authoring::ensure_dir_oci_deps(paths, path, false).await?;
        let (archive, _) = pack_module_dir_to_oci_tar_with_digest_and_cache(
            path,
            Some(&paths.asyncapi_oci_cache()),
        )?;
        return Ok(peer.install(archive, approve).await?);
    }
    let report = match prepare_local_install(
        path,
        ride_kernel::locator_is_loopback(peer.locator()),
        false,
    )? {
        LocalModulePayload::Path(abs) => peer.install_path(&abs.to_string_lossy(), approve).await?,
        LocalModulePayload::Archive(archive) => peer.install(archive, approve).await?,
    };
    Ok(report)
}

async fn install(
    peer: &ZenohRpc,
    paths: &RidePaths,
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
    let trimmed = source.trim();
    let report = if std::path::Path::new(source).exists() {
        push_local_module(peer, paths, std::path::Path::new(source), initial).await?
    } else if is_oci_spec(trimmed) && interactive && ask_or_auto {
        let preview = peer.inspect_remote(trimmed).await?;
        let defs = peer.list_permission_definitions().await.unwrap_or_default();
        print_preview(&preview, &defs);
        if !preview.permissions.is_empty() {
            let Some(preapproved) = prompt_approvals(
                "Download and grant permissions? [y=all, N=cancel] ",
                &preview.permissions,
            )?
            else {
                println!("cancelled");
                return Ok(());
            };
            let report = peer.install_url(trimmed, &preapproved).await?;
            print_report(&report);
            return Ok(());
        }
        peer.install_url(trimmed, initial).await?
    } else if is_oci_spec(trimmed) {
        peer.install_url(trimmed, initial).await?
    } else {
        return Err(
            format!("`{source}` is not an existing file and not a valid OCI package spec").into(),
        );
    };
    finish_approval(peer, report, interactive, ask_or_auto, yes).await
}

async fn upgrade(peer: &ZenohRpc, refresh: bool) -> Result<(), Box<dyn std::error::Error>> {
    let report = peer.candidate_upgrade(refresh).await?;
    if report.results.is_empty() {
        println!("all subscribed modules are up to date");
        return Ok(());
    }
    crate::candidate::print_batch_report(&report);
    if report.failed > 0 {
        return Err(format!(
            "catalog upgrade completed with {} failure(s) ({} succeeded)",
            report.failed, report.succeeded
        )
        .into());
    }
    Ok(())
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

fn print_pending(pending: &[String], defs: &[PermissionDefinitionView]) {
    if !pending.is_empty() {
        println!("    permissions: {}", pending.join(", "));
        for permission in pending {
            match resolve_channel_definition(permission, defs) {
                Some(def) if !def.description.is_empty() => {
                    println!("      {permission:<36} {}", def.description);
                }
                _ => {
                    println!("      {permission}");
                }
            }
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

fn find_dep_module<'a>(dep: &PackageDependency, all: &'a [ModuleView]) -> Option<&'a ModuleView> {
    all.iter().find(|b| b.id == dep.package)
}

fn collect_pending_dependencies(root_id: &str, all: &[ModuleView]) -> Vec<ModuleView> {
    let Some(root) = all.iter().find(|b| b.id == root_id) else {
        return Vec::new();
    };
    let mut queue = std::collections::VecDeque::from([root]);
    let mut visited = std::collections::HashSet::from([root.id.clone()]);
    let mut pending = Vec::new();
    while let Some(cur) = queue.pop_front() {
        for dep in &cur.dependencies {
            let Some(child) = find_dep_module(dep, all) else {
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

#[derive(Clone, Copy)]
enum ApproveMode {
    PrintOnly,
    Prompt,
    Auto,
}

async fn approve_or_print_pending(
    peer: &ZenohRpc,
    id: &str,
    version: &str,
    pending: &[String],
    defs: &[PermissionDefinitionView],
    mode: ApproveMode,
) -> Result<Option<ModuleReport>, Box<dyn std::error::Error>> {
    if pending.is_empty() {
        return Ok(None);
    }
    match mode {
        ApproveMode::Prompt => {
            println!("{id} {version} has pending approvals:");
            print_pending(pending, defs);
            if let Some(selected) =
                prompt_approvals("Grant these? Unapproved modules stay off. [y/N] ", pending)?
            {
                return Ok(Some(peer.set_enabled(id, true, &selected).await?));
            }
            Ok(None)
        }
        ApproveMode::Auto => {
            eprintln!("approving without asking: {}", pending.join(" "));
            Ok(Some(peer.set_enabled(id, true, pending).await?))
        }
        ApproveMode::PrintOnly => {
            println!("{id} {version} has pending dependency approvals:");
            print_pending(pending, defs);
            if let Some(token) = pending.first() {
                println!("  `ride module enable {id} --approve {token}`");
            }
            Ok(None)
        }
    }
}

async fn finish_approval(
    peer: &ZenohRpc,
    report: ModuleReport,
    interactive: bool,
    ask_or_auto: bool,
    yes: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let defs = peer.list_permission_definitions().await.unwrap_or_default();
    let mode = if !ask_or_auto {
        ApproveMode::PrintOnly
    } else if interactive {
        ApproveMode::Prompt
    } else if yes {
        ApproveMode::Auto
    } else {
        ApproveMode::PrintOnly
    };
    let report = if !report.pending.is_empty() && ask_or_auto {
        approve_or_print_pending(
            peer,
            &report.id,
            &report.version,
            &report.pending,
            &defs,
            mode,
        )
        .await?
        .unwrap_or(report)
    } else {
        report
    };
    print_report_with_defs(&report, &defs);
    if let Ok(all) = peer.list().await {
        for dep in collect_pending_dependencies(&report.id, &all) {
            if let Some(dep_report) = approve_or_print_pending(
                peer,
                &dep.id,
                &dep.version,
                &dep.pending_permissions,
                &defs,
                mode,
            )
            .await?
            {
                print_report_with_defs(&dep_report, &defs);
            }
        }
    }
    Ok(())
}

fn format_shells(shells: &std::collections::BTreeMap<String, String>) -> String {
    shells
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn print_preview(preview: &RemoteModulePreview, defs: &[PermissionDefinitionView]) {
    println!(
        "{} {} (protocol {}, {}{})",
        preview.id,
        preview.version,
        preview.protocol,
        preview.digest,
        if preview.is_meta {
            ", meta-package"
        } else {
            ""
        }
    );
    println!(
        "  layers: {} total ({} bytes), {} to download ({} bytes)",
        preview.layer_count,
        preview.total_layer_bytes,
        preview.missing_layer_count,
        preview.missing_layer_bytes
    );
    if !preview.shells.is_empty() {
        println!("  shells: {}", format_shells(&preview.shells));
    }
    if !preview.defines.is_empty() {
        println!("  defines channels:");
        for def in &preview.defines {
            println!(
                "    {} ({:?}, default={:?}) — {}",
                def.id, def.mode, def.default_permission, def.description
            );
        }
    }
    if !preview.provides_channels.is_empty() {
        println!(
            "  provides channels: {}",
            preview.provides_channels.join(", ")
        );
    }
    if !preview.permissions.is_empty() {
        println!("  install-time approvals required:");
        print_pending(&preview.permissions, defs);
    }
}

pub(crate) fn print_report(report: &ModuleReport) {
    print_report_with_defs(report, &[]);
}

fn print_report_with_defs(report: &ModuleReport, defs: &[PermissionDefinitionView]) {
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
        print_pending(&report.pending, defs);
        if let Some(token) = report.pending.first() {
            println!("  `ride module enable {} --approve {token}`", report.id);
        }
    }
    for warning in &report.warnings {
        println!("  warning: {warning}");
    }
}

fn format_dep(dep: &PackageDependency) -> String {
    match &dep.version {
        Some(v) => format!("{}@{v}", dep.package),
        None => dep.package.clone(),
    }
}

fn print_modules(modules: &[ModuleView]) {
    if modules.is_empty() {
        println!("no modules installed");
        return;
    }
    let mut all_defs: Vec<PermissionDefinitionView> = ride_kernel::builtin_kernel_definitions();
    all_defs.extend(
        modules
            .iter()
            .flat_map(|m| m.defined_permissions.iter().cloned()),
    );
    for module in modules {
        let status = if module.disabled {
            "disabled"
        } else if module.enabled {
            if module.is_meta {
                "meta (enabled)"
            } else {
                "enabled"
            }
        } else if !module.pending_permissions.is_empty() {
            "pending"
        } else {
            "disabled"
        };
        println!("{:<40} {:<10} {status}", module.id, module.version);
        if !module.shells.is_empty() {
            println!("  shells: {}", format_shells(&module.shells));
        }
        if !module.dependencies.is_empty() {
            let deps: Vec<String> = module.dependencies.iter().map(format_dep).collect();
            println!("  dependencies: {}", deps.join(", "));
        }
        if !module.defined_permissions.is_empty() {
            let names: Vec<&str> = module
                .defined_permissions
                .iter()
                .map(|d| d.id.as_str())
                .collect();
            println!("  defines: {}", names.join(", "));
        }
        let granted: Vec<&str> = module
            .required_permissions
            .iter()
            .filter(|g| g.decision == Some(PermissionDecision::Allow))
            .map(|g| g.permission.as_str())
            .collect();
        if !granted.is_empty() || !module.pending_permissions.is_empty() {
            println!(
                "  permissions: approved: {} pending: {}",
                if granted.is_empty() {
                    "none".to_string()
                } else {
                    granted.join(",")
                },
                if module.pending_permissions.is_empty() {
                    "none".to_string()
                } else {
                    module.pending_permissions.join(",")
                }
            );
        }
        if !module.pending_permissions.is_empty() {
            println!("  waiting for approval:");
            print_pending(&module.pending_permissions, &all_defs);
        }
        match &module.source {
            ModuleSource::Oci {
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
            ModuleSource::Binary => {}
        }
        if let Some(error) = &module.last_error {
            println!("  last error: {error}");
        }
        for warning in &module.warnings {
            println!("  warning: {warning}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_permission_a_manifest_could_declare_is_accepted() {
        for name in [
            "kernel/host/fs",
            "kernel/host/exec",
            "kernel/host/env",
            "dispatch/tools/exec",
        ] {
            let perms = parse_approve_specs(name).expect("approve parses");
            assert_eq!(perms, vec![name]);
        }
        assert!(parse_approve_specs("").is_err());
        assert!(parse_approve_specs("host_disk").is_err());
        assert!(parse_approve_specs("ghcr.io/sheason2019/ride-api/provider#stream").is_err());
        assert_eq!(
            parse_approve_specs("kernel/host/fs,kernel/host/exec").expect("multi"),
            vec!["kernel/host/fs", "kernel/host/exec"]
        );
    }

    #[test]
    fn pending_is_read_from_the_report_without_inventing_any() {
        let report: ModuleReport = serde_json::from_value(serde_json::json!({
            "id": "local/hello-module",
            "version": "0.1.0",
            "installed": true,
            "enabled": false,
            "pending": ["kernel/host/fs", "kernel/host/exec"],
            "warnings": [],
        }))
        .expect("report decodes");
        assert_eq!(
            report.pending,
            vec!["kernel/host/fs".to_string(), "kernel/host/exec".to_string()]
        );
        let empty: ModuleReport = serde_json::from_value(serde_json::json!({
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
            module: ModuleArgs,
        }

        let parsed = Cli::try_parse_from([
            "ride-module",
            "install",
            "owner/repo@v0.1.0",
            "--approve",
            "host/kernel:exec",
        ]);
        assert!(parsed.is_err(), "legacy colon permission must be rejected");

        let parsed = Cli::try_parse_from([
            "ride-module",
            "install",
            "owner/repo@v0.1.0",
            "--approve",
            "kernel/host/exec",
        ])
        .expect("parses install");
        assert!(matches!(
            parsed.module.command,
            ModuleCommand::Install { source, approve, .. }
                if source == "owner/repo@v0.1.0"
                    && approve == vec![vec!["kernel/host/exec".to_string()]]
        ));

        let module_enable = Cli::try_parse_from([
            "ride-module",
            "enable",
            "local/notes",
            "--approve",
            "kernel/config/*",
        ])
        .expect("parses module enable");
        assert!(matches!(
            module_enable.module.command,
            ModuleCommand::Enable { id, approve }
                if id == "local/notes" && approve == vec![vec!["kernel/config/*".to_string()]]
        ));
        let module_disable = Cli::try_parse_from(["ride-module", "disable", "local/notes"])
            .expect("parses module disable");
        assert!(matches!(
            module_disable.module.command,
            ModuleCommand::Disable { id } if id == "local/notes"
        ));

        let pack = Cli::try_parse_from(["ride-module", "pack", "./my-mod", "-o", "out.oci.tar"])
            .expect("parses pack");
        assert!(matches!(
            pack.module.command,
            ModuleCommand::Pack { dir, output }
                if dir.as_path() == std::path::Path::new("./my-mod")
                    && output.as_deref() == Some(std::path::Path::new("out.oci.tar"))
        ));

        let dev_cmd =
            Cli::try_parse_from(["ride-module", "dev", "./my-mod", "--interval-ms", "200"])
                .expect("parses dev");
        assert!(matches!(
            dev_cmd.module.command,
            ModuleCommand::Dev { source, interval_ms: 200, .. }
                if source == "./my-mod"
        ));

        let upgrade = Cli::try_parse_from(["ride-module", "upgrade"]).expect("parses upgrade");
        assert!(matches!(
            upgrade.module.command,
            ModuleCommand::Upgrade { no_refresh: false }
        ));
        let upgrade_cached = Cli::try_parse_from(["ride-module", "upgrade", "--no-refresh"])
            .expect("parses upgrade --no-refresh");
        assert!(matches!(
            upgrade_cached.module.command,
            ModuleCommand::Upgrade { no_refresh: true }
        ));

        let mirror_set = Cli::try_parse_from([
            "ride-module",
            "mirror",
            "set",
            "ghcr.io",
            "https://mirror.example/ghcr",
        ])
        .expect("parses mirror set");
        assert!(matches!(
            mirror_set.module.command,
            ModuleCommand::Mirror {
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

        let first = ride_kernel::module::snapshot_watch_tree(&dir);
        assert_eq!(first.len(), 2);

        std::fs::write(dir.join("ui/entry.js"), "v2-updated").unwrap();
        let second = ride_kernel::module::snapshot_watch_tree(&dir);
        assert_ne!(first, second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn module_help_links_to_github_authoring_skill() {
        use clap::CommandFactory as _;

        let expected_url = module_authoring_skill_url();
        assert!(expected_url.starts_with(ride_kernel::REPO_URL));
        assert!(expected_url.ends_with("/raw/main/.agents/skills/ride-module-authoring/SKILL.md"));

        let mut root = crate::cli::Cli::command();
        let module_cmd = root
            .find_subcommand_mut("module")
            .expect("module subcommand exists");
        assert!(module_cmd.find_subcommand("spec").is_none());
        let module_help = module_cmd.render_long_help().to_string();
        assert!(module_help.contains(&expected_url));

        let about_cmd = root
            .find_subcommand_mut("about")
            .expect("about subcommand exists");
        let about_help = about_cmd.render_long_help().to_string();
        assert!(about_help.contains(&expected_url));
    }
}
