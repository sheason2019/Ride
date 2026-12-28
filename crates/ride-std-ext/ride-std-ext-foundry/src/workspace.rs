//! Sandboxed workspace management, QuickJS syntax validation, CSP checks,
//! and deterministic CNCF Wasm OCI packing for Foundry JS modules.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use flate2::Compression;
use flate2::write::GzEncoder;
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Module, Result as JsResult, Runtime};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tar::{Builder, Header};
use walkdir::WalkDir;

use crate::templates::{DEFAULT_PROTOCOL, JS_RUNTIME_WASM, TemplateSpec, generate};

const OCI_INDEX_MEDIA_TYPE: &str = "application/vnd.oci.image.index.v1+json";
const OCI_MANIFEST_MEDIA_TYPE: &str = "application/vnd.oci.image.manifest.v1+json";
const WASM_CONFIG_MEDIA_TYPE: &str = "application/vnd.wasm.config.v0+json";
const RIDE_WASM_MEDIA_TYPE: &str = "application/wasm";
const RIDE_MODULE_METADATA_MEDIA_TYPE: &str = "application/vnd.ride.module.v1+json";
const RIDE_ASSETS_LAYER_MEDIA_TYPE: &str = "application/vnd.ride.assets.v1.tar+gzip";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckReport {
    pub workspace: String,
    pub id: String,
    pub version: String,
    pub protocol: String,
    pub manifest_json: String,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackSummary {
    pub id: String,
    pub version: String,
    pub digest: String,
    pub size_bytes: usize,
}

pub enum WriteOp {
    Write {
        content: String,
    },
    Edit {
        old_string: String,
        new_string: String,
        replace_all: bool,
    },
    Delete,
}

pub fn safe_workspace_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() || name == "." || name == ".." {
        return Err("workspace name must not be empty, `.`, or `..`".into());
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(format!(
            "invalid workspace name `{name}`: use only ASCII letters, digits, `.`, `_`, `-`"
        ));
    }
    Ok(name.to_string())
}

pub fn safe_rel_path(raw: &str) -> Result<PathBuf, String> {
    let norm = raw.trim().replace('\\', "/");
    if norm.is_empty() || norm.contains('\0') || norm.starts_with('/') {
        return Err(format!("invalid relative path `{raw}`"));
    }
    let mut out = PathBuf::new();
    for comp in Path::new(&norm).components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            _ => return Err(format!("path traversal forbidden in `{raw}`")),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(format!("invalid relative path `{raw}`"));
    }
    Ok(out)
}

fn ws_dir(root: &Path, name: &str) -> Result<PathBuf, String> {
    Ok(root.join(safe_workspace_name(name)?))
}

pub fn init_workspace(
    root: &Path,
    name: &str,
    spec: &TemplateSpec<'_>,
    overwrite: bool,
) -> Result<Vec<String>, String> {
    let dir = ws_dir(root, name)?;
    if dir.exists() && !overwrite {
        return Err(format!(
            "workspace `{name}` already exists (pass overwrite: true to replace)"
        ));
    }
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("clear workspace: {e}"))?;
    }
    let files = generate(spec);
    let mut written = Vec::with_capacity(files.len());
    for file in files {
        let rel = safe_rel_path(&file.rel_path)?;
        let dst = dir.join(&rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&dst, file.content.as_bytes()).map_err(|e| e.to_string())?;
        written.push(file.rel_path);
    }
    Ok(written)
}

pub fn import_workspace_files(
    root: &Path,
    name: &str,
    manifest_json: &str,
    files: &BTreeMap<String, String>,
    overwrite: bool,
) -> Result<Vec<String>, String> {
    let dir = ws_dir(root, name)?;
    if dir.exists() && !overwrite {
        return Err(format!(
            "workspace `{name}` already exists (pass overwrite: true to replace)"
        ));
    }
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("clear workspace: {e}"))?;
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("module.json"), manifest_json.as_bytes()).map_err(|e| e.to_string())?;
    let mut written = vec!["module.json".to_string()];
    for (rel_str, text) in files {
        let rel = safe_rel_path(rel_str)?;
        let dst = dir.join(&rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&dst, text.as_bytes()).map_err(|e| e.to_string())?;
        written.push(rel_str.clone());
    }
    Ok(written)
}

