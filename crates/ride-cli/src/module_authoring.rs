//! Self-contained module authoring, discovery, validation, and runtime
//! debugging subcommands under `ride module` so external Agents can build and
//! maintain modules without cloning the `ride` repository.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use clap::{ArgGroup, Args, ValueEnum};
use ride_kernel::asyncapi::kernel_spec::{RESERVED_HOST_NAMESPACES, builtin_kernel_rules};
use ride_kernel::module::channel::ModuleOp;
use ride_kernel::module::{oci, pack_module_dir_to_oci_tar_with_digest_and_cache, safe_relative};
use ride_kernel::{
    BUILD_INFO, ChannelLocality, DefaultPermission, KERNEL_EXT_LICENSES_CHANNEL, ModuleManifest,
    ModuleRpcExt, OperationMode, RidePaths, ZenohRpc, storage_key,
};
use serde_json::{Value, json};

const AUTHORING_SKILL_MD: &str =
    include_str!("../../../.agents/skills/ride-module-authoring/SKILL.md");
const KERNEL_WIT: &str = include_str!("../../ride-kernel/wit/kernel.wit");
const RATATUI_WIT: &str = include_str!("../../ride-ratatui/wit/ratatui.wit");

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum WitTarget {
    Kernel,
    Ratatui,
}

#[derive(Debug, Args)]
pub struct SpecArgs {
    /// Print the verbatim host WIT interface (`kernel` or `ratatui`)
    #[arg(long, value_enum, conflicts_with_all = ["channels", "json"])]
    pub wit: Option<WitTarget>,

    /// Print only the built-in kernel and extension channel contract table
    #[arg(long)]
    pub channels: bool,

    /// Print the machine-readable specification as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct CheckArgs {
    /// Plain module directory containing `module.json`
    pub dir: PathBuf,

    /// Validate `module.json` only (skip packing `.wasm` and `assets`)
    #[arg(long)]
    pub manifest_only: bool,

    /// Also run Central's `inspect_manifest` to detect authority conflicts
    #[arg(long)]
    pub online: bool,

    /// Print the validation report as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
#[command(group(
    ArgGroup::new("target")
        .required(true)
        .args(["channel", "http"])
))]
pub struct ProbeArgs {
    /// Installed module ID on Central
    pub id: String,

    /// Bus receive channel to probe directly (e.g. `kernel/ext/licenses`, `<ns>/rpc`)
    #[arg(long, conflicts_with = "http")]
    pub channel: Option<String>,

    /// Optional UTF-8/JSON request payload for `--channel`
    #[arg(long, requires = "channel")]
    pub payload: Option<String>,

    /// Loopback HTTP path (+ optional `?query`) starting with `/`
    #[arg(long, conflicts_with = "channel")]
    pub http: Option<String>,

    /// HTTP method for `--http`
    #[arg(long, default_value = "GET", requires = "http")]
    pub method: String,

    /// Request header in `Key: Value` form (repeatable)
    #[arg(long = "header", value_parser = parse_header, requires = "http")]
    pub headers: Vec<(String, String)>,

    /// Optional UTF-8 request body for `--http`
    #[arg(long, requires = "http")]
    pub body: Option<String>,

    /// Print the probe response as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct LogsArgs {
    /// Installed module ID on Central
    pub id: String,

    /// Maximum trailing log lines to return
    #[arg(long)]
    pub tail: Option<usize>,

    /// Clear `.ride-js.log` after reading
    #[arg(long)]
    pub clear: bool,

    /// Print the log report as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct ExportArgs {
    /// Installed module ID on Central
    pub id: String,

    /// Destination directory for exported `module.json` and UTF-8 assets
    pub dir: PathBuf,

    /// Allow writing into a non-empty destination directory
    #[arg(long)]
    pub overwrite: bool,
}

#[derive(Debug, Args)]
pub struct PullDepsArgs {
    /// Plain module directory containing `module.json`
    #[arg(default_value = ".")]
    pub dir: PathBuf,

