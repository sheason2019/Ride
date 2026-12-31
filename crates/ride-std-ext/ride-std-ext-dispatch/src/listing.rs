//! How machines and progressive `peer#ext/*` slots (workspace chrome, pasted
//! host images, and structured bash outcome decoration) are served by
//! `ride-std-ext-dispatch`.

use crate::contract::{InstructionRequest, InstructionResponse, InstructionSection};
use crate::contract::{ToolResult, ToolResultBlock};
use crate::ride::kernel::bus::Delivery;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;

const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;

/// `ride-std::ext::instruction`: machine URL guide for cross-machine tools.
pub(crate) fn instruction(d: &Delivery) -> Result<Vec<u8>, String> {
    let raw = d.payload();
    if !raw.is_empty() {
        let req: InstructionRequest =
            serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
        if !crate::central::allows_group(req.group.as_deref()) {
            return serde_json::to_vec(&InstructionResponse {
                sections: Vec::new(),
            })
            .map_err(|err| err.to_string());
        }
    }
    let sections = vec![InstructionSection {
        id: "machines".into(),
        priority: 60,
        content: "每次调用 bash、read、write、edit、grep、glob、instructions 都用 `machine` 写明在哪台机器执行：写 `<machine-code>` 默认在该机的 `~/.ride` 目录执行，指定项目目录写 `<machine-code>:<directory>`；用 `machines` 查看可用机器。首次在某个机器目录工作或进入子目录修改前，先用 `instructions` 读取该处的项目规则与技能清单。".into(),
    }];
    serde_json::to_vec(&InstructionResponse { sections }).map_err(|err| err.to_string())
}

fn read_host_image(raw_path: &str, map_host: impl Fn(&str) -> String) -> Option<String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mapped = std::path::PathBuf::from(map_host(trimmed));
    let meta = std::fs::metadata(&mapped).ok()?;
    if !meta.is_file() || meta.len() as usize > MAX_IMAGE_BYTES {
        return None;
    }
    let bytes = std::fs::read(&mapped).ok()?;
    crate::tools::vision_image_mime(&bytes)?;
    Some(base64::engine::general_purpose::STANDARD.encode(&bytes))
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

pub(crate) fn chat_paste(d: &Delivery) -> Result<Vec<u8>, String> {
    #[derive(Deserialize)]
    struct PasteReq {
        text: String,
    }
    let req: PasteReq = serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    let Some(path) = detect_image_path(&req.text) else {
        return Ok(Vec::new());
    };
    let Some(b64) = read_host_image(&path, crate::ride::kernel::sys::host_fs_path) else {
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
    fn read_host_image_validates_magic_bytes_and_encodes_base64() {
        let dir = temp_dir("img");
        let png = dir.join("sample.png");
        let txt = dir.join("not.txt");
        std::fs::write(&png, [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2]).unwrap();
        std::fs::write(&txt, b"plain text").unwrap();

        let b64 = read_host_image(png.to_str().unwrap(), |p| p.to_string());
        assert!(b64.is_some_and(|s| !s.is_empty()));
        assert!(read_host_image(txt.to_str().unwrap(), |p| p.to_string()).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
