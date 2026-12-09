//! Point-to-point `kernel::ext_http` and `kernel::module_rpc` handlers for
//! `ride-std-workspace`, exposing config, provider/model metadata, and models
//! without going through legacy `ride-std`-specific host commands.

use crate::config::{ModelEntry, RideConfig, RideConfigPatch};
use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_workspace::ext::{ExtHttpRequest, ExtHttpResponse};
use crate::server::{apply_config, workspace};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const API_TYPES: [&str; 3] = [
    "openai_chat_complete",
    "openai_responses",
    "anthropic_messages",
];
const DEFAULT_API_TYPE: &str = "openai_chat_complete";

fn meta_json() -> Value {
    let (workspace_dir, git_branch) = workspace_context();
    json!({
        "efforts": EFFORTS,
        "api_types": API_TYPES,
        "default_api_type": DEFAULT_API_TYPE,
        "workspace_dir": workspace_dir,
        "git_branch": git_branch,
    })
}

fn workspace_context() -> (Option<String>, Option<String>) {
    let cwd = crate::ride::kernel::sys::env().cwd;
    let trimmed = cwd.trim();
    if trimmed.is_empty() || trimmed == "/bundle" {
        return (None, None);
    }
    let dir = trimmed.to_string();
    let branch = resolve_git_branch(std::path::Path::new(&dir), |p| {
        crate::ride::kernel::sys::host_fs_path(p)
    });
    (Some(dir), branch)
}

fn parse_git_head(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix("ref:")?.trim();
    let branch = rest.strip_prefix("refs/heads/")?.trim();
    (!branch.is_empty()).then(|| branch.to_string())
}

fn resolve_git_branch(
    start: &std::path::Path,
    map_host: impl Fn(&str) -> String,
) -> Option<String> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        let dot_git = dir.join(".git");
        let mapped_git = std::path::PathBuf::from(map_host(&dot_git.to_string_lossy()));
        if mapped_git.is_dir() {
            if let Ok(head) = std::fs::read_to_string(mapped_git.join("HEAD")) {
                return parse_git_head(&head);
            }
            return None;
        }
        if mapped_git.is_file()
            && let Ok(content) = std::fs::read_to_string(&mapped_git)
            && let Some(gitdir_raw) = content.trim().strip_prefix("gitdir:")
        {
            let gitdir_raw = gitdir_raw.trim();
            let gitdir_host = if std::path::Path::new(gitdir_raw).is_absolute() {
                std::path::PathBuf::from(gitdir_raw)
            } else {
                dir.join(gitdir_raw)
            };
            let mapped_gitdir = std::path::PathBuf::from(map_host(&gitdir_host.to_string_lossy()));
            if let Ok(head) = std::fs::read_to_string(mapped_gitdir.join("HEAD")) {
                return parse_git_head(&head);
            }
            return None;
        }
        cur = dir.parent();
    }
    None
}

fn models_summary(models: &[ModelEntry]) -> String {
    if models.is_empty() {
        return "0 models".to_string();
    }
    let names: Vec<&str> = models.iter().map(|m| m.name.as_str()).collect();
    format!("{} models ({})", models.len(), names.join(", "))
}

fn is_image_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || (bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

fn read_host_image(raw_path: &str, map_host: impl Fn(&str) -> String) -> (u16, Value) {
    use base64::Engine;
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return (400, json!({ "error": "empty path" }));
    }
    let mapped = std::path::PathBuf::from(map_host(trimmed));
    let Ok(meta) = std::fs::metadata(&mapped) else {
        return (404, json!({ "error": "image file not found" }));
    };
    if !meta.is_file() {
        return (400, json!({ "error": "not a file" }));
    }
    if meta.len() as usize > MAX_IMAGE_BYTES {
        return (413, json!({ "error": "image exceeds 20MB limit" }));
    }
    let Ok(bytes) = std::fs::read(&mapped) else {
        return (500, json!({ "error": "failed to read image file" }));
    };
    if !is_image_magic(&bytes) {
        return (415, json!({ "error": "unsupported image format" }));
    }
    (
        200,
        json!({ "bytes_base64": base64::engine::general_purpose::STANDARD.encode(&bytes) }),
    )
}

