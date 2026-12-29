//! Foundry zero-dispatch tool specs, authoring instructions, and execution handlers.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use crate::contract::{
    InstructionSection, ToolDisplayMeta, ToolDisplayStyle, ToolExecuteRequest, ToolExecuteResponse,
    ToolSpec,
};
use crate::ride::kernel::bus::{self, RequestNode, RequestOptions};
use crate::templates::{TemplateKind, TemplateSpec};
use crate::workspace::{
    WriteOp, delete_workspace, import_workspace_files, init_workspace, list_files, list_workspaces,
    pack_workspace_oci_tar, read_file_lines, validate_workspace, write_or_edit_file,
};

const WORKSPACES_ROOT: &str = "/module/workspaces";
const RUNTIME_WASM_PATH: &str = "/assets/ride_js_runtime.wasm";
const MODULES_CHANNEL: &str = crate::contract::channels::KERNEL_MODULES;
const MODULES_INSTALL_CHANNEL: &str = crate::contract::channels::KERNEL_MODULES_INSTALL;
const RPC_TIMEOUT_MS: u64 = 180_000;
const INSTRUCTION_MD: &str = include_str!("instruction.md");
const REFERENCE_DOC: &str = include_str!("reference.md");

pub fn instruction_sections() -> Vec<InstructionSection> {
    vec![InstructionSection {
        id: "ride-foundry-js-authoring".to_string(),
        priority: 40,
        content: INSTRUCTION_MD.trim().to_string(),
    }]
}

