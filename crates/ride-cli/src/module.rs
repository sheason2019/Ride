//! `ride module …`: install, switch, and remove code modules from a terminal.
//!
//! This is the primary door for the install surface, because it is the one
//! place that can ask a question and wait for an answer: a module that declares
//! `host_fs` must be approved item by item, and approval is the user's, not a
//! default. The `/module` slash command reaches the same endpoints from inside
//! a conversation; the CLI is what covers the case where no conversation is
//! open.
//!
//! Every call goes through the central (`ZenohRpc`), never to a port
//! directly: the central's routing, authentication, and reconnection are what a
//! peer here already has.

use std::io::{IsTerminal, Write};

use clap::{Args, Subcommand, ValueEnum};
use ride_kernel::module::{
    LocalModulePayload, ModuleReport, ModuleSource, ModuleView, RemoteModulePreview, is_oci_spec,
    oci_auth, pack_module_dir_to_oci_tar_with_digest, prepare_local_install,
};
use ride_kernel::permissions::resolve_permission_definition;
use ride_kernel::{
    ModuleManifest, ModuleRpcExt, PackageDependency, PermissionDecision, PermissionDefinitionView,
    PermissionRpcExt, RidePaths, RuntimeApprovalDecision, ZenohRpc, canonicalize_permission_id,
    storage_key,
};
use serde_json::Value;

#[derive(Debug, Args)]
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

#[derive(Debug, Clone, Copy, ValueEnum)]
enum GrantDecisionArg {
    Allow,
    Ask,
    Deny,
}