    /// Print the pulled/cached reference report as JSON
    #[arg(long)]
    pub json: bool,
}

fn parse_header(raw: &str) -> Result<(String, String), String> {
    let Some((key, val)) = raw.split_once(':') else {
        return Err(format!("invalid header `{raw}`: expected `Key: Value`"));
    };
    let key = key.trim();
    if key.is_empty() {
        return Err(format!("invalid header `{raw}`: header name is empty"));
    }
    Ok((key.to_string(), val.trim().to_string()))
}

pub fn write_stdout(text: &str) -> Result<(), std::io::Error> {
    let mut out = std::io::stdout().lock();
    let res = if text.ends_with('\n') {
        out.write_all(text.as_bytes())
    } else {
        out.write_all(text.as_bytes())
            .and_then(|()| out.write_all(b"\n"))
    };
    match res {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(err),
    }
}

fn strip_frontmatter(md: &str) -> &str {
    let Some(after_open) = md.strip_prefix("---\n") else {
        return md;
    };
    match after_open.find("\n---\n") {
        Some(end) => after_open[end + 5..].trim_start_matches('\n'),
        None => md,
    }
}

fn mode_str(mode: OperationMode) -> &'static str {
    match mode {
        OperationMode::Request => "request",
        OperationMode::RequestStream => "request_stream",
        OperationMode::Gather => "gather",
        OperationMode::Publish => "publish",
        OperationMode::Liveliness => "liveliness",
        OperationMode::Virtual => "virtual",
    }
}

fn locality_str(locality: ChannelLocality) -> &'static str {
    match locality {
        ChannelLocality::Any => "any",
        ChannelLocality::Local => "local",
        ChannelLocality::Central => "central",
    }
}

fn permission_str(perm: DefaultPermission) -> &'static str {
    match perm {
        DefaultPermission::Allow => "allow",
        DefaultPermission::Approve => "approve",
        DefaultPermission::Reject => "reject",
    }
}

fn extension_contracts_json() -> Vec<Value> {
    vec![
        json!({
            "channel": KERNEL_EXT_LICENSES_CHANNEL,
            "mode": "gather",
            "locality": "any",
            "default_permission": "allow",
            "reply_example": {
                "dependencies": [{
                    "name": "serde_json",
                    "version": "1.0.140",
                    "license": "MIT OR Apache-2.0",
                    "ecosystem": "cargo",
                    "repository": "https://github.com/serde-rs/json",
                    "authors": "Erick Tryzelaar, David Tolnay",
                    "notice": Value::Null
                }]
            }
        }),
        json!({
            "channel": "tauri/ext/entries",
            "mode": "gather",
            "locality": "any",
            "default_permission": "allow",
            "reply_example": {
                "title": "My App",
                "title_i18n": { "zh": "我的应用" },
                "order": 50
            }
        }),
        json!({
            "channel": "chat/ext/miniapps",
            "mode": "gather",
            "locality": "any",
            "default_permission": "allow",
            "reply_example": {
                "miniapps": [{
                    "id": "slug",
                    "title": "App",
                    "title_i18n": { "zh": "应用" },
                    "description": "Short summary",
                    "icon": "hash",
                    "path": "/",
                    "order": 50
                }]
            }
        }),
        json!({
            "channel": "agent/ext/tool-catalog",
            "mode": "gather",
            "locality": "local",
            "default_permission": "allow",
            "reply_example": {
                "specs": [{
                    "name": "my_tool",
                    "description": "What this tool does",
                    "input_schema_json": "{\"type\":\"object\",\"properties\":{}}"
                }]
            }
        }),
        json!({
            "channel": "agent/ext/tool-execute/<module-id>",
            "mode": "request",
            "locality": "central",
            "default_permission": "approve",
            "reply_example": {
                "content_json": "[{\"Text\":\"result\"}]",
                "is_error": false
            }
        }),
        json!({
            "channel": "agent/ext/instruction",
            "mode": "gather",
            "locality": "local",
            "default_permission": "allow",
            "reply_example": {
                "sections": [{
                    "id": "my-section",
                    "priority": 50,
                    "content": "Concise instructions..."
                }]
            }
        }),
    ]
}