fn tool_display(
    icon: &str,
    label_en: &str,
    label_zh: &str,
    running_en: &str,
    running_zh: &str,
    summary_key: Option<&str>,
    location_key: Option<&str>,
) -> Option<ToolDisplayMeta> {
    Some(ToolDisplayMeta {
        icon: Some(icon.to_string()),
        label: Some(label_en.to_string()),
        label_i18n: Some(BTreeMap::from([("zh".to_string(), label_zh.to_string())])),
        running_label: Some(running_en.to_string()),
        running_label_i18n: Some(BTreeMap::from([("zh".to_string(), running_zh.to_string())])),
        style: ToolDisplayStyle::Prose,
        tail_preview: false,
        summary_key: summary_key.map(str::to_string),
        location_key: location_key.map(str::to_string),
    })
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "foundry_init".into(),
            description: "Create a draft JS module workspace from a template or import an already-installed module (`from_installed`). Prefer combining `agent_tools` (live self-testing next turn) and/or `mini_app` for interactive modules; use `service` only for headless internal RPC.".into(),
            input_schema_json: json!({
                "type": "object",
                "required": ["workspace"],
                "properties": {
                    "workspace": { "type": "string", "description": "Draft workspace directory name under `/module/workspaces/` (ASCII letters, digits, `.`, `_`, `-`)." },
                    "template": {
                        "type": "string",
                        "enum": ["agent_tools", "mini_app", "tauri_entry", "service"],
                        "description": "`agent_tools`: injects callable Agent tools next turn; `mini_app`: Chat MiniApp UI; `tauri_entry`: top-level Tauri tab/activity; `service`: headless RPC only (no UI or Agent tools)."
                    },
                    "from_installed": { "type": "string", "description": "Canonical module ID of an installed JS (`ride_js_runtime.wasm`) module to export and import into this draft workspace for iterative editing (non-UTF-8 binary assets are skipped)." },
                    "id": { "type": "string", "description": "Module ID (`local/<name>` or `<registry>/<repo>`). Bare names auto-normalize to `local/<name>`." },
                    "title": { "type": "string", "description": "Human-readable module title." },
                    "version": { "type": "string", "description": "SemVer string (defaults to `0.1.0`)." },
                    "overwrite": { "type": "boolean", "description": "Replace an existing draft workspace of the same name." }
                }
            }).to_string(),
            display: tool_display("folder-plus", "Init Module", "初始化模块", "Initializing Module", "正在初始化模块", Some("workspace"), None),
        },
        ToolSpec {
            name: "foundry_read".into(),
            description: "Read the built-in API/AsyncAPI reference (`doc: \"reference\"`), list draft workspaces, list files in a workspace, or read a workspace file with line numbers.".into(),
            input_schema_json: json!({
                "type": "object",
                "properties": {
                    "doc": { "type": "string", "enum": ["reference"], "description": "Read built-in Foundry & `ride-js-runtime` API/AsyncAPI reference (`\"reference\"`) without creating a workspace." },
                    "workspace": { "type": "string", "description": "Draft workspace name; omit (with no `doc`) to list all workspaces." },
                    "path": { "type": "string", "description": "Relative file path inside workspace (e.g. `module.json`, `assets/main.js`); omit to list workspace files." },
                    "offset": { "type": "integer", "description": "1-indexed start line number." },
                    "limit": { "type": "integer", "description": "Maximum lines to return (default 500, max 2000)." }
                }
            }).to_string(),
            display: tool_display("file-text", "Read Module", "读取模块", "Reading Module", "正在读取模块", Some("path"), Some("workspace")),
        },
        ToolSpec {
            name: "foundry_write".into(),
            description: "Write, exact-edit (`old_string` + `new_string`), delete a file inside a draft workspace, or delete an entire draft workspace (`delete: true` without `path`).".into(),
            input_schema_json: json!({
                "type": "object",
                "required": ["workspace"],
                "properties": {
                    "workspace": { "type": "string", "description": "Draft workspace name." },
                    "path": { "type": "string", "description": "Relative path inside workspace (e.g. `assets/main.js`); omit with `delete: true` to remove the entire workspace." },
                    "content": { "type": "string", "description": "Full file contents to write (creates parent directories)." },
                    "old_string": { "type": "string", "description": "Exact existing text to replace (must be unique unless `replace_all: true`)." },
                    "new_string": { "type": "string", "description": "Replacement text for `old_string`." },
                    "replace_all": { "type": "boolean", "description": "Replace every occurrence of `old_string`." },
                    "delete": { "type": "boolean", "description": "Delete `path`, or delete the whole workspace when `path` is omitted." }
                }
            }).to_string(),
            display: tool_display("file-edit", "Edit Module", "编辑模块", "Editing Module", "正在编辑模块", Some("path"), Some("workspace")),
        },
        ToolSpec {
            name: "foundry_check".into(),
            description: "Validate a workspace: checks `module.json`, QuickJS syntax, relative ES `import` targets, HTML CSP rules (inline `<script>` and `on*=` handlers), Peer-activation, headless, and `kernel/ext/licenses` warnings, and kernel `inspect_manifest`.".into(),
            input_schema_json: json!({
                "type": "object",
                "required": ["workspace"],
                "properties": {
                    "workspace": { "type": "string", "description": "Draft workspace name to validate." }
                }
            }).to_string(),
            display: tool_display("shield-check", "Check Module", "校验模块", "Checking Module", "正在校验模块", Some("workspace"), None),
        },
        ToolSpec {
            name: "foundry_install".into(),
            description: "Validate, pack with the bundled `ride_js_runtime.wasm` into a deterministic OCI tar archive, and hot-install the workspace onto Central (and sync to all peers).".into(),
            input_schema_json: json!({
                "type": "object",
                "required": ["workspace"],
                "properties": {
                    "workspace": { "type": "string", "description": "Draft workspace name to pack and hot-install." }
                }
            }).to_string(),
            display: tool_display("package", "Install Module", "安装模块", "Installing Module", "正在安装模块", Some("workspace"), None),
        },
        ToolSpec {
            name: "foundry_manage".into(),
            description: "Inspect, self-debug, or manage installed modules on Central: `list` (includes `required_permissions`, `pending_permissions`, `warnings`, `last_error`), `version`, `manifest` (read an installed module's or remote `oci://...` module's complete self-contained `module.json` contract without assets), `http_probe` (in-kernel loopback HTTP test), `bus_probe` (single-module `request`/`gather` receive delivery + AsyncAPI schema check), `logs` (read `.ride-js.log` & mount state), `enable`, `disable`, `rollback`, `remove`, or `gc`.".into(),
            input_schema_json: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "version", "manifest", "http_probe", "bus_probe", "logs", "enable", "disable", "rollback", "remove", "gc"], "description": "Lifecycle or debugging operation to perform." },
                    "package_id": { "type": "string", "description": "Canonical module ID (required for `manifest`, `http_probe`, `bus_probe`, `logs`, `enable`, `disable`, `rollback`, `remove`). For `manifest`, also accepts a remote `oci://<registry>/<repo>[:tag]` reference." },
                    "refresh": { "type": "boolean", "description": "When `action` is `manifest` with a remote `oci://` reference, bypass the local cache and re-fetch metadata." },
                    "method": { "type": "string", "description": "HTTP method for `http_probe` (default `GET`)." },
                    "path": { "type": "string", "description": "Request path (+ optional `?query`) starting with `/` for `http_probe` (default `/`, e.g. `/api/items`)." },
                    "headers": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Optional request headers for `http_probe` (e.g. `{\"content-type\":\"application/json\"}`)." },
                    "body": { "type": "string", "description": "Optional UTF-8 request body string for `http_probe`." },
                    "channel": { "type": "string", "description": "Target receive channel on the module for `bus_probe` (e.g. `kernel/ext/licenses`, `chat/ext/miniapps`, `tauri/ext/entries`, `agent/ext/tool-catalog`, or `<ns>/rpc`)." },
                    "payload": { "type": "string", "description": "Optional UTF-8/JSON request payload string for `bus_probe` (defaults to `\"{}\"`)." },
                    "tail_lines": { "type": "integer", "description": "Maximum log lines to return for `logs` (default 100, max 500)." },
                    "clear": { "type": "boolean", "description": "When `action` is `logs`, clear `.ride-js.log` after reading." },
                    "purge": { "type": "boolean", "description": "When `action` is `remove`, also delete the module's sandbox data directory." }
                }
            }).to_string(),
            display: tool_display("boxes", "Manage Modules", "管理模块", "Managing Modules", "正在管理模块", Some("action"), Some("package_id")),
        },
    ]
}

