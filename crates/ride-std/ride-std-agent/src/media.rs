//! Agent-owned `media/` storage, image validation/externalization, and
//! in-process model-facing image resolution (L1, below `bus` and `runner`).

use crate::foundation::{AgentError, unknown_agent};
use crate::ride::std_provider::types::{
    Base64Image, ContentBlock, ImageSource, Prompt, ToolResultBlock,
};
use crate::storage;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

pub(crate) const MEDIA_DIR: &str = "media";
pub const MAX_MEDIA_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_VIDEO_BYTES: usize = 512 * 1024 * 1024;

pub(crate) fn check_relative(path: &str) -> Result<(), &'static str> {
    if path.is_empty() {
        return Err("a media path must name a file");
    }
    if path.starts_with('/') || path.contains('\\') || path.contains('\0') {
        return Err("a media path must be relative");
    }
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains(':') {
            return Err("a media path must stay inside its owner");
        }
    }
    Ok(())
}

fn media_kind(bytes: &[u8]) -> Option<infer::Type> {
    infer::get(bytes).filter(|kind| {
        matches!(
            kind.matcher_type(),
            infer::MatcherType::Image | infer::MatcherType::Video
        )
    })
}

pub fn content_path(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    let extension = media_kind(bytes).map_or("bin", |kind| kind.extension());
    format!("images/{hex}.{extension}")
}

pub fn media_type(bytes: &[u8]) -> Option<&'static str> {
    media_kind(bytes).map(|kind| kind.mime_type())
}

pub(crate) fn check_images(content: &[ContentBlock]) -> Result<VecDeque<Vec<u8>>, String> {
    let mut decoded = VecDeque::new();
    for (i, block) in content.iter().enumerate() {
        let ContentBlock::Image(ImageSource::Base64(image)) = block else {
            continue;
        };
        let mt = image.media_type.trim();
        if mt.is_empty() || !mt.contains('/') {
            return Err(format!(
                "block #{i}: media_type must be a non-empty MIME type, got {mt:?}"
            ));
        }
        if image.data.is_empty() {
            return Err(format!("block #{i}: empty base64 data"));
        }
        let bytes = STANDARD
            .decode(image.data.as_bytes())
            .map_err(|e| format!("block #{i}: invalid base64 ({e})"))?;
        decoded.push_back(bytes);
    }
    Ok(decoded)
}

pub fn drop_inline_images(blocks: &[ContentBlock]) -> Vec<ContentBlock> {
    fn keep_block(block: &ContentBlock) -> Option<ContentBlock> {
        match block {
            ContentBlock::Image(ImageSource::Base64(_)) => None,
            ContentBlock::ToolResult(result) => {
                let mut kept = result.clone();
                kept.content
                    .retain(|b| !matches!(b, ToolResultBlock::Image(ImageSource::Base64(_))));
                Some(ContentBlock::ToolResult(kept))
            }
            other => Some(other.clone()),
        }
    }
    blocks.iter().filter_map(keep_block).collect()
}

pub(crate) fn dir(owner: &str) -> Result<PathBuf, AgentError> {
    let home = storage::agent_home_dir(owner).map_err(|_| unknown_agent(owner))?;
    Ok(home.join(MEDIA_DIR))
}

pub(crate) fn path(owner: &str, relative: &str) -> Result<PathBuf, AgentError> {
    let rel = Path::new(relative);
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(AgentError::Usage {
            usage: "a media path must stay under its owner's directory".into(),
        });
    }
    Ok(dir(owner)?.join(rel))
}

pub(crate) fn read_handle(
    owner: &str,
    handle: &str,
) -> Result<(Vec<u8>, &'static str), AgentError> {
    use std::io::Read as _;
    let handle = handle.trim();
    let relative = handle.strip_prefix("asset:").unwrap_or(handle);
    let file_path = path(owner, relative)?;
    let mut file = std::fs::File::open(&file_path)?;
    let len = file.metadata()?.len();
    let mut buf = vec![0u8; 512];
    let read = file.read(&mut buf)?;
    buf.truncate(read);
    let mt = media_type(&buf).ok_or_else(|| AgentError::Usage {
        usage: "media must be an image or a video".into(),
    })?;
    let limit = if mt.starts_with("video/") {
        MAX_VIDEO_BYTES
    } else {
        MAX_MEDIA_BYTES
    };
    if len > limit as u64 {
        return Err(AgentError::Usage {
            usage: format!("a media file is at most {limit} bytes"),
        });
    }
    buf.reserve(usize::try_from(len).unwrap_or(0).saturating_sub(buf.len()));
    file.read_to_end(&mut buf)?;
    Ok((buf, mt))
}

pub(crate) fn write(owner: &str, relative: &str, bytes: &[u8]) -> Result<(), AgentError> {
    if bytes.is_empty() {
        return Err(AgentError::Usage {
            usage: "a media file needs bytes".into(),
        });
    }
    let limit = if media_type(bytes).is_some_and(|m| m.starts_with("video/")) {
        MAX_VIDEO_BYTES
    } else {
        MAX_MEDIA_BYTES
    };
    if bytes.len() > limit {
        return Err(AgentError::Usage {
            usage: format!("a media file is at most {limit} bytes"),
        });
    }
    let file_path = path(owner, relative)?;
    if let Some(parent) = file_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = file_path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    std::fs::write(&temp, bytes)?;
    std::fs::rename(&temp, &file_path)?;
    Ok(())
}