fn spec_json_value() -> Value {
    let builtin_channels: Vec<Value> = builtin_kernel_rules()
        .into_iter()
        .map(|r| {
            json!({
                "pattern": r.pattern,
                "mode": mode_str(r.mode),
                "locality": locality_str(r.locality),
                "default_permission": permission_str(r.default_permission),
                "allow_list": r.allow_list,
                "description": r.description,
            })
        })
        .collect();
    json!({
        "protocol": BUILD_INFO.protocol,
        "reserved_namespaces": RESERVED_HOST_NAMESPACES,
        "wit_packages": [
            format!("ride:kernel@{}", BUILD_INFO.protocol),
            format!("ride:ratatui@{}", BUILD_INFO.protocol)
        ],
        "builtin_channels": builtin_channels,
        "extension_contracts": extension_contracts_json(),
    })
}

fn render_channels_markdown() -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let _ = writeln!(
        out,
        "## Built-in Kernel Channels (protocol {})",
        BUILD_INFO.protocol
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "| Channel pattern | Mode | Locality | Default | Description |"
    );
    let _ = writeln!(out, "| --- | --- | --- | --- | --- |");
    for rule in builtin_kernel_rules() {
        let _ = writeln!(
            out,
            "| `{}` | `{}` | `{}` | `{}` | {} |",
            rule.pattern,
            mode_str(rule.mode),
            locality_str(rule.locality),
            permission_str(rule.default_permission),
            rule.description
        );
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "## Extension Channel Contracts");
    let _ = writeln!(out);
    for contract in extension_contracts_json() {
        let ch = contract["channel"].as_str().unwrap_or("");
        let mode = contract["mode"].as_str().unwrap_or("");
        let loc = contract["locality"].as_str().unwrap_or("");
        let perm = contract["default_permission"].as_str().unwrap_or("");
        let example = serde_json::to_string(&contract["reply_example"]).unwrap_or_default();
        let _ = writeln!(
            out,
            "- `{ch}` (`{mode}`, `x-locality: \"{loc}\"`, default `{perm}`): `{example}`"
        );
    }
    out
}

pub fn render_spec(args: &SpecArgs) -> Result<String, Box<dyn std::error::Error>> {
    if let Some(target) = args.wit {
        return Ok(match target {
            WitTarget::Kernel => KERNEL_WIT.to_string(),
            WitTarget::Ratatui => RATATUI_WIT.to_string(),
        });
    }
    if args.json {
        return Ok(serde_json::to_string_pretty(&spec_json_value())?);
    }
    if args.channels {
        return Ok(render_channels_markdown());
    }
    Ok(format!(
        "{}\n{}",
        strip_frontmatter(AUTHORING_SKILL_MD),
        render_channels_markdown()
    ))
}

pub fn run_spec(args: &SpecArgs) -> Result<(), Box<dyn std::error::Error>> {
    let text = render_spec(args)?;
    write_stdout(&text)?;
    Ok(())
}

pub fn missing_license_hint(manifest: &ModuleManifest) -> Option<String> {
    if manifest.is_meta_package() || manifest.wasm.is_none() || manifest.declares_license_gather() {
        return None;
    }
    Some(format!(
        "module `{}` does not declare `{KERNEL_EXT_LICENSES_CHANNEL}` (action: receive, x-mode: gather, x-locality: any); add it to credit third-party dependencies in `ride about` and the About view (see `ride module spec --channels`).",
        manifest.id
    ))
}

pub async fn ensure_dir_oci_deps(
    paths: &RidePaths,
    dir: &Path,
) -> Result<Vec<(String, PathBuf)>, String> {
    let manifest_path = dir.join("module.json");
    if !manifest_path.is_file() {
        return Ok(Vec::new());
    }
    oci::ensure_manifest_oci_refs_cached(paths, &manifest_path).await
}