pub fn list_workspaces(root: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

pub fn delete_workspace(root: &Path, name: &str) -> Result<String, String> {
    let dir = ws_dir(root, name)?;
    if !dir.is_dir() {
        return Err(format!("workspace `{name}` does not exist"));
    }
    std::fs::remove_dir_all(&dir).map_err(|e| format!("delete workspace `{name}`: {e}"))?;
    Ok(format!("deleted workspace `{name}`"))
}

pub fn list_files(root: &Path, name: &str) -> Result<Vec<String>, String> {
    let dir = ws_dir(root, name)?;
    if !dir.is_dir() {
        return Err(format!("workspace `{name}` does not exist"));
    }
    let mut out = Vec::new();
    for entry in WalkDir::new(&dir).follow_links(false) {
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry.path().strip_prefix(&dir).map_err(|e| e.to_string())?;
        out.push(slash_rel(rel));
    }
    out.sort();
    Ok(out)
}

pub fn read_file_lines(
    root: &Path,
    name: &str,
    rel_path: &str,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<String, String> {
    let dir = ws_dir(root, name)?;
    let full = dir.join(safe_rel_path(rel_path)?);
    let text = std::fs::read_to_string(&full).map_err(|e| format!("read `{rel_path}`: {e}"))?;
    let lines: Vec<&str> = text.lines().collect();
    let start = offset.unwrap_or(1).saturating_sub(1).min(lines.len());
    let count = limit.unwrap_or(500).min(2000);
    let end = start.saturating_add(count).min(lines.len());
    let mut out = String::new();
    for (idx, line) in lines[start..end].iter().enumerate() {
        out.push_str(&format!("{}|{line}\n", start + idx + 1));
    }
    Ok(out)
}

pub fn write_or_edit_file(
    root: &Path,
    name: &str,
    rel_path: &str,
    op: WriteOp,
) -> Result<String, String> {
    let dir = ws_dir(root, name)?;
    let rel = safe_rel_path(rel_path)?;
    let full = dir.join(&rel);
    match op {
        WriteOp::Write { content } => {
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&full, content.as_bytes()).map_err(|e| e.to_string())?;
            Ok(format!("wrote `{rel_path}` ({} bytes)", content.len()))
        }
        WriteOp::Edit {
            old_string,
            new_string,
            replace_all,
        } => {
            let text =
                std::fs::read_to_string(&full).map_err(|e| format!("read `{rel_path}`: {e}"))?;
            let matches = text.matches(&old_string).count();
            if matches == 0 {
                return Err(format!("`old_string` not found in `{rel_path}`"));
            }
            if !replace_all && matches > 1 {
                return Err(format!(
                    "`old_string` matched {matches} times in `{rel_path}`; provide more context or set replace_all: true"
                ));
            }
            let updated = if replace_all {
                text.replace(&old_string, &new_string)
            } else {
                text.replacen(&old_string, &new_string, 1)
            };
            std::fs::write(&full, updated.as_bytes()).map_err(|e| e.to_string())?;
            Ok(format!("edited `{rel_path}` ({matches} replacement(s))"))
        }
        WriteOp::Delete => {
            if full.is_file() {
                std::fs::remove_file(&full).map_err(|e| e.to_string())?;
                Ok(format!("deleted `{rel_path}`"))
            } else {
                Err(format!("file `{rel_path}` does not exist"))
            }
        }
    }
}

pub fn validate_workspace(root: &Path, name: &str) -> Result<CheckReport, String> {
    let dir = ws_dir(root, name)?;
    let manifest_json = std::fs::read_to_string(dir.join("module.json"))
        .map_err(|e| format!("read module.json: {e}"))?;
    let val: Value =
        serde_json::from_str(&manifest_json).map_err(|e| format!("invalid module.json: {e}"))?;
    let id = val
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let version = val
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let protocol = val
        .get("protocol")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    if id.is_empty() {
        errors.push("module.json missing `id`".into());
    } else if !id.contains('/') {
        errors.push("module.json `id` must be `local/<name>` or `<registry>/<repo>`".into());
    }
    if version.is_empty() {
        errors.push("module.json missing `version`".into());
    }
    if protocol != DEFAULT_PROTOCOL {
        errors.push(format!(
            "module.json `protocol` must be `{DEFAULT_PROTOCOL}`, got `{protocol}`"
        ));
    }
    if val.get("wasm").and_then(Value::as_str) != Some(JS_RUNTIME_WASM) {
        errors.push(format!("module.json `wasm` must be `{JS_RUNTIME_WASM}`"));
    }
    if val.get("assets").and_then(Value::as_str) != Some("assets") {
        errors.push("module.json `assets` must be `assets`".into());
    }

    let assets_dir = dir.join("assets");
    if !assets_dir.join("main.js").is_file() {
        errors.push("missing entry script `assets/main.js`".into());
    }
    if assets_dir.is_dir() {
        check_js_and_html(&assets_dir, &mut errors, &mut warnings);
    }
    if errors.is_empty() {
        check_headless_surface(&val, &assets_dir.join("main.js"), &mut warnings);
        check_license_declaration(&val, &mut warnings);
    }

    Ok(CheckReport {
        workspace: name.to_string(),
        id,
        version,
        protocol,
        manifest_json,
        errors,
        warnings,
    })
}

#[derive(Clone)]
struct WorkspaceAssetsLoader {
    assets_dir: PathBuf,
}

impl WorkspaceAssetsLoader {
    fn resolve_path(&self, base: &str, name: &str) -> Option<PathBuf> {
        if let Some(rest) = name.strip_prefix("/assets/") {
            resolve_checked_spec(&self.assets_dir, Path::new(""), rest, true)
        } else if name.starts_with("./") || name.starts_with("../") {
            let base_rel = base.strip_prefix("/assets/").unwrap_or("main.js");
            let parent = Path::new(base_rel)
                .parent()
                .unwrap_or_else(|| Path::new(""));
            resolve_checked_spec(&self.assets_dir, parent, name, true)
        } else {
            None
        }
    }
}

impl Resolver for WorkspaceAssetsLoader {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> JsResult<String> {
        let full = self
            .resolve_path(base, name)
            .ok_or_else(|| rquickjs::Error::new_resolving(base, name))?;
        let rel = full
            .strip_prefix(&self.assets_dir)
            .map(slash_rel)
            .map_err(|_| rquickjs::Error::new_resolving(base, name))?;
        Ok(format!("/assets/{rel}"))
    }
}

impl Loader for WorkspaceAssetsLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        path: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> JsResult<Module<'js>> {
        let rel = path
            .strip_prefix("/assets/")
            .ok_or_else(|| rquickjs::Error::new_loading(path))?;
        let full = resolve_checked_spec(&self.assets_dir, Path::new(""), rel, false)
            .ok_or_else(|| rquickjs::Error::new_loading(path))?;
        let src = std::fs::read(&full)?;
        Module::declare(ctx.clone(), path, src)
    }
}

