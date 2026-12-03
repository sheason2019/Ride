//! What the pictures a conversation names came to, read from the files this
//! client keeps: the pixels a screen lays a row out by, and the type it draws
//! the file as.
//!
//! A row asks for this as it draws — on the screen's own thread — and reading
//! it means opening the file, so each picture is read once and answered from
//! here every frame after that.

use crate::client::cache::Cache;
use crate::protocol::wire::media_type;
use crate::view::markdown::MediaStat;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

/// What one kept media file came to: its bytes, its pixels and its type.
#[derive(Debug, Clone, Copy)]
struct Kept {
    bytes: u64,
    pixels: Option<(u32, u32)>,
    kind: Option<&'static str>,
}

type Known = Arc<Mutex<HashMap<(String, String), Option<Kept>>>>;

#[derive(Debug, Clone)]
pub(crate) struct MediaCache {
    cache: Cache,
    known: Known,
}

impl MediaCache {
    pub(crate) fn new(cache: Cache) -> Self {
        Self {
            cache,
            known: Known::default(),
        }
    }

    /// What `path` of `agent_id` came to, read from the file once.
    fn kept(&self, agent_id: &str, path: &str) -> Option<Kept> {
        let relative = path.trim_start_matches('/');
        let key = (agent_id.to_string(), relative.to_string());
        {
            let known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(read) = known.get(&key) {
                return *read;
            }
        }
        let read = self.read(agent_id, relative);
        self.known
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, read);
        read
    }

    /// The file itself, read: its bytes, its pixels when it is an image, and
    /// its type. None when this client does not keep it.
    fn read(&self, agent_id: &str, relative: &str) -> Option<Kept> {
        let kept = self.cache.media(agent_id, relative)?;
        let bytes = std::fs::metadata(&kept).ok()?.len();
        let pixels = image::image_dimensions(&kept).ok();
        let kind = std::fs::File::open(&kept).ok().and_then(|mut file| {
            let mut head = [0u8; 256];
            let read = std::io::Read::read(&mut file, &mut head).ok()?;
            media_type(&head[..read])
        });
        Some(Kept {
            bytes,
            pixels,
            kind,
        })
    }

    /// What this client already knows about the media `paths` it keeps: read
    /// from the files themselves, nothing asked of anyone. A path whose file
    /// has not been kept yet is left out.
    pub(crate) fn stats(&self, agent_id: &str, paths: &[String]) -> HashMap<String, MediaStat> {
        let mut stats = HashMap::new();
        for path in paths {
            let relative = path.trim_start_matches('/');
            if let Some(kept) = self.kept(agent_id, relative) {
                stats.insert(
                    relative.to_string(),
                    MediaStat {
                        width: kept.pixels.map(|(width, _)| width),
                        height: kept.pixels.map(|(_, height)| height),
                        bytes: Some(kept.bytes),
                    },
                );
            }
        }
        stats
    }

    /// The media types of the files `paths` name that this client keeps, read
    /// from their first bytes: what a row draws is decided once.
    pub(crate) fn kinds(&self, agent_id: &str, paths: &[String]) -> HashMap<String, &'static str> {
        let mut kinds = HashMap::new();
        for path in paths {
            let relative = path.trim_start_matches('/');
            if let Some(kind) = self.kept(agent_id, relative).and_then(|kept| kept.kind) {
                kinds.insert(relative.to_string(), kind);
            }
        }
        kinds
    }

    /// The pixels of one media file this client keeps, when it is an image it
    /// can read; none when it is not, or has not been kept here yet.
    pub(crate) fn size(&self, agent_id: &str, path: &str) -> Option<(u32, u32)> {
        self.kept(agent_id, path).and_then(|kept| kept.pixels)
    }
}