pub async fn execute(req: &ToolExecuteRequest) -> ToolExecuteResponse {
    let args: Value = match serde_json::from_str(&req.arguments_json) {
        Ok(v) => v,
        Err(e) => return reply_err(format!("invalid arguments JSON: {e}")),
    };
    let res = match req.tool_name.as_str() {
        "foundry_init" => run_init(&args).await,
        "foundry_read" => run_read(&args),
        "foundry_write" => run_write(&args),
        "foundry_check" => run_check(&args).await,
        "foundry_install" => run_install(&args).await,
        "foundry_manage" => run_manage(&args).await,
        other => Err(format!("unknown foundry tool `{other}`")),
    };
    match res {
        Ok(v) => reply_ok(&v),
        Err(e) => reply_err(e),
    }
}

fn reply_ok(v: &Value) -> ToolExecuteResponse {
    ToolExecuteResponse {
        content_json:
            json!([{ "Text": serde_json::to_string_pretty(v).unwrap_or_else(|_| "{}".into()) }])
                .to_string(),
        is_error: false,
        stop_turn: None,
    }
}

fn reply_err(msg: String) -> ToolExecuteResponse {
    ToolExecuteResponse {
        content_json: json!([{ "Text": msg }]).to_string(),
        is_error: true,
        stop_turn: None,
    }
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("missing required string argument `{key}`"))
}

fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
}

async fn call_kernel_modules(op: Value) -> Result<Value, String> {
    let payload = serde_json::to_vec(&op).map_err(|e| e.to_string())?;
    let raw = bus::request(
        MODULES_CHANNEL.to_string(),
        payload,
        RequestOptions {
            node: RequestNode::Central,
            allow_draining: false,
            target: None,
            timeout_ms: Some(RPC_TIMEOUT_MS),
            trace_id: None,
        },
    )
    .await?;
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&raw).map_err(|e| format!("invalid kernel/modules reply: {e}"))
}