pub(crate) fn externalize_decoded(
    agent_id: &str,
    content: Vec<ContentBlock>,
    mut decoded: VecDeque<Vec<u8>>,
) -> Vec<ContentBlock> {
    if dir(agent_id).is_err() {
        return drop_inline_images(&content);
    }
    let mut kept = Vec::with_capacity(content.len());
    for block in content {
        match block {
            ContentBlock::Image(source) => {
                if let Some(reference) = write_source(agent_id, source, decoded.pop_front()) {
                    kept.push(ContentBlock::Image(reference));
                }
            }
            ContentBlock::ToolResult(mut result) => {
                let mut inner = Vec::with_capacity(result.content.len());
                for block in std::mem::take(&mut result.content) {
                    if let ToolResultBlock::Image(source) = block {
                        if let Some(reference) = write_source(agent_id, source, decoded.pop_front())
                        {
                            inner.push(ToolResultBlock::Image(reference));
                        }
                    } else {
                        inner.push(block);
                    }
                }
                result.content = inner;
                kept.push(ContentBlock::ToolResult(result));
            }
            other => kept.push(other),
        }
    }
    kept
}

pub(crate) fn externalize_blocks(agent_id: &str, blocks: Vec<ContentBlock>) -> Vec<ContentBlock> {
    externalize_decoded(agent_id, blocks, VecDeque::new())
}

fn write_source(
    owner: &str,
    source: ImageSource,
    predecoded: Option<Vec<u8>>,
) -> Option<ImageSource> {
    let ImageSource::Base64(image) = source else {
        return Some(source);
    };
    let bytes = match predecoded {
        Some(bytes) => bytes,
        None => STANDARD.decode(image.data.as_bytes()).ok()?,
    };
    let relative = content_path(&bytes);
    write(owner, &relative, &bytes).ok()?;
    Some(ImageSource::Url(format!("asset:{relative}")))
}

fn place(owner: Option<&str>, url: &str) -> Option<String> {
    let relative = url.strip_prefix("asset:")?;
    let owner = owner?;
    let p = dir(owner).ok()?.join(relative);
    p.try_exists()
        .unwrap_or(false)
        .then(|| p.display().to_string())
}

fn resolve(owner: Option<&str>, url: &str) -> Option<ImageSource> {
    if !url.starts_with("asset:") {
        return None;
    }
    let owner = owner?;
    let (bytes, mt) = read_handle(owner, url).ok()?;
    if !matches!(mt, "image/png" | "image/jpeg" | "image/webp" | "image/gif") {
        return None;
    }
    Some(ImageSource::Base64(Base64Image {
        media_type: mt.to_string(),
        data: STANDARD.encode(bytes),
    }))
}

fn adapt_image(source: ImageSource, owner: Option<&str>, vision: bool) -> ContentBlock {
    match source {
        ImageSource::Url(url) if !vision => {
            let text = match place(owner, &url) {
                Some(path) => format!(
                    "（一张图片，保存在服务器：{path}）\n\
                     此模型不接收图片输入。如需了解图片内容，请使用可用的图片分析工具并传入上述路径。"
                ),
                None => format!(
                    "（一张图片，句柄 {url}）\n此模型不接收图片输入，且该句柄未能定位到文件。"
                ),
            };
            ContentBlock::Text(text)
        }
        ImageSource::Url(url) => match resolve(owner, &url) {
            Some(resolved) => ContentBlock::Image(resolved),
            None => ContentBlock::Image(ImageSource::Url(url)),
        },
        ImageSource::Base64(image) if !vision => ContentBlock::Text(format!(
            "（一张内嵌的 {} 图片）\n\
             此模型不接收图片输入，且该图片未外置为文件，无法引用。",
            image.media_type
        )),
        other => ContentBlock::Image(other),
    }
}

pub(crate) fn resolve_prompts(
    agent_id: &str,
    mut prompts: Vec<Prompt>,
    vision: bool,
) -> Vec<Prompt> {
    let has_dir = dir(agent_id).is_ok();
    let owner = has_dir.then_some(agent_id);
    for prompt in &mut prompts {
        for block in &mut prompt.content {
            match block {
                ContentBlock::Image(source) => {
                    *block = adapt_image(source.clone(), owner, vision);
                }
                ContentBlock::ToolResult(result) => {
                    for b in &mut result.content {
                        let ToolResultBlock::Image(source) = b else {
                            continue;
                        };
                        *b = match adapt_image(source.clone(), owner, vision) {
                            ContentBlock::Image(replacement) => ToolResultBlock::Image(replacement),
                            ContentBlock::Text(note) => ToolResultBlock::Text(note),
                            _ => continue,
                        };
                    }
                }
                _ => {}
            }
        }
    }
    prompts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_kind_handles_raster_ebml_and_fallback() {
        let png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0d";
        assert_eq!(media_type(png), Some("image/png"));
        assert!(content_path(png).ends_with(".png"));

        let mut webm = vec![0x1a, 0x45, 0xdf, 0xa3];
        webm.extend_from_slice(b"\x42\x82\x84webm");
        webm.resize(300, 0);
        assert_eq!(media_type(&webm), Some("video/webm"));
        assert!(content_path(&webm).ends_with(".webm"));

        assert_eq!(media_type(b"plain bytes"), None);
        assert!(content_path(b"plain bytes").ends_with(".bin"));
    }
}