pub async fn run_pull_deps(
    paths: &RidePaths,
    args: &PullDepsArgs,
) -> Result<(), Box<dyn std::error::Error>> {
    let manifest_path = args.dir.join("module.json");
    if !manifest_path.is_file() {
        return Err(format!("missing `{}`", manifest_path.display()).into());
    }
    let pulled = ensure_dir_oci_deps(paths, &args.dir).await?;
    let all_specs = ride_asyncapi_bundle::collect_external_oci_specs(&manifest_path)?;
    let bundled = ride_asyncapi_bundle::bundle_manifest_file(
        &manifest_path,
        Some(&paths.asyncapi_oci_cache()),
    )?;
    if args.json {
        let pulled_json: Vec<Value> = pulled
            .iter()
            .map(|(spec, path)| json!({ "spec": spec, "cache_path": path.display().to_string() }))
            .collect();
        write_stdout(&serde_json::to_string_pretty(&json!({
            "ok": true,
            "oci_specs": all_specs,
            "pulled": pulled_json,
            "cache_files_read": bundled.cache_files_read.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        }))?)?;
        return Ok(());
    }
    if all_specs.is_empty() {
        write_stdout("no external oci:// AsyncAPI references declared")?;
    } else if pulled.is_empty() {
        write_stdout(&format!(
            "all {} oci:// reference(s) already cached",
            all_specs.len()
        ))?;
    } else {
        for (spec, path) in &pulled {
            write_stdout(&format!("cached oci://{spec} -> {}", path.display()))?;
        }
    }
    Ok(())
}

pub async fn run_pack(
    paths: &RidePaths,
    dir: &Path,
    output: Option<&Path>,
) -> Result<(), Box<dyn std::error::Error>> {
    ensure_dir_oci_deps(paths, dir).await?;
    let cache_dir = paths.asyncapi_oci_cache();
    let bundled =
        ride_asyncapi_bundle::bundle_manifest_file(&dir.join("module.json"), Some(&cache_dir))?;
    let manifest = ModuleManifest::parse(&bundled.json)?;
    let (archive, manifest_digest) =
        pack_module_dir_to_oci_tar_with_digest_and_cache(dir, Some(&cache_dir))?;
    let out = match output {
        Some(path) => path.to_path_buf(),
        None => PathBuf::from(format!("{}.oci.tar", storage_key(&manifest.id))),
    };
    std::fs::write(&out, archive)?;
    println!("packed {} -> {}", dir.display(), out.display());
    println!("manifestDigest {manifest_digest}");
    if let Some(hint) = missing_license_hint(&manifest) {
        eprintln!("hint: {hint}");
    }
    Ok(())
}

pub fn check_local_dir(
    paths: &RidePaths,
    dir: &Path,
    manifest_only: bool,
) -> Result<(Value, String), String> {
    let manifest_path = dir.join("module.json");
    let cache_dir = paths.asyncapi_oci_cache();
    let bundled = ride_asyncapi_bundle::bundle_manifest_file(&manifest_path, Some(&cache_dir))?;
    let manifest = ModuleManifest::parse(&bundled.json)?;
    let manifest_digest = if manifest_only {
        None
    } else {
        Some(pack_module_dir_to_oci_tar_with_digest_and_cache(dir, Some(&cache_dir))?.1)
    };
    let declares_licenses = manifest.declares_license_gather();
    let mut warnings = Vec::new();
    if let Some(hint) = missing_license_hint(&manifest) {
        warnings.push(hint);
    }
    Ok((
        json!({
            "ok": true,
            "id": manifest.id,
            "version": manifest.version,
            "protocol": manifest.protocol,
            "is_meta": manifest.is_meta_package(),
            "declares_licenses": declares_licenses,
            "manifest_digest": manifest_digest,
            "warnings": warnings,
        }),
        bundled.json,
    ))
}