async fn call_kernel_install(archive: &[u8]) -> Result<Value, String> {
    let header = b"[]";
    let mut frame = Vec::with_capacity(4 + header.len() + archive.len());
    frame.extend_from_slice(&(header.len() as u32).to_be_bytes());
    frame.extend_from_slice(header);
    frame.extend_from_slice(archive);
    let raw = bus::request(
        MODULES_INSTALL_CHANNEL.to_string(),
        frame,
        RequestOptions {
            node: RequestNode::Central,
            allow_draining: false,
            target: None,
            timeout_ms: Some(RPC_TIMEOUT_MS),
            trace_id: None,
        },
    )
    .await?;
    serde_json::from_slice(&raw).map_err(|e| format!("invalid kernel/modules/install reply: {e}"))
}

fn normalize_init_id(raw_id: Option<&str>, ws: &str) -> String {
    let raw = raw_id.unwrap_or(ws).trim();
    if raw.contains('/') {
        raw.to_string()
    } else {
        format!("local/{}", raw.to_ascii_lowercase())
    }
}

async fn run_init(args: &Value) -> Result<Value, String> {
    let ws = req_str(args, "workspace")?;
    let overwrite = args
        .get("overwrite")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let root = Path::new(WORKSPACES_ROOT);
    if let Some(pkg_id) = opt_str(args, "from_installed") {
        let exported = call_kernel_modules(json!({
            "op": "read_package_files",
            "package_id": pkg_id
        }))
        .await?;
        let manifest_json = exported
            .get("manifest_json")
            .and_then(Value::as_str)
            .ok_or_else(|| "export missing manifest_json".to_string())?;
        let mut files = BTreeMap::new();
        if let Some(map) = exported.get("files").and_then(Value::as_object) {
            for (k, v) in map {
                if let Some(s) = v.as_str() {
                    files.insert(k.clone(), s.to_string());
                }
            }
        }
        let written = import_workspace_files(root, ws, manifest_json, &files, overwrite)?;
        return Ok(json!({
            "workspace": ws,
            "imported_from": pkg_id,
            "files": written,
            "skipped_binary_files": exported.get("skipped_binary_files").cloned().unwrap_or(json!([]))
        }));
    }
    let template: TemplateKind = serde_json::from_value(
        args.get("template")
            .cloned()
            .ok_or_else(|| "provide either `template` or `from_installed`".to_string())?,
    )
    .map_err(|e| format!("invalid `template`: {e}"))?;
    let id = normalize_init_id(opt_str(args, "id"), ws);
    let title = opt_str(args, "title").unwrap_or(ws);
    let version = opt_str(args, "version").unwrap_or("0.1.0");
    let written = init_workspace(
        root,
        ws,
        &TemplateSpec {
            id: &id,
            slug: ws,
            version,
            title,
            template,
        },
        overwrite,
    )?;
    Ok(json!({ "workspace": ws, "id": id, "files": written }))
}

fn run_read(args: &Value) -> Result<Value, String> {
    if opt_str(args, "doc") == Some("reference") {
        return Ok(json!({ "doc": "reference", "content": REFERENCE_DOC }));
    }
    let root = Path::new(WORKSPACES_ROOT);
    let Some(ws) = opt_str(args, "workspace") else {
        return Ok(json!({ "workspaces": list_workspaces(root) }));
    };
    let Some(rel) = opt_str(args, "path") else {
        return Ok(json!({ "workspace": ws, "files": list_files(root, ws)? }));
    };
    let offset = args
        .get("offset")
        .and_then(Value::as_u64)
        .map(|u| u as usize);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map(|u| u as usize);
    let content = read_file_lines(root, ws, rel, offset, limit)?;
    Ok(json!({ "workspace": ws, "path": rel, "content": content }))
}

