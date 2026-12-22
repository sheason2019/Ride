//! Where an answer's markdown meets the media it places. A standard image
//! stays in the text; a video or an `asset:` link becomes a block beside it.
//! Fenced code is left whole — what it shows is code, not a picture.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::protocol::{ChatPart, ContentPart, FilePart, ImageDimension, VideoPart};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaStat {
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub bytes: Option<u64>,
}

/// The media path a reference names, for a size that is already known.
pub(super) fn media_path(url: &str) -> &str {
    url.strip_prefix("asset:").unwrap_or(url)
}

/// What a media reference is, by the file this client keeps — sniffed when
/// it has it, by the name it was written under when it does not.
pub(super) fn media_kind(url: &str, kinds: &HashMap<String, &'static str>) -> &'static str {
    let path = media_path(url);
    if let Some(media_type) = kinds.get(path) {
        if media_type.starts_with("video/") {
            return "video";
        }
        if media_type.starts_with("image/") {
            return "image";
        }
    }
    match path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "mp4" | "m4v" | "mov" | "webm" | "mkv" => "video",
        "png" | "jpg" | "jpeg" | "webp" | "gif" if url.starts_with("asset:") => "image",
        _ if url.starts_with("asset:") && path.contains('.') => "file",
        _ => "image",
    }
}

/// Puts an answer's markdown in the row, with each piece of media it places
/// standing where it was written.
pub(super) fn place_markdown(
    parts: &mut Vec<ChatPart>,
    text: &str,
    kinds: &HashMap<String, &'static str>,
    sizes: &HashMap<String, MediaStat>,
) {
    for segment in split_media(text, kinds) {
        match segment {
            MediaSegment::Markdown(text) => {
                let text = text.trim();
                if text.is_empty() {
                    continue;
                }
                let mut image_sizes: Vec<ImageDimension> = sizes
                    .iter()
                    .filter_map(|(path, size)| {
                        Some(ImageDimension {
                            path: path.clone(),
                            width: size.width?,
                            height: size.height?,
                        })
                    })
                    .collect();
                image_sizes.sort_by(|left, right| left.path.cmp(&right.path));
                parts.push(ChatPart::Content(ContentPart {
                    text: text.to_string(),
                    image_sizes,
                }));
            }
            MediaSegment::Video { url, alt } => {
                let size = sizes.get(media_path(&url));
                parts.push(ChatPart::Video(VideoPart {
                    url,
                    alt,
                    width: size.and_then(|size| size.width),
                    height: size.and_then(|size| size.height),
                    size: size.and_then(|size| size.bytes),
                }));
            }
            MediaSegment::File { url, name } => {
                let size = sizes.get(media_path(&url)).and_then(|size| size.bytes);
                parts.push(ChatPart::File(FilePart { name, url, size }));
            }
        }
    }
}

enum MediaSegment {
    Markdown(String),
    Video { url: String, alt: String },
    File { url: String, name: String },
}

/// Splits the media references out of `text`, in place. Fenced code is left
/// whole — what it shows is code, not a picture.
fn split_media(text: &str, kinds: &HashMap<String, &'static str>) -> Vec<MediaSegment> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut fence: Option<&str> = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let marker = if trimmed.starts_with("```") {
            Some("```")
        } else if trimmed.starts_with("~~~") {
            Some("~~~")
        } else {
            None
        };
        if let Some(marker) = marker {
            match fence {
                Some(held) if held == marker => fence = None,
                None => fence = Some(marker),
                _ => {}
            }
            buf.push_str(line);
            continue;
        }
        if fence.is_some() {
            buf.push_str(line);
            continue;
        }
        let mut rest = line;
        while let Some(at) = rest.find('[') {
            let Some(end) = ref_end(&rest[at..]) else {
                break;
            };
            // An image reference `![alt](url)` is a `[` with a `!` before it.
            let start = at - usize::from(at > 0 && rest[..at].ends_with('!'));
            let (label, url) = parse_ref(&rest[start..at + end]);
            let placed = if start < at {
                match media_kind(&url, kinds) {
                    "video" => Some(MediaSegment::Video { url, alt: label }),
                    "image" => None,
                    _ => Some(MediaSegment::File {
                        name: file_name(&label, &url),
                        url,
                    }),
                }
            } else if url.starts_with("asset:") {
                Some(MediaSegment::File {
                    name: file_name(&label, &url),
                    url,
                })
            } else {
                None
            };
            match placed {
                Some(segment) => {
                    buf.push_str(&rest[..start]);
                    if !buf.trim().is_empty() {
                        out.push(MediaSegment::Markdown(std::mem::take(&mut buf)));
                    } else {
                        buf.clear();
                    }
                    out.push(segment);
                }
                None => buf.push_str(&rest[start..at + end]),
            }
            rest = &rest[at + end..];
        }
        buf.push_str(rest);
    }
    if !buf.trim().is_empty() {
        out.push(MediaSegment::Markdown(buf));
    }
    out
}

fn ref_end(text: &str) -> Option<usize> {
    let close = text.find("](")?;
    Some(close + 3 + text[close + 2..].find(')')?)
}

fn parse_ref(construct: &str) -> (String, String) {
    let inner = construct.strip_prefix('!').unwrap_or(construct);
    let Some(close) = inner.find("](") else {
        return (String::new(), String::new());
    };
    (
        inner[1..close].into(),
        inner[close + 2..inner.len() - 1].into(),
    )
}

pub(super) fn file_name(label: &str, url: &str) -> String {
    let label = label.trim();
    if !label.is_empty() && !label.starts_with('<') {
        return label.to_string();
    }
    media_path(url)
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_string()
}
