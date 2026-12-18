//! How machines, workspace context (`/meta`), and host images (`/read_image`)
//! are served by `ride-std-ext-dispatch`.

use crate::machines;
use crate::ride::kernel::bus::Delivery;
use crate::ride::std_agent::ext::{InstructionRequest, InstructionResponse, InstructionSection};
use crate::ride::std_provider::types::{ExtHttpRequest, ExtHttpResponse};
use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;

/// `ride-std::ext::instruction`: host rules/skills (when readable) + machine URL guide.
pub(crate) async fn instruction(d: &Delivery) -> Result<Vec<u8>, String> {
    let context_window = serde_json::from_slice::<InstructionRequest>(&d.payload())
        .ok()
        .and_then(|req| req.context_window);
    let mut sections = crate::instructions_host::host_sections(context_window);
    sections.push(InstructionSection {
        id: "machines".into(),
        priority: 60,
        content: "每次调用 bash、read、write、edit、grep、glob 都用 `machine` 写明在哪台机器的哪个目录执行；用 `machines` 查看可用机器。".into(),
    });
    serde_json::to_vec(&InstructionResponse { sections }).map_err(|err| err.to_string())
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

fn is_image_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || (bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

fn read_host_image(raw_path: &str, map_host: impl Fn(&str) -> String) -> (u16, Value) {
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

/// `kernel::ext_http`: machines listing, workspace context metadata, and host image reading.
pub(crate) async fn http(d: &Delivery) -> Result<Vec<u8>, String> {
    let request: ExtHttpRequest =
        serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    let method = request.method.to_ascii_uppercase();
    let (status, payload) = match (method.as_str(), request.path.as_str()) {
        ("GET", "/machines") | ("GET", "/") => (200, json!({ "machines": machines::list() })),
        ("GET", "/meta") => {
            let (workspace_dir, git_branch) = workspace_context();
            (
                200,
                json!({ "workspace_dir": workspace_dir, "git_branch": git_branch }),
            )
        }
        ("POST", "/read_image") => {
            #[derive(Deserialize)]
            struct ReadImageBody {
                path: String,
            }
            match serde_json::from_slice::<ReadImageBody>(&request.body) {
                Err(err) => (400, json!({ "error": err.to_string() })),
                Ok(body) => read_host_image(&body.path, crate::ride::kernel::sys::host_fs_path),
            }
        }
        _ => (404, json!({ "error": "dispatch route not found" })),
    };
    let response = ExtHttpResponse {
        status,
        content_type: "application/json".into(),
        body: serde_json::to_vec(&payload).map_err(|err| err.to_string())?,
    };
    serde_json::to_vec(&response).map_err(|err| err.to_string())
}

pub(crate) fn rpc() -> Result<Vec<u8>, String> {
    serde_json::to_vec(&json!({ "machines": machines::list() })).map_err(|err| err.to_string())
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
        let dir = std::env::temp_dir().join(format!(
            "ride-dispatch-meta-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parse_git_head_handles_branch_and_detached() {
        assert_eq!(
            parse_git_head("ref: refs/heads/main\n"),
            Some("main".into())
        );
        assert_eq!(parse_git_head("0123456789abcdef\n"), None);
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