fn run_write(args: &Value) -> Result<Value, String> {
    let ws = req_str(args, "workspace")?;
    let is_delete = args.get("delete").and_then(Value::as_bool).unwrap_or(false);
    if is_delete && opt_str(args, "path").is_none_or(|p| p == "." || p == "/") {
        let message = delete_workspace(Path::new(WORKSPACES_ROOT), ws)?;
        return Ok(json!({ "workspace": ws, "message": message }));
    }
    let rel = req_str(args, "path")?;
    let op = if is_delete {
        WriteOp::Delete
    } else if let Some(old) = args.get("old_string").and_then(Value::as_str) {
        let new = args
            .get("new_string")
            .and_then(Value::as_str)
            .ok_or_else(|| "edit requires `new_string`".to_string())?;
        let replace_all = args
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        WriteOp::Edit {
            old_string: old.to_string(),
            new_string: new.to_string(),
            replace_all,
        }
    } else if let Some(content) = args.get("content").and_then(Value::as_str) {
        WriteOp::Write {
            content: content.to_string(),
        }
    } else {
        return Err("provide `content`, `old_string`+`new_string`, or `delete: true`".into());
    };
    let message = write_or_edit_file(Path::new(WORKSPACES_ROOT), ws, rel, op)?;
    Ok(json!({ "workspace": ws, "path": rel, "message": message }))
}

async fn run_check(args: &Value) -> Result<Value, String> {
    let ws = req_str(args, "workspace")?;
    let report = validate_workspace(Path::new(WORKSPACES_ROOT), ws)?;
    let inspection = call_kernel_modules(json!({
        "op": "inspect_manifest",
        "manifest_json": report.manifest_json
    }))
    .await;
    let (kernel_ok, kernel_err) = match inspection {
        Ok(v) => (Some(v), None),
        Err(e) => (None, Some(e)),
    };
    Ok(json!({
        "workspace": report.workspace,
        "id": report.id,
        "version": report.version,
        "protocol": report.protocol,
        "errors": report.errors,
        "warnings": report.warnings,
        "kernel_inspection": kernel_ok,
        "kernel_error": kernel_err
    }))
}

async fn run_install(args: &Value) -> Result<Value, String> {
    let ws = req_str(args, "workspace")?;
    let root = Path::new(WORKSPACES_ROOT);
    let check = validate_workspace(root, ws)?;
    if !check.errors.is_empty() {
        return Err(format!("validation failed: {}", check.errors.join("; ")));
    }
    let runtime_wasm = std::fs::read(RUNTIME_WASM_PATH)
        .map_err(|e| format!("failed to read bundled `{RUNTIME_WASM_PATH}`: {e}"))?;
    let (archive, summary) = pack_workspace_oci_tar(root, ws, &runtime_wasm)?;
    let installed = call_kernel_install(&archive).await?;
    Ok(json!({ "pack": summary, "install": installed }))
}

fn decode_manifest_reply(package_id: &str, reply: &Value) -> Result<Value, String> {
    let id = reply
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("read_manifest reply for `{package_id}` missing `id`"))?;
    let version = reply
        .get("version")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("read_manifest reply for `{package_id}` missing `version`"))?;
    let raw = reply
        .get("manifest_json")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("read_manifest reply for `{package_id}` missing `manifest_json`"))?;
    let manifest: Value = serde_json::from_str(raw)
        .map_err(|e| format!("invalid manifest JSON for `{package_id}`: {e}"))?;
    Ok(json!({
        "id": id,
        "version": version,
        "manifest": manifest,
    }))
}