fn check_js_and_html(assets_dir: &Path, errors: &mut Vec<String>, warnings: &mut Vec<String>) {
    let rt = match Runtime::new() {
        Ok(r) => r,
        Err(e) => {
            errors.push(format!("quickjs init failed: {e}"));
            return;
        }
    };
    let loader = WorkspaceAssetsLoader {
        assets_dir: assets_dir.to_path_buf(),
    };
    rt.set_loader(loader.clone(), loader);
    let ctx = match Context::full(&rt) {
        Ok(c) => c,
        Err(e) => {
            errors.push(format!("quickjs context failed: {e}"));
            return;
        }
    };
    for entry in WalkDir::new(assets_dir).follow_links(false) {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                errors.push(e.to_string());
                continue;
            }
        };
        if entry.file_type().is_symlink() {
            errors.push(format!("symlink forbidden: `{}`", entry.path().display()));
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(assets_dir)
            .map(slash_rel)
            .unwrap_or_default();
        let ext = entry
            .path()
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        if ext == "js" || ext == "mjs" {
            let src = text.as_str();
            let mod_name = format!("/assets/{rel}");
            ctx.with(|c| {
                if let Err(err) = Module::declare(c.clone(), mod_name, src).catch(&c) {
                    let msg = match err {
                        CaughtError::Exception(ex) => {
                            ex.message().unwrap_or_else(|| "syntax error".into())
                        }
                        other => format!("{other:?}"),
                    };
                    errors.push(format!("JS syntax error in `assets/{rel}`: {msg}"));
                }
            });
            check_import_targets(assets_dir, &rel, src, errors);
            if rel == "main.js" {
                check_partial_peer_activation(src, warnings);
            }
        } else if ext == "html" || ext == "htm" {
            if has_inline_script(&text) {
                errors.push(format!(
                    "inline <script> forbidden by CSP in `assets/{rel}`"
                ));
            }
            if has_inline_event_attr(&text) {
                errors.push(format!(
                    "inline DOM event handler (e.g. onclick=) forbidden by CSP in `assets/{rel}`; use addEventListener in external JS"
                ));
            }
        }
        if rel.starts_with("ui/") && text.contains("http://") {
            warnings.push(format!(
                "hardcoded http:// URL in `assets/{rel}`; prefer relative ./api/... endpoints"
            ));
        }
    }
}

fn has_inline_script(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(pos) = rest.find("<script") {
        let after = &rest[pos + 7..];
        let Some(gt) = after.find('>') else {
            break;
        };
        if !after[..gt].contains("src=") {
            return true;
        }
        rest = &after[gt + 1..];
    }
    false
}