pub async fn run_check(
    paths: &RidePaths,
    args: &CheckArgs,
    peer: Option<&ZenohRpc>,
) -> Result<(), Box<dyn std::error::Error>> {
    ensure_dir_oci_deps(paths, &args.dir).await?;
    let (mut report, bundled_manifest) = check_local_dir(paths, &args.dir, args.manifest_only)?;
    let mut has_conflicts = false;
    if args.online {
        let rpc = peer.ok_or("online check requires a Central connection")?;
        let inspection = rpc
            .call_module_op(ModuleOp::InspectManifest {
                manifest_json: bundled_manifest,
            })
            .await
            .map_err(|err| err.reason())?;
        has_conflicts = inspection["authority_conflicts"]
            .as_array()
            .is_some_and(|arr| !arr.is_empty());
        if has_conflicts {
            report["ok"] = json!(false);
        }
        report["online_inspection"] = inspection;
    }

    if args.json {
        write_stdout(&serde_json::to_string_pretty(&report)?)?;
    } else {
        let mut out = String::new();
        use std::fmt::Write as _;
        let _ = writeln!(
            out,
            "{} {}@{} (protocol {}, licenses={})",
            if report["ok"].as_bool() == Some(true) {
                "ok"
            } else {
                "fail"
            },
            report["id"].as_str().ok_or("missing id")?,
            report["version"].as_str().ok_or("missing version")?,
            report["protocol"].as_str().ok_or("missing protocol")?,
            report["declares_licenses"]
                .as_bool()
                .ok_or("missing declares_licenses")?
        );
        if let Some(digest) = report["manifest_digest"].as_str() {
            let _ = writeln!(out, "manifestDigest {digest}");
        }
        if let Some(warnings) = report["warnings"].as_array() {
            for w in warnings {
                if let Some(msg) = w.as_str() {
                    let _ = writeln!(out, "warning: {msg}");
                }
            }
        }
        if let Some(compat_warnings) =
            report["online_inspection"]["compatibility_warnings"].as_array()
        {
            for w in compat_warnings {
                if let Some(msg) = w.as_str() {
                    let _ = writeln!(out, "warning: {msg}");
                }
            }
        }
        if let Some(conflicts) = report["online_inspection"]["authority_conflicts"].as_array() {
            for c in conflicts {
                if let Some(msg) = c.as_str() {
                    let _ = writeln!(out, "conflict: {msg}");
                }
            }
        }
        write_stdout(&out)?;
    }

    if has_conflicts {
        return Err("module manifest has authority conflicts on Central".into());
    }
    Ok(())
}

pub async fn run_probe(
    args: &ProbeArgs,
    peer: &ZenohRpc,
) -> Result<(), Box<dyn std::error::Error>> {
    let op = if let Some(channel) = &args.channel {
        ModuleOp::BusProbe {
            package_id: args.id.clone(),
            channel: channel.clone(),
            payload: args.payload.clone(),
        }
    } else if let Some(path) = &args.http {
        let mut headers = BTreeMap::new();
        for (k, v) in &args.headers {
            headers.insert(k.clone(), v.clone());
        }
        ModuleOp::HttpProbe {
            package_id: args.id.clone(),
            method: Some(args.method.clone()),
            path: Some(path.clone()),
            headers,
            body: args.body.clone(),
        }
    } else {
        return Err("provide either `--channel` or `--http`".into());
    };
    let reply = peer.call_module_op(op).await.map_err(|err| err.reason())?;
    if args.json {
        write_stdout(&serde_json::to_string_pretty(&reply)?)?;
    } else {
        let mut flags = String::new();
        if reply["is_utf8"].as_bool() == Some(false) {
            flags.push_str(" (base64)");
        }
        if reply["truncated"].as_bool() == Some(true) {
            flags.push_str(" (truncated)");
        }
        if let Some(status) = reply["status"].as_u64() {
            let body = reply["body"].as_str().ok_or("missing http probe body")?;
            write_stdout(&format!("HTTP {status}{flags}\n{body}"))?;
        } else {
            let ch = reply["channel"].as_str().ok_or("missing probe channel")?;
            let payload = reply["payload"].as_str().ok_or("missing probe payload")?;
            write_stdout(&format!("channel {ch}{flags}\n{payload}"))?;
        }
    }
    Ok(())
}