async fn run_manage(args: &Value) -> Result<Value, String> {
    let action = req_str(args, "action")?;
    match action {
        "list" => call_kernel_modules(json!({ "op": "list" })).await,
        "version" => call_kernel_modules(json!({ "op": "version" })).await,
        "manifest" => {
            let package_id = req_str(args, "package_id")?;
            let refresh = args
                .get("refresh")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let reply = call_kernel_modules(json!({
                "op": "read_manifest",
                "package_id": package_id,
                "refresh": refresh,
            }))
            .await?;
            decode_manifest_reply(package_id, &reply)
        }
        "gc" => call_kernel_modules(json!({ "op": "gc" })).await,
        "http_probe" => {
            let package_id = req_str(args, "package_id")?;
            let method = opt_str(args, "method").unwrap_or("GET");
            let path = opt_str(args, "path").unwrap_or("/");
            let headers = args.get("headers").cloned().unwrap_or_else(|| json!({}));
            let body = args.get("body").and_then(Value::as_str);
            call_kernel_modules(json!({
                "op": "http_probe",
                "package_id": package_id,
                "method": method,
                "path": path,
                "headers": headers,
                "body": body,
            }))
            .await
        }
        "bus_probe" => {
            let package_id = req_str(args, "package_id")?;
            let channel = req_str(args, "channel")?;
            let payload = args
                .get("payload")
                .or_else(|| args.get("body"))
                .and_then(Value::as_str);
            call_kernel_modules(json!({
                "op": "bus_probe",
                "package_id": package_id,
                "channel": channel,
                "payload": payload,
            }))
            .await
        }
        "logs" => {
            let package_id = req_str(args, "package_id")?;
            let tail_lines = args.get("tail_lines").and_then(Value::as_u64);
            let clear = args.get("clear").and_then(Value::as_bool).unwrap_or(false);
            call_kernel_modules(json!({
                "op": "read_logs",
                "package_id": package_id,
                "tail_lines": tail_lines,
                "clear": clear,
            }))
            .await
        }
        "enable" => {
            let package_id = req_str(args, "package_id")?;
            call_kernel_modules(json!({
                "op": "enable",
                "package_id": package_id,
                "approve": []
            }))
            .await
        }
        "disable" => {
            let package_id = req_str(args, "package_id")?;
            call_kernel_modules(json!({ "op": "disable", "package_id": package_id })).await
        }
        "rollback" => {
            let package_id = req_str(args, "package_id")?;
            call_kernel_modules(json!({ "op": "rollback", "package_id": package_id })).await
        }
        "remove" => {
            let package_id = req_str(args, "package_id")?;
            let purge = args.get("purge").and_then(Value::as_bool).unwrap_or(false);
            call_kernel_modules(json!({
                "op": "remove",
                "package_id": package_id,
                "purge": purge
            }))
            .await
        }
        other => Err(format!("unknown manage action `{other}`")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foundry_manage_spec_advertises_manifest_action() {
        let manage = specs()
            .into_iter()
            .find(|s| s.name == "foundry_manage")
            .expect("foundry_manage spec exists");
        let schema: Value = serde_json::from_str(&manage.input_schema_json).unwrap();
        let actions = schema["properties"]["action"]["enum"]
            .as_array()
            .expect("action enum array");
        assert!(actions.iter().any(|v| v.as_str() == Some("manifest")));
    }

    #[test]
    fn decode_manifest_reply_parses_valid_export_and_rejects_malformed_wire_fields() {
        let valid = json!({
            "id": "ghcr.io/sheason2019/ride-std-agent",
            "version": "0.1.2-dev.5",
            "manifest_json": "{\"id\":\"ghcr.io/sheason2019/ride-std-agent\",\"asyncapi\":{\"asyncapi\":\"3.0.0\"}}"
        });
        let decoded = decode_manifest_reply("ghcr.io/sheason2019/ride-std-agent", &valid).unwrap();
        assert_eq!(decoded["id"], "ghcr.io/sheason2019/ride-std-agent");
        assert_eq!(decoded["version"], "0.1.2-dev.5");
        assert_eq!(decoded["manifest"]["asyncapi"]["asyncapi"], "3.0.0");

        for bad in [
            json!({ "version": "0.1.0", "manifest_json": "{}" }),
            json!({ "id": "", "version": "0.1.0", "manifest_json": "{}" }),
            json!({ "id": "local/a", "manifest_json": "{}" }),
            json!({ "id": "local/a", "version": 123, "manifest_json": "{}" }),
            json!({ "id": "local/a", "version": "0.1.0" }),
            json!({ "id": "local/a", "version": "0.1.0", "manifest_json": "{not-json" }),
        ] {
            assert!(
                decode_manifest_reply("local/a", &bad).is_err(),
                "expected Err for {bad}"
            );
        }
    }
}