fn has_inline_event_attr(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let Some(gt_rel) = lower[i..].find('>') else {
            break;
        };
        let tag = &lower[i + 1..i + gt_rel];
        if !tag.starts_with('/') && !tag.starts_with('!') && tag_has_on_handler(tag) {
            return true;
        }
        i += gt_rel + 1;
    }
    false
}

fn tag_has_on_handler(tag: &str) -> bool {
    let b = tag.as_bytes();
    let mut i = 0;
    while i + 4 < b.len() {
        if b[i].is_ascii_whitespace()
            && b[i + 1] == b'o'
            && b[i + 2] == b'n'
            && b[i + 3].is_ascii_alphabetic()
        {
            let mut j = i + 3;
            while j < b.len() && b[j].is_ascii_alphabetic() {
                j += 1;
            }
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if b.get(j) == Some(&b'=') {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn check_partial_peer_activation(src: &str, warnings: &mut Vec<String>) {
    let guard_idx = src
        .find("ctx.role !== \"central\"")
        .or_else(|| src.find("ctx.role !== 'central'"));
    let Some(idx) = guard_idx else {
        return;
    };
    let before = &src[..idx];
    if before.contains("ctx.subscribe(")
        || before.contains("ride.bus.subscribe(")
        || before.contains("ride.http.onRequest(")
    {
        warnings.push(
            "`assets/main.js` registers subscriptions or HTTP handlers before `if (ctx.role !== \"central\") return;`; this activates Peer instances (`peer_origin_url` with split Peer-local `/module` state). Move the role guard to line 1 of `start(ctx)` unless Peer-local execution is intentional.".into(),
        );
    }
}

fn check_headless_surface(manifest: &Value, main_js: &Path, warnings: &mut Vec<String>) {
    let has_channel_surface = manifest
        .pointer("/asyncapi/channels")
        .and_then(Value::as_object)
        .is_some_and(|channels| {
            channels.values().any(|ch| {
                ch.get("address").and_then(Value::as_str).is_some_and(|a| {
                    a == "chat/ext/miniapps"
                        || a == "tauri/ext/entries"
                        || a.starts_with("agent/ext/")
                })
            })
        });
    if has_channel_surface {
        return;
    }
    if std::fs::read_to_string(main_js).is_ok_and(|src| src.contains("ride.ratatui")) {
        return;
    }
    warnings.push(
        "headless service module: declares no UI entry (`chat/ext/miniapps` / `tauri/ext/entries`), TUI route (`ride.ratatui`), or Agent tools (`agent/ext/tool-catalog`); combine with `agent_tools` or `mini_app` if direct Agent or user interaction is expected.".into(),
    );
}

fn check_license_declaration(manifest: &Value, warnings: &mut Vec<String>) {
    let channels = manifest
        .pointer("/asyncapi/channels")
        .and_then(Value::as_object);
    let operations = manifest
        .pointer("/asyncapi/operations")
        .and_then(Value::as_object);
    let declared = match (channels, operations) {
        (Some(ch_map), Some(op_map)) => op_map.values().any(|op| {
            op.get("action").and_then(Value::as_str) == Some("receive")
                && op.get("x-mode").and_then(Value::as_str) == Some("gather")
                && matches!(
                    op.get("x-locality").and_then(Value::as_str),
                    None | Some("any")
                )
                && op
                    .pointer("/channel/$ref")
                    .and_then(Value::as_str)
                    .and_then(|r| r.strip_prefix("#/channels/"))
                    .and_then(|k| ch_map.get(k))
                    .and_then(|ch| ch.get("address"))
                    .and_then(Value::as_str)
                    == Some(crate::contract::channels::KERNEL_EXT_LICENSES)
        }),
        _ => false,
    };
    if !declared {
        warnings.push(
            "missing `kernel/ext/licenses` gather declaration: add channel `kernelExtLicenses` (`address: \"kernel/ext/licenses\"`) with operation `action: \"receive\"`, `x-mode: \"gather\"`, `x-locality: \"any\"`, and reply `{ dependencies: [...] }` (or `[]` when zero third-party deps) so `ride about` and the About view can credit dependencies.".into(),
        );
    }
}

fn check_import_targets(assets_dir: &Path, rel: &str, src: &str, errors: &mut Vec<String>) {
    let mut specs = Vec::new();
    collect_quoted_after(src, "from", &mut specs);
    collect_quoted_after(src, "import", &mut specs);
    collect_dynamic_imports(src, &mut specs);

    let (base_root, base_rel) = match rel.strip_prefix("ui/") {
        Some(ui_rel) => (assets_dir.join("ui"), ui_rel),
        None => (assets_dir.to_path_buf(), rel),
    };
    let is_ui = rel.starts_with("ui/");

    for spec in specs {
        let target_opt = if spec.starts_with("./") || spec.starts_with("../") {
            let parent = Path::new(base_rel)
                .parent()
                .unwrap_or_else(|| Path::new(""));
            resolve_checked_spec(&base_root, parent, &spec, !is_ui)
        } else if !is_ui && let Some(rest) = spec.strip_prefix("/assets/") {
            resolve_checked_spec(&base_root, Path::new(""), rest, true)
        } else {
            continue;
        };
        if target_opt.is_none() {
            errors.push(format!("unresolved import `{spec}` in `assets/{rel}`"));
        }
    }
}

fn collect_quoted_after(src: &str, kw: &str, out: &mut Vec<String>) {
    let bytes = src.as_bytes();
    let kw_bytes = kw.as_bytes();
    let mut i = 0;
    while i + kw_bytes.len() < bytes.len() {
        if &bytes[i..i + kw_bytes.len()] != kw_bytes {
            i += 1;
            continue;
        }
        let prev_ok = i == 0
            || !(bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'_'
                || bytes[i - 1] == b'$');
        let mut j = i + kw_bytes.len();
        if !prev_ok || !bytes.get(j).is_some_and(|b| b.is_ascii_whitespace()) {
            i += 1;
            continue;
        }
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if let Some((lit, next)) = read_js_string(src, j) {
            out.push(lit);
            i = next;
        } else {
            i += 1;
        }
    }
}

fn collect_dynamic_imports(src: &str, out: &mut Vec<String>) {
    let bytes = src.as_bytes();
    let kw = b"import";
    let mut i = 0;
    while i + kw.len() < bytes.len() {
        if &bytes[i..i + kw.len()] != kw {
            i += 1;
            continue;
        }
        let prev_ok = i == 0
            || !(bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'_'
                || bytes[i - 1] == b'$');
        let mut j = i + kw.len();
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if !prev_ok || bytes.get(j) != Some(&b'(') {
            i += 1;
            continue;
        }
        j += 1;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if let Some((lit, next)) = read_js_string(src, j) {
            out.push(lit);
            i = next;
        } else {
            i += 1;
        }
    }
}

fn read_js_string(src: &str, start: usize) -> Option<(String, usize)> {
    let bytes = src.as_bytes();
    let quote = *bytes.get(start)?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let mut end = start + 1;
    while end < bytes.len() {
        if bytes[end] == b'\\' {
            end += 2;
            continue;
        }
        if bytes[end] == quote {
            return Some((src[start + 1..end].to_string(), end + 1));
        }
        if bytes[end] == b'\n' {
            return None;
        }
        end += 1;
    }
    None
}

fn resolve_checked_spec(
    root: &Path,
    parent: &Path,
    spec: &str,
    allow_extless: bool,
) -> Option<PathBuf> {
    if spec.contains('\\') || spec.contains('\0') {
        return None;
    }
    let mut parts: Vec<String> = parent
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    for seg in spec.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other.to_string()),
        }
    }
    if parts.is_empty() {
        return None;
    }
    let mut full = root.to_path_buf();
    for seg in &parts {
        full.push(seg);
    }
    if full.is_file() {
        return Some(full);
    }
    if allow_extless && full.extension().is_none() {
        for ext in ["js", "mjs"] {
            let mut cand = root.to_path_buf();
            for seg in &parts[..parts.len() - 1] {
                cand.push(seg);
            }
            cand.push(format!("{}.{ext}", parts[parts.len() - 1]));
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn slash_rel(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let mut out = String::with_capacity(64);
    for b in hasher.finalize() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn append_tar_file(builder: &mut Builder<Vec<u8>>, path: &str, data: &[u8]) -> Result<(), String> {
    let mut hdr = Header::new_gnu();
    hdr.set_size(data.len() as u64);
    hdr.set_mode(0o644);
    hdr.set_uid(0);
    hdr.set_gid(0);
    hdr.set_mtime(0);
    hdr.set_cksum();
    builder
        .append_data(&mut hdr, path, data)
        .map_err(|e| format!("tar append `{path}`: {e}"))
}

fn pack_assets_tar_gz(assets_dir: &Path) -> Result<Vec<u8>, String> {
    let mut files: BTreeMap<String, PathBuf> = BTreeMap::new();
    for entry in WalkDir::new(assets_dir).follow_links(false) {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.file_type().is_symlink() {
            return Err(format!("symlink forbidden: {}", entry.path().display()));
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(assets_dir)
            .map_err(|e| e.to_string())?;
        files.insert(slash_rel(rel), entry.path().to_path_buf());
    }
    let mut inner = Builder::new(Vec::new());
    inner.mode(tar::HeaderMode::Deterministic);
    for (rel, full) in files {
        let data = std::fs::read(&full).map_err(|e| e.to_string())?;
        append_tar_file(&mut inner, &rel, &data)?;
    }
    let tar_bytes = inner.into_inner().map_err(|e| e.to_string())?;
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&tar_bytes).map_err(|e| e.to_string())?;
    gz.finish().map_err(|e| e.to_string())
}

pub fn pack_workspace_oci_tar(
    root: &Path,
    name: &str,
    runtime_wasm_bytes: &[u8],
) -> Result<(Vec<u8>, PackSummary), String> {
    if runtime_wasm_bytes.len() < 8
        || &runtime_wasm_bytes[0..4] != b"\0asm"
        || runtime_wasm_bytes[4..8] != [0x0d, 0x00, 0x01, 0x00]
    {
        return Err("bundled ride_js_runtime.wasm is missing or not a WASM component".into());
    }
    let dir = ws_dir(root, name)?;
    let manifest_bytes =
        std::fs::read(dir.join("module.json")).map_err(|e| format!("read module.json: {e}"))?;
    let manifest_val: Value =
        serde_json::from_slice(&manifest_bytes).map_err(|e| format!("parse module.json: {e}"))?;
    let id = manifest_val
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "module.json missing `id`".to_string())?
        .to_string();
    let version = manifest_val
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("0.1.0")
        .to_string();

    let mut blobs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut insert_blob = |data: Vec<u8>| -> (String, usize) {
        let hash = sha256_hex(&data);
        let len = data.len();
        blobs.entry(hash.clone()).or_insert(data);
        (hash, len)
    };

    let (wasm_hash, wasm_len) = insert_blob(runtime_wasm_bytes.to_vec());
    let (meta_hash, meta_len) = insert_blob(manifest_bytes);
    let gz_bytes = pack_assets_tar_gz(&dir.join("assets"))?;
    let (assets_hash, assets_len) = insert_blob(gz_bytes);
    let cfg = json!({
        "architecture": "wasm",
        "os": "wasip3",
        "layerDigests": [format!("sha256:{wasm_hash}")]
    });
    let (cfg_hash, cfg_len) = insert_blob(serde_json::to_vec(&cfg).map_err(|e| e.to_string())?);

    let oci_manifest = json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST_MEDIA_TYPE,
        "config": {
            "mediaType": WASM_CONFIG_MEDIA_TYPE,
            "digest": format!("sha256:{cfg_hash}"),
            "size": cfg_len
        },
        "layers": [
            {
                "mediaType": RIDE_WASM_MEDIA_TYPE,
                "digest": format!("sha256:{wasm_hash}"),
                "size": wasm_len,
                "annotations": { "org.opencontainers.image.title": JS_RUNTIME_WASM }
            },
            {
                "mediaType": RIDE_MODULE_METADATA_MEDIA_TYPE,
                "digest": format!("sha256:{meta_hash}"),
                "size": meta_len,
                "annotations": { "org.opencontainers.image.title": "module.json" }
            },
            {
                "mediaType": RIDE_ASSETS_LAYER_MEDIA_TYPE,
                "digest": format!("sha256:{assets_hash}"),
                "size": assets_len,
                "annotations": {
                    "org.opencontainers.image.title": "assets.tar.gz",
                    "dev.ride.assets.prefix": "assets"
                }
            }
        ],
        "annotations": {
            "org.opencontainers.image.title": id,
            "org.opencontainers.image.version": version
        }
    });
    let (img_hash, img_len) =
        insert_blob(serde_json::to_vec(&oci_manifest).map_err(|e| e.to_string())?);
    let index = json!({
        "schemaVersion": 2,
        "mediaType": OCI_INDEX_MEDIA_TYPE,
        "manifests": [{
            "mediaType": OCI_MANIFEST_MEDIA_TYPE,
            "digest": format!("sha256:{img_hash}"),
            "size": img_len,
            "annotations": {
                "org.opencontainers.image.ref.name": version,
                "org.opencontainers.image.title": id
            }
        }]
    });
    let index_bytes = serde_json::to_vec(&index).map_err(|e| e.to_string())?;
    let mut outer = Builder::new(Vec::new());
    outer.mode(tar::HeaderMode::Deterministic);
    append_tar_file(
        &mut outer,
        "oci-layout",
        br#"{"imageLayoutVersion":"1.0.0"}"#,
    )?;
    append_tar_file(&mut outer, "index.json", &index_bytes)?;
    for (hash, data) in blobs {
        append_tar_file(&mut outer, &format!("blobs/sha256/{hash}"), &data)?;
    }
    let archive = outer.into_inner().map_err(|e| e.to_string())?;
    Ok((
        archive.clone(),
        PackSummary {
            id,
            version,
            digest: format!("sha256:{img_hash}"),
            size_bytes: archive.len(),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::templates::TemplateKind;

    #[test]
    fn workspace_lifecycle_validates_syntax_and_packs_deterministically() {
        let tmp = tempfile::tempdir().unwrap();
        let spec = TemplateSpec {
            id: "local/notes-app",
            slug: "notes-app",
            version: "0.1.0",
            title: "Notes App",
            template: TemplateKind::MiniApp,
        };
        let files = init_workspace(tmp.path(), "notes", &spec, false).unwrap();
        assert!(files.contains(&"assets/main.js".to_string()));
        assert!(files.contains(&"assets/ui/index.html".to_string()));

        assert!(
            write_or_edit_file(
                tmp.path(),
                "notes",
                "../escape.js",
                WriteOp::Write {
                    content: "bad".into()
                }
            )
            .is_err()
        );

        let report = validate_workspace(tmp.path(), "notes").unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(
            !report
                .warnings
                .iter()
                .any(|w| w.contains("kernel/ext/licenses")),
            "generated template should declare kernel/ext/licenses: {:?}",
            report.warnings
        );

        let dummy_wasm = b"\0asm\x0d\x00\x01\x00";
        let (t1, s1) = pack_workspace_oci_tar(tmp.path(), "notes", dummy_wasm).unwrap();
        let (t2, s2) = pack_workspace_oci_tar(tmp.path(), "notes", dummy_wasm).unwrap();
        assert_eq!(s1.digest, s2.digest);
        assert_eq!(t1, t2);
        let text = String::from_utf8_lossy(&t1);
        assert!(text.contains(RIDE_WASM_MEDIA_TYPE));
        assert!(text.contains(RIDE_MODULE_METADATA_MEDIA_TYPE));
        assert!(text.contains(RIDE_ASSETS_LAYER_MEDIA_TYPE));

        write_or_edit_file(
            tmp.path(),
            "notes",
            "assets/main.js",
            WriteOp::Write {
                content: "const x = ;".into(),
            },
        )
        .unwrap();
        let bad = validate_workspace(tmp.path(), "notes").unwrap();
        assert!(
            bad.errors.iter().any(|e| e.contains("JS syntax error")),
            "{:?}",
            bad.errors
        );
    }

    #[test]
    fn edit_requires_unique_match_and_flags_inline_script() {
        let tmp = tempfile::tempdir().unwrap();
        let spec = TemplateSpec {
            id: "local/svc",
            slug: "svc",
            version: "0.1.0",
            title: "Svc",
            template: TemplateKind::Service,
        };
        init_workspace(tmp.path(), "svc", &spec, false).unwrap();
        write_or_edit_file(
            tmp.path(),
            "svc",
            "assets/ui/index.html",
            WriteOp::Write {
                content: "<html><script>alert(1)</script></html>".into(),
            },
        )
        .unwrap();
        let report = validate_workspace(tmp.path(), "svc").unwrap();
        assert!(report.errors.iter().any(|e| e.contains("inline <script>")));

        write_or_edit_file(
            tmp.path(),
            "svc",
            "assets/main.js",
            WriteOp::Write {
                content: "let a = 1; let b = 1;".into(),
            },
        )
        .unwrap();
        assert!(
            write_or_edit_file(
                tmp.path(),
                "svc",
                "assets/main.js",
                WriteOp::Edit {
                    old_string: "1".into(),
                    new_string: "2".into(),
                    replace_all: false,
                }
            )
            .is_err()
        );
        write_or_edit_file(
            tmp.path(),
            "svc",
            "assets/main.js",
            WriteOp::Edit {
                old_string: "1".into(),
                new_string: "2".into(),
                replace_all: true,
            },
        )
        .unwrap();
        let text = read_file_lines(tmp.path(), "svc", "assets/main.js", None, None).unwrap();
        assert!(text.contains("let a = 2; let b = 2;"));
    }

    #[test]
    fn checks_relative_imports_bare_id_and_deletes_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let spec = TemplateSpec {
            id: "local/imp",
            slug: "imp",
            version: "0.1.0",
            title: "Imp",
            template: TemplateKind::Service,
        };
        init_workspace(tmp.path(), "imp", &spec, false).unwrap();
        write_or_edit_file(
            tmp.path(),
            "imp",
            "assets/helper.js",
            WriteOp::Write {
                content: "export const value = 42;\n".into(),
            },
        )
        .unwrap();
        write_or_edit_file(
            tmp.path(),
            "imp",
            "assets/main.js",
            WriteOp::Write {
                content: "import { value } from './helper.js';\nexport async function start() { return value; }\n".into(),
            },
        )
        .unwrap();
        let ok = validate_workspace(tmp.path(), "imp").unwrap();
        assert!(ok.errors.is_empty(), "{:?}", ok.errors);

        write_or_edit_file(
            tmp.path(),
            "imp",
            "assets/main.js",
            WriteOp::Write {
                content: "import { missing } from './missing.js';\nexport async function start() { return missing; }\n".into(),
            },
        )
        .unwrap();
        let bad_imp = validate_workspace(tmp.path(), "imp").unwrap();
        assert!(
            bad_imp
                .errors
                .iter()
                .any(|e| e.contains("unresolved import `./missing.js`")),
            "{:?}",
            bad_imp.errors
        );

        write_or_edit_file(
            tmp.path(),
            "imp",
            "module.json",
            WriteOp::Edit {
                old_string: "\"local/imp\"".into(),
                new_string: "\"counter\"".into(),
                replace_all: false,
            },
        )
        .unwrap();
        let bad_id = validate_workspace(tmp.path(), "imp").unwrap();
        assert!(
            bad_id
                .errors
                .iter()
                .any(|e| e.contains("must be `local/<name>`")),
            "{:?}",
            bad_id.errors
        );

        delete_workspace(tmp.path(), "imp").unwrap();
        assert!(!tmp.path().join("imp").exists());
    }

    #[test]
    fn warns_on_headless_service_partial_peer_activation_and_inline_event_attr() {
        let tmp = tempfile::tempdir().unwrap();
        let spec = TemplateSpec {
            id: "local/warn-svc",
            slug: "warn-svc",
            version: "0.1.0",
            title: "Warn Svc",
            template: TemplateKind::Service,
        };
        init_workspace(tmp.path(), "warn-svc", &spec, false).unwrap();
        let headless = validate_workspace(tmp.path(), "warn-svc").unwrap();
        assert!(headless.errors.is_empty(), "{:?}", headless.errors);
        assert!(
            headless
                .warnings
                .iter()
                .any(|w| w.contains("headless service module")),
            "{:?}",
            headless.warnings
        );

        write_or_edit_file(
            tmp.path(),
            "warn-svc",
            "assets/main.js",
            WriteOp::Write {
                content: "export async function start(ctx) {\n  const s = await ctx.subscribe('warn-svc/rpc');\n  if (ctx.role !== \"central\") return;\n  return s;\n}\n".into(),
            },
        )
        .unwrap();
        let partial = validate_workspace(tmp.path(), "warn-svc").unwrap();
        assert!(
            partial
                .warnings
                .iter()
                .any(|w| w.contains("before `if (ctx.role !== \"central\") return;`")),
            "{:?}",
            partial.warnings
        );

        write_or_edit_file(
            tmp.path(),
            "warn-svc",
            "assets/ui/index.html",
            WriteOp::Write {
                content: "<html><body><button onclick=\"boom()\">Hi</button></body></html>".into(),
            },
        )
        .unwrap();
        let inline = validate_workspace(tmp.path(), "warn-svc").unwrap();
        assert!(
            inline
                .errors
                .iter()
                .any(|e| e.contains("inline DOM event handler")),
            "{:?}",
            inline.errors
        );
    }

    #[test]
    fn warns_when_kernel_ext_licenses_is_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let spec = TemplateSpec {
            id: "local/no-lic",
            slug: "no-lic",
            version: "0.1.0",
            title: "No Lic",
            template: TemplateKind::MiniApp,
        };
        init_workspace(tmp.path(), "no-lic", &spec, false).unwrap();
        let ok = validate_workspace(tmp.path(), "no-lic").unwrap();
        assert!(
            !ok.warnings
                .iter()
                .any(|w| w.contains("kernel/ext/licenses")),
            "{:?}",
            ok.warnings
        );

        write_or_edit_file(
            tmp.path(),
            "no-lic",
            "module.json",
            WriteOp::Edit {
                old_string: "\"action\": \"receive\"".into(),
                new_string: "\"action\": \"send\"".into(),
                replace_all: true,
            },
        )
        .unwrap();
        let missing = validate_workspace(tmp.path(), "no-lic").unwrap();
        assert!(
            missing
                .warnings
                .iter()
                .any(|w| w.contains("missing `kernel/ext/licenses`")),
            "{:?}",
            missing.warnings
        );
    }
}
