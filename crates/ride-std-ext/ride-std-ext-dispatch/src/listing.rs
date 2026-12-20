//! How machines and progressive `chat#ext/*` slots (workspace chrome, pasted
//! host images, and structured bash outcome decoration) are served by
//! `ride-std-ext-dispatch`.

use crate::ride::kernel::bus::Delivery;
use crate::ride::std_agent::ext::{InstructionResponse, InstructionSection};
use crate::ride::std_provider::types::{ToolResult, ToolResultBlock};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;

const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;

/// `ride-std::ext::instruction`: machine URL guide for cross-machine tools.
pub(crate) fn instruction() -> Result<Vec<u8>, String> {
    let sections = vec![InstructionSection {
        id: "machines".into(),
        priority: 60,
        content: "每次调用 bash、read、write、edit、grep、glob、instructions 都用 `machine`（`<machine-code>:<directory>`）写明在哪台机器的哪个目录执行；用 `machines` 查看可用机器。首次在某个机器目录工作或进入子目录修改前，先用 `instructions` 读取该处的项目规则与技能清单。".into(),
    }];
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

fn detect_image_path(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return None;
    }
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed)
        .trim();
    let path = unquoted.strip_prefix("file://").unwrap_or(unquoted);
    let path = if path.len() >= 3
        && path.starts_with('/')
        && path.as_bytes()[1].is_ascii_alphabetic()
        && path.as_bytes()[2] == b':'
    {
        &path[1..]
    } else {
        path
    };
    let looks_abs = path.starts_with('/')
        || path.starts_with("~/")
        || (path.len() >= 3
            && path.as_bytes()[0].is_ascii_alphabetic()
            && path.as_bytes()[1] == b':'
            && matches!(path.as_bytes()[2], b'\\' | b'/'));
    if !looks_abs {
        return None;
    }
    let lower = path.to_ascii_lowercase();
    let is_img = [".png", ".jpg", ".jpeg", ".gif", ".webp"]
        .iter()
        .any(|ext| lower.ends_with(ext));
    is_img.then(|| path.to_string())
}

pub(crate) fn chat_chrome() -> Result<Vec<u8>, String> {
    let (workspace_dir, git_branch) = workspace_context();
    let mut items = Vec::new();
    if let Some(dir) = workspace_dir {
        let primary = match git_branch {
            Some(branch) => format!("{dir} ({branch})"),
            None => dir,
        };
        items.push(json!({ "slot": "status_primary", "text": primary }));
        items.push(json!({ "slot": "welcome_meta", "text": primary }));
    }
    serde_json::to_vec(&json!({ "items": items })).map_err(|err| err.to_string())
}

pub(crate) fn chat_paste(d: &Delivery) -> Result<Vec<u8>, String> {
    #[derive(Deserialize)]
    struct PasteReq {
        text: String,
    }
    let req: PasteReq = serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    let Some(path) = detect_image_path(&req.text) else {
        return Ok(Vec::new());
    };
    let (status, val) = read_host_image(&path, crate::ride::kernel::sys::host_fs_path);
    if status != 200 {
        return Ok(Vec::new());
    }
    let Some(b64) = val["bytes_base64"].as_str() else {
        return Ok(Vec::new());
    };
    serde_json::to_vec(&json!({ "attachments_base64": [b64] })).map_err(|err| err.to_string())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RowDecorateReq {
    tool_results: Vec<ToolResult>,
}

fn tool_result_text(blocks: &[ToolResultBlock]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            ToolResultBlock::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Debug, Deserialize)]
struct BashOutcomeWire {
    exit_code: i32,
    #[serde(default)]
    stdout: String,
    #[serde(default)]
    stderr: String,
    #[serde(default)]
    cut: bool,
}

#[derive(Debug, Serialize)]
struct BadgeWire {
    text: String,
    tone: &'static str,
}

#[derive(Debug, Serialize)]
struct SectionWire {
    label: &'static str,
    text: String,
    tone: &'static str,
}

#[derive(Debug, Serialize)]
struct ToolPatchWire {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    badges: Vec<BadgeWire>,
    #[serde(skip_serializing_if = "Option::is_none")]
    replace_sections: Option<Vec<SectionWire>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<&'static str>,
}

fn decorate_bash_outcome(raw: &str) -> Option<ToolPatchWire> {
    let outcome: BashOutcomeWire = serde_json::from_str(raw).ok()?;
    let mut sections = Vec::new();
    let stdout = outcome.stdout.trim_end();
    if !stdout.is_empty() {
        sections.push(SectionWire {
            label: "stdout",
            text: stdout.to_string(),
            tone: "Muted",
        });
    }
    let stderr = outcome.stderr.trim_end();
    if !stderr.is_empty() {
        sections.push(SectionWire {
            label: "stderr",
            text: stderr.to_string(),
            tone: "Error",
        });
    }
    let preview = if !stdout.is_empty() {
        stdout.lines().last().map(str::to_string)
    } else if !stderr.is_empty() {
        stderr.lines().last().map(str::to_string)
    } else {
        None
    };
    let mut badges = Vec::new();
    let status = if outcome.cut {
        badges.push(BadgeWire {
            text: "timed out".into(),
            tone: "Warning",
        });
        Some("TimedOut")
    } else if outcome.exit_code != 0 {
        badges.push(BadgeWire {
            text: format!("exit {}", outcome.exit_code),
            tone: "Error",
        });
        None
    } else {
        None
    };
    Some(ToolPatchWire {
        badges,
        replace_sections: Some(sections),
        preview,
        status,
    })
}

pub(crate) fn chat_decorate_row(d: &Delivery) -> Result<Vec<u8>, String> {
    let raw = d.payload();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let req: RowDecorateReq = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let mut tool_patches = HashMap::new();
    for tr in req.tool_results {
        if tr.name == "bash"
            && let Some(patch) = decorate_bash_outcome(&tool_result_text(&tr.content))
        {
            tool_patches.insert(tr.tool_use_id, patch);
        }
    }
    if tool_patches.is_empty() {
        return Ok(Vec::new());
    }
    serde_json::to_vec(&json!({ "tool_patches": tool_patches })).map_err(|err| err.to_string())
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