fn write_http_json(ctx: &Context, status: u16, value: Value) -> Result<(), String> {
    let body = serde_json::to_vec(&value).map_err(|err| err.to_string())?;
    let reply = ExtHttpResponse {
        status,
        content_type: "application/json".into(),
        body,
    };
    let bytes = serde_json::to_vec(&reply).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

async fn apply_http_config(cfg: RideConfig) -> (u16, Value) {
    match workspace() {
        Ok(ws) => match apply_config(&ws, cfg).await {
            Ok(models) => (200, json!({ "models": models })),
            Err(err) => (err.status.unwrap_or(400), json!({ "error": err.message })),
        },
        Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
    }
}

pub(crate) async fn handle_ext_http(ctx: &Context) -> Result<(), String> {
    let raw = ctx.get_value("request").unwrap_or_default();
    let req: ExtHttpRequest = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let method = req.method.to_ascii_uppercase();
    let (status, payload) = match (method.as_str(), req.path.as_str()) {
        ("GET", "/meta") => (200, meta_json()),
        ("GET", "/models") => match workspace() {
            Ok(ws) => (200, json!(ModelEntry::list(&ws.config()))),
            Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
        },
        ("GET", "/config") => match workspace() {
            Ok(ws) => (200, json!(*ws.config())),
            Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
        },
        ("PUT", "/config") => match serde_json::from_slice::<RideConfig>(&req.body) {
            Err(err) => (400, json!({ "error": format!("invalid config: {err}") })),
            Ok(cfg) => apply_http_config(cfg).await,
        },
        ("PATCH", "/config") => match serde_json::from_slice::<RideConfigPatch>(&req.body) {
            Err(err) => (
                400,
                json!({ "error": format!("invalid config patch: {err}") }),
            ),
            Ok(patch) => match workspace() {
                Ok(ws) => {
                    let mut cfg = (*ws.config()).clone();
                    patch.apply(&mut cfg);
                    apply_http_config(cfg).await
                }
                Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
            },
        },
        ("POST", "/config/reload") => match workspace() {
            Ok(ws) => match crate::config::load_config() {
                Ok(cfg) => match ws.reload(cfg).await {
                    Ok(()) => {
                        let models = ModelEntry::list(&ws.config());
                        let summary = models_summary(&models);
                        (200, json!({ "summary": summary, "models": models }))
                    }
                    Err(err) => (500, json!({ "error": err.to_string() })),
                },
                Err(err) => (400, json!({ "error": err })),
            },
            Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
        },
        ("POST", "/config/issues") => match serde_json::from_slice::<RideConfig>(&req.body) {
            Err(err) => (400, json!({ "error": format!("invalid config: {err}") })),
            Ok(cfg) => {
                let issues: Vec<String> = cfg.issues().into_iter().map(|i| i.message()).collect();
                (200, json!({ "issues": issues }))
            }
        },
        ("GET", "/config/export") => match workspace() {
            Ok(ws) => match serde_json::to_string_pretty(&*ws.config()) {
                Ok(raw) => (200, json!({ "raw": raw })),
                Err(err) => (500, json!({ "error": err.to_string() })),
            },
            Err(err) => (err.status.unwrap_or(503), json!({ "error": err.message })),
        },
        ("POST", "/config/import") => {
            #[derive(Deserialize)]
            struct ImportBody {
                raw: String,
            }
            match serde_json::from_slice::<ImportBody>(&req.body) {
                Err(err) => (
                    400,
                    json!({ "error": format!("invalid import body: {err}") }),
                ),
                Ok(body) => match serde_json::from_str::<RideConfig>(&body.raw) {
                    Err(err) => (
                        400,
                        json!({ "error": format!("invalid config json: {err}") }),
                    ),
                    Ok(cfg) => apply_http_config(cfg).await,
                },
            }
        }
        ("POST", "/read_image") => {
            #[derive(Deserialize)]
            struct ReadImageBody {
                path: String,
            }
            match serde_json::from_slice::<ReadImageBody>(&req.body) {
                Err(err) => (400, json!({ "error": err.to_string() })),
                Ok(body) => read_host_image(&body.path, crate::ride::kernel::sys::host_fs_path),
            }
        }
        _ => (404, json!({ "error": "workspace route not found" })),
    };
    write_http_json(ctx, status, payload)
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum WorkspaceRpc {
    Meta,
    Models,
    GetConfig,
    PutConfig { config: Value },
    PatchConfig { patch: Value },
    ReloadConfig,
    ConfigIssues { raw: String },
    ExportSettings,
    ImportSettings { raw: String },
}

pub(crate) async fn handle_module_rpc(ctx: &Context) -> Result<(), String> {
    let raw = ctx.get_value("request").unwrap_or_default();
    let req: WorkspaceRpc = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let result: Result<Value, String> = match req {
        WorkspaceRpc::Meta => Ok(meta_json()),
        WorkspaceRpc::Models => workspace()
            .map(|ws| json!(ModelEntry::list(&ws.config())))
            .map_err(|e| e.message),
        WorkspaceRpc::GetConfig => workspace()
            .map(|ws| json!(*ws.config()))
            .map_err(|e| e.message),
        WorkspaceRpc::PutConfig { config } => {
            let cfg: RideConfig = serde_json::from_value(config).map_err(|e| e.to_string())?;
            let ws = workspace().map_err(|e| e.message)?;
            let models = apply_config(&ws, cfg).await.map_err(|e| e.message)?;
            Ok(json!({ "models": models }))
        }
        WorkspaceRpc::PatchConfig { patch } => {
            let patch: RideConfigPatch =
                serde_json::from_value(patch).map_err(|e| e.to_string())?;
            let ws = workspace().map_err(|e| e.message)?;
            let mut cfg = (*ws.config()).clone();
            patch.apply(&mut cfg);
            let models = apply_config(&ws, cfg).await.map_err(|e| e.message)?;
            Ok(json!({ "models": models }))
        }
        WorkspaceRpc::ReloadConfig => {
            let ws = workspace().map_err(|e| e.message)?;
            let cfg = crate::config::load_config()?;
            ws.reload(cfg).await.map_err(|e| e.to_string())?;
            let models = ModelEntry::list(&ws.config());
            let summary = models_summary(&models);
            Ok(json!({ "summary": summary, "models": models }))
        }
        WorkspaceRpc::ConfigIssues { raw } => {
            let cfg: RideConfig = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let issues: Vec<String> = cfg.issues().into_iter().map(|i| i.message()).collect();
            Ok(json!({ "issues": issues }))
        }
        WorkspaceRpc::ExportSettings => {
            let ws = workspace().map_err(|e| e.message)?;
            let raw = serde_json::to_string_pretty(&*ws.config()).map_err(|e| e.to_string())?;
            Ok(json!({ "raw": raw }))
        }
        WorkspaceRpc::ImportSettings { raw } => {
            let cfg: RideConfig = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let ws = workspace().map_err(|e| e.message)?;
            let models = apply_config(&ws, cfg).await.map_err(|e| e.message)?;
            Ok(json!({ "models": models }))
        }
    };
    let value = match result {
        Ok(val) => val,
        Err(err) => return Err(err),
    };
    let bytes = serde_json::to_vec(&value).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("ride-ws-meta-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parse_git_head_handles_branch_and_detached() {
        assert_eq!(
            parse_git_head("ref: refs/heads/main\n"),
            Some("main".into())
        );
        assert_eq!(
            parse_git_head("ref: refs/heads/feat/chat-tui\r\n"),
            Some("feat/chat-tui".into())
        );
        assert_eq!(parse_git_head("0123456789abcdef\n"), None);
        assert_eq!(parse_git_head(""), None);
    }

    #[test]
    fn resolve_git_branch_walks_parents_and_worktree_gitdir() {
        let root = temp_dir("branch");
        let nested = root.join("crates/sub");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/dev-branch\n").unwrap();
        assert_eq!(
            resolve_git_branch(&nested, |p| p.to_string()),
            Some("dev-branch".to_string())
        );
        let _ = std::fs::remove_dir_all(&root);

        let wt_root = temp_dir("worktree");
        let wt_git = wt_root.join(".real-git/worktrees/w1");
        std::fs::create_dir_all(&wt_git).unwrap();
        std::fs::write(wt_git.join("HEAD"), "ref: refs/heads/wt-branch\n").unwrap();
        std::fs::write(
            wt_root.join(".git"),
            format!("gitdir: {}\n", wt_git.display()),
        )
        .unwrap();
        assert_eq!(
            resolve_git_branch(&wt_root, |p| p.to_string()),
            Some("wt-branch".to_string())
        );
        let _ = std::fs::remove_dir_all(&wt_root);
    }

    #[test]
    fn read_host_image_validates_magic_bytes_and_encodes_base64() {
        let dir = temp_dir("img");
        let png = dir.join("sample.png");
        let txt = dir.join("not.txt");
        std::fs::write(&png, [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2]).unwrap();
        std::fs::write(&txt, b"plain text").unwrap();

        let (status, val) = read_host_image(png.to_str().unwrap(), |p| p.to_string());
        assert_eq!(status, 200);
        assert!(val["bytes_base64"].as_str().is_some_and(|s| !s.is_empty()));

        let (bad_status, _) = read_host_image(txt.to_str().unwrap(), |p| p.to_string());
        assert_eq!(bad_status, 415);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