impl From<GrantDecisionArg> for PermissionDecision {
    fn from(value: GrantDecisionArg) -> Self {
        match value {
            GrantDecisionArg::Allow => PermissionDecision::Allow,
            GrantDecisionArg::Ask => PermissionDecision::Ask,
            GrantDecisionArg::Deny => PermissionDecision::Deny,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum RuntimeDecisionArg {
    AllowOnce,
    AllowAlways,
    DenyOnce,
    DenyAlways,
}

impl From<RuntimeDecisionArg> for RuntimeApprovalDecision {
    fn from(value: RuntimeDecisionArg) -> Self {
        match value {
            RuntimeDecisionArg::AllowOnce => RuntimeApprovalDecision::AllowOnce,
            RuntimeDecisionArg::AllowAlways => RuntimeApprovalDecision::AllowAlways,
            RuntimeDecisionArg::DenyOnce => RuntimeApprovalDecision::DenyOnce,
            RuntimeDecisionArg::DenyAlways => RuntimeApprovalDecision::DenyAlways,
        }
    }
}

#[derive(Debug, Subcommand)]
enum ModuleCommand {
    /// Every installed module, and whether it is running
    List,
    /// Install (or upgrade) a code module package from an OCI reference, an OCI layout directory, a plain module directory, or a `.oci.tar` / `.oci.tar.gz` file
    Install {
        /// OCI reference (`ghcr.io/org/mod`, `owner/repo[@tag]`), local OCI layout directory, plain module directory with `module.json` (packed automatically), or `.oci.tar` / `.oci.tar.gz` file
        source: String,
        /// Approve permissions (`<origin>:<name>`, comma-separated allowed); repeatable
        #[arg(long = "approve", value_parser = parse_approve_specs)]
        approve: Vec<Vec<String>>,
        /// Approve everything the module declares. Only with a non-interactive
        /// stdin, so a pipe cannot grant a permission silently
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
        /// Approve permissions (`<origin>:<name>`, comma-separated allowed); repeatable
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
        /// Approve permissions (`<origin>:<name>`) while enabling; repeatable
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
        /// Canonical permission ID (`<origin>:<name>`)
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
    canonicalize_permission_id(raw)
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
            // Packing is a pure local filesystem operation: no central, no
            // session, so it runs before the peer is built.
            ModuleCommand::Pack { dir, output } => {
                run_pack(dir, output.as_deref())?;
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
        run_central_command(self.command, peer).await
    }
}

async fn run_central_command(
    command: ModuleCommand,
    peer: ZenohRpc,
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
            install(&peer, &source, flatten_approvals(approve), yes, no_mount).await?;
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
            install(&peer, &source, flat.clone(), yes, false).await?;
            Ok(Some(DevWatch {
                peer,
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
        ModuleCommand::Login { .. }
        | ModuleCommand::Logout { .. }
        | ModuleCommand::Mirror { .. }
        | ModuleCommand::Pack { .. } => unreachable!(),
    }
}

async fn run_permissions(
    peer: &ZenohRpc,
    filter_id: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let pending = peer.list_pending().await?;
    if !pending.is_empty() {
        println!("pending runtime approval requests:");
        for req in &pending {
            if let Some(id) = filter_id
                && req.caller != id
                && req.provider != id
            {
                continue;
            }
            let chain = if req.call_chain.len() > 1 {
                format!(" [chain: {}]", req.call_chain.join(" -> "))
            } else {
                String::new()
            };
            println!(
                "  {}  caller={}  perm={}{chain}",
                req.request_id, req.caller, req.permission
            );
            if !req.description.is_empty() {
                println!("    {}", req.description);
            }
            if let Some(detail) = &req.detail {
                println!("    detail: {detail}");
            }
            println!(
                "    `ride module approve {} allow-once|allow-always|deny-once|deny-always`",
                req.request_id
            );
        }
        println!();
    }
    let modules = peer.list().await?;
    let mut matched = false;
    for module in &modules {
        if let Some(id) = filter_id
            && module.id != id
        {
            continue;
        }
        matched = true;
        if module.defined_permissions.is_empty() && module.required_permissions.is_empty() {
            if filter_id.is_some() {
                println!("{}: no defined or requested permissions", module.id);
            }
            continue;
        }
        println!("{} {}", module.id, module.version);
        if !module.defined_permissions.is_empty() {
            println!("  defines:");
            for def in &module.defined_permissions {
                let ch = if def.channels.is_empty() {
                    String::new()
                } else {
                    format!(" [channels: {}]", def.channels.join(", "))
                };
                println!(
                    "    {} ({:?}){ch} — {}",
                    def.id, def.approval, def.description
                );
            }
        }
        if !module.required_permissions.is_empty() {
            println!("  uses:");
            for grant in &module.required_permissions {
                let decision = grant
                    .decision
                    .map(|d| format!("{d:?}").to_lowercase())
                    .unwrap_or_else(|| "unset".to_string());
                let opt = if grant.optional { " (optional)" } else { "" };
                let desc = if !grant.reason.is_empty() {
                    &grant.reason
                } else {
                    &grant.description
                };
                println!(
                    "    {} [{decision}, {:?}]{opt} — {desc}",
                    grant.permission, grant.approval
                );
            }
        }
    }
    if let Some(id) = filter_id
        && !matched
    {
        return Err(format!("module `{id}` is not installed").into());
    }
    Ok(())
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

pub(crate) async fn push_local_module(
    peer: &ZenohRpc,
    path: &std::path::Path,
    approve: &[String],
) -> Result<ModuleReport, Box<dyn std::error::Error>> {
    let report =
        match prepare_local_install(path, ride_kernel::host::is_loopback(peer.locator()), true)? {
            LocalModulePayload::Path(abs) => {
                peer.install_path(&abs.to_string_lossy(), approve).await?
            }
            LocalModulePayload::Archive(archive) => peer.install(archive, approve).await?,
        };
    Ok(report)
}

async fn install(
    peer: &ZenohRpc,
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
        push_local_module(peer, std::path::Path::new(source), initial).await?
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
            let def = resolve_permission_definition(permission, defs);
            if def.description.is_empty() {
                println!("      {permission}");
            } else {
                println!("      {permission:<36} {}", def.description);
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
    if !preview.defines.is_empty() {
        println!("  defines permissions:");
        for def in &preview.defines {
            println!(
                "    {}:{} ({:?}) — {}",
                preview.id, def.name, def.approval, def.description
            );
        }
    }
    if !preview.permissions.is_empty() {
        println!("  declared approvals:");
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
    let all_defs: Vec<PermissionDefinitionView> = modules
        .iter()
        .flat_map(|m| m.defined_permissions.iter().cloned())
        .collect();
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
        if !module.dependencies.is_empty() {
            let deps: Vec<String> = module.dependencies.iter().map(format_dep).collect();
            println!("  dependencies: {}", deps.join(", "));
        }
        if !module.defined_permissions.is_empty() {
            let names: Vec<&str> = module
                .defined_permissions
                .iter()
                .map(|d| d.name.as_str())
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_permission_a_manifest_could_declare_is_accepted() {
        for name in [
            "host/kernel:fs",
            "host/kernel:exec",
            "host/kernel:env",
            "ghcr.io/sheason2019/ride-std-ext-dispatch:tools/exec",
        ] {
            let perms = parse_approve_specs(name).expect("approve parses");
            assert_eq!(perms, vec![name]);
        }
        assert!(parse_approve_specs("").is_err());
        assert!(parse_approve_specs("host_disk").is_err());
        assert!(parse_approve_specs("ghcr.io/sheason2019/ride-api/provider#stream").is_err());
        assert_eq!(
            parse_approve_specs("host/kernel:fs,host/kernel:exec").expect("multi"),
            vec!["host/kernel:fs", "host/kernel:exec"]
        );
    }

    #[test]
    fn pending_is_read_from_the_report_without_inventing_any() {
        let report: ModuleReport = serde_json::from_value(serde_json::json!({
            "id": "local/hello-module",
            "version": "0.1.0",
            "installed": true,
            "enabled": false,
            "pending": ["host/kernel:fs", "host/kernel:exec"],
            "warnings": [],
        }))
        .expect("report decodes");
        assert_eq!(
            report.pending,
            vec!["host/kernel:fs".to_string(), "host/kernel:exec".to_string()]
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
        ])
        .expect("parses install");
        assert!(matches!(
            parsed.module.command,
            ModuleCommand::Install { source, approve, .. }
                if source == "owner/repo@v0.1.0"
                    && approve == vec![vec!["host/kernel:exec".to_string()]]
        ));

        let module_enable = Cli::try_parse_from([
            "ride-module",
            "enable",
            "local/notes",
            "--approve",
            "host/kernel:fs",
        ])
        .expect("parses module enable");
        assert!(matches!(
            module_enable.module.command,
            ModuleCommand::Enable { id, approve }
                if id == "local/notes" && approve == vec![vec!["host/kernel:fs".to_string()]]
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
}