pub async fn run_logs(args: &LogsArgs, peer: &ZenohRpc) -> Result<(), Box<dyn std::error::Error>> {
    let reply = peer
        .call_module_op(ModuleOp::ReadLogs {
            package_id: args.id.clone(),
            tail_lines: args.tail,
            clear: args.clear,
        })
        .await
        .map_err(|err| err.reason())?;
    if args.json {
        write_stdout(&serde_json::to_string_pretty(&reply)?)?;
        return Ok(());
    }
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} mounted_on_central={} active_http_on_central={}",
        reply["id"].as_str().ok_or("missing id")?,
        reply["mounted_on_central"]
            .as_bool()
            .ok_or("missing mounted_on_central")?,
        reply["active_http_on_central"]
            .as_bool()
            .ok_or("missing active_http_on_central")?
    );
    if let Some(err) = reply["last_error"].as_str() {
        let _ = writeln!(out, "last_error: {err}");
    }
    if let Some(lines) = reply["lines"].as_array() {
        for line in lines {
            if let Some(text) = line.as_str() {
                let _ = writeln!(out, "{text}");
            }
        }
    }
    write_stdout(&out)?;
    Ok(())
}

pub async fn run_export(
    args: &ExportArgs,
    peer: &ZenohRpc,
) -> Result<(), Box<dyn std::error::Error>> {
    if args.dir.exists() {
        if !args.dir.is_dir() {
            return Err(format!("`{}` exists and is not a directory", args.dir.display()).into());
        }
        let non_empty = std::fs::read_dir(&args.dir)?.next().is_some();
        if non_empty && !args.overwrite {
            return Err(format!(
                "destination `{}` is not empty; pass `--overwrite` to replace files",
                args.dir.display()
            )
            .into());
        }
    } else {
        std::fs::create_dir_all(&args.dir)?;
    }

    let exported = peer
        .call_module_op(ModuleOp::ReadPackageFiles {
            package_id: args.id.clone(),
        })
        .await
        .map_err(|err| err.reason())?;
    let manifest_json = exported["manifest_json"]
        .as_str()
        .ok_or("export reply missing `manifest_json`")?;
    std::fs::write(args.dir.join("module.json"), manifest_json)?;
    let mut written_count = 1usize;
    if let Some(files) = exported["files"].as_object() {
        for (rel_raw, content_val) in files {
            let content = content_val
                .as_str()
                .ok_or_else(|| format!("exported file `{rel_raw}` is not a UTF-8 string"))?;
            let rel = safe_relative(rel_raw)?;
            let dest = args.dir.join(rel);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&dest, content)?;
            written_count += 1;
        }
    }
    let skipped = exported["skipped_binary_files"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|s| !s.is_empty());
    match skipped {
        Some(list) => write_stdout(&format!(
            "exported {written_count} file(s) from `{}` -> {} (skipped binary: {list})",
            args.id,
            args.dir.display()
        ))?,
        None => write_stdout(&format!(
            "exported {written_count} file(s) from `{}` -> {}",
            args.id,
            args.dir.display()
        ))?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn spec_renders_guide_channels_json_and_verbatim_wit() {
        let guide = render_spec(&SpecArgs {
            wit: None,
            channels: false,
            json: false,
        })
        .unwrap();
        assert!(!guide.starts_with("---\n"));
        assert!(guide.contains(KERNEL_EXT_LICENSES_CHANNEL));
        assert!(guide.contains("ride module probe"));

        let channels = render_spec(&SpecArgs {
            wit: None,
            channels: true,
            json: false,
        })
        .unwrap();
        assert!(channels.contains(KERNEL_EXT_LICENSES_CHANNEL));
        assert!(channels.contains("tauri/ext/entries"));

        let json_text = render_spec(&SpecArgs {
            wit: None,
            channels: false,
            json: true,
        })
        .unwrap();
        let val: Value = serde_json::from_str(&json_text).unwrap();
        assert_eq!(val["protocol"].as_str(), Some(BUILD_INFO.protocol));
        assert!(
            val["builtin_channels"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["pattern"].as_str() == Some(KERNEL_EXT_LICENSES_CHANNEL))
        );

        let kernel = render_spec(&SpecArgs {
            wit: Some(WitTarget::Kernel),
            channels: false,
            json: false,
        })
        .unwrap();
        assert_eq!(kernel, KERNEL_WIT);

        let ratatui = render_spec(&SpecArgs {
            wit: Some(WitTarget::Ratatui),
            channels: false,
            json: false,
        })
        .unwrap();
        assert_eq!(ratatui, RATATUI_WIT);
    }

    #[test]
    fn check_validates_kernel_wasm_template_and_warns_when_licenses_missing() {
        let tmp_home = std::env::temp_dir().join(format!(
            "ride-cli-check-home-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = RidePaths::new(&tmp_home);
        let template_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../.agents/skills/ride-module-authoring/templates/kernel-wasm");
        let (ok, _) = check_local_dir(&paths, &template_dir, true).unwrap();
        assert_eq!(ok["ok"].as_bool(), Some(true));
        assert_eq!(ok["declares_licenses"].as_bool(), Some(true));
        assert!(ok["warnings"].as_array().unwrap().is_empty(), "{ok}");

        let tmp = std::env::temp_dir().join(format!(
            "ride-cli-check-no-lic-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join("module.json"),
            r#"{
                "id": "local/no-lic",
                "version": "0.1.0",
                "protocol": "0.1.2",
                "wasm": "no_lic.wasm"
            }"#,
        )
        .unwrap();
        let (warn, _) = check_local_dir(&paths, &tmp, true).unwrap();
        assert_eq!(warn["declares_licenses"].as_bool(), Some(false));
        assert!(
            warn["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains(KERNEL_EXT_LICENSES_CHANNEL)),
            "{warn}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::remove_dir_all(&tmp_home);
    }

    #[test]
    fn cli_parses_spec_check_probe_logs_and_export_subcommands() {
        #[derive(Parser)]
        struct SpecCli {
            #[command(flatten)]
            args: SpecArgs,
        }
        assert!(SpecCli::try_parse_from(["spec", "--wit", "kernel"]).is_ok());
        assert!(SpecCli::try_parse_from(["spec", "--wit", "kernel", "--json"]).is_err());

        #[derive(Parser)]
        struct CheckCli {
            #[command(flatten)]
            args: CheckArgs,
        }
        let check = CheckCli::try_parse_from(["check", "./mod", "--manifest-only", "--json"])
            .expect("parses check");
        assert!(check.args.manifest_only && check.args.json && !check.args.online);

        #[derive(Parser)]
        struct ProbeCli {
            #[command(flatten)]
            args: ProbeArgs,
        }
        assert!(ProbeCli::try_parse_from(["probe", "local/app"]).is_err());
        assert!(
            ProbeCli::try_parse_from(["probe", "local/app", "--channel", "kernel/ext/licenses"])
                .is_ok()
        );
        assert!(
            ProbeCli::try_parse_from([
                "probe",
                "local/app",
                "--http",
                "/",
                "--header",
                "content-type: application/json"
            ])
            .is_ok()
        );
        assert!(
            ProbeCli::try_parse_from([
                "probe",
                "local/app",
                "--http",
                "/",
                "--header",
                "malformed-header"
            ])
            .is_err()
        );

        #[derive(Parser)]
        struct LogsCli {
            #[command(flatten)]
            args: LogsArgs,
        }
        let logs = LogsCli::try_parse_from(["logs", "local/app", "--tail", "50", "--clear"])
            .expect("parses logs");
        assert_eq!(logs.args.tail, Some(50));
        assert!(logs.args.clear);

        #[derive(Parser)]
        struct ExportCli {
            #[command(flatten)]
            args: ExportArgs,
        }
        let export = ExportCli::try_parse_from(["export", "local/app", "./out", "--overwrite"])
            .expect("parses export");
        assert!(export.args.overwrite);
    }
}
