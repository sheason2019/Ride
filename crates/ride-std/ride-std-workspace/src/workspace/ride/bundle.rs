//! Portable Agent bundles. A bundle is a zip holding one `manifest.json` and
//! the owner's `media/` files. Import always creates new agent ids; each
//! agent's conversation comes along to its own directory.

use super::Ride;
use crate::doc::error::RideError;
use crate::workspace::conversation::History;
use crate::workspace::store::{AGENT, model::agents};
use base64::Engine;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const SCHEMA: u32 = 5;
const MANIFEST: &str = "manifest.json";
const MEDIA: &str = "media/";
const MAX_BUNDLE_BYTES: usize = 512 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BundleKind {
    Agent,
}

#[derive(Debug, Deserialize)]
struct Envelope {
    schema: u32,
    kind: BundleKind,
}

/// One conversation as a bundle carries it: the document whole, base64 — its
/// marks included, where each message begins.
#[derive(Debug, Serialize, Deserialize)]
struct ConversationBundle {
    snapshot: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct AgentBundle {
    schema: u32,
    kind: BundleKind,
    exported_at: DateTime<Utc>,
    agents: Vec<AgentRecord>,
    media: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct AgentRecord {
    agent: agents::Model,
    conversation: ConversationBundle,
}

/// What an import made, and anything it could not carry over.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportSummary {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<ImportedAgent>,
    pub media_files: usize,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportedAgent {
    pub id: String,
    pub name: String,
    pub agents: usize,
}

struct MediaFile {
    relative: String,
    bytes: Vec<u8>,
}

impl Ride {
    /// A full Agent bundle: one top-level Agent, every descendant, their self
    /// state, the conversation each keeps, and the owner's media.
    pub async fn export_agent(&self, agent_id: &str) -> Result<Vec<u8>, RideError> {
        let root = self.agent_record(agent_id).await?;
        if root.parent_id.is_some() {
            return Err(RideError::Usage {
                usage: "export a top-level Agent".into(),
            });
        }
        let all = self.agents().await?;
        let mut children: HashMap<String, Vec<agents::Model>> = HashMap::new();
        for agent in all {
            if let Some(parent) = agent.parent_id.clone() {
                children.entry(parent).or_default().push(agent);
            }
        }
        let owner = root.id.clone();
        let mut queue = VecDeque::from([root]);
        let mut tree = Vec::new();
        while let Some(agent) = queue.pop_front() {
            let runtime = self.agent(&agent.id).await?;
            if runtime.status().await.is_busy() {
                return Err(RideError::Usage {
                    usage: "cannot export an Agent while it or a sub-agent is running".into(),
                });
            }
            // The document is compacted and flushed first, then read from the
            // file it was written to: a conversation of tens of megabytes is
            // not carried across the bus just to be base64'd here.
            let path = runtime.history().snapshot_file().await?;
            let bytes = std::fs::read(&path).map_err(|err| {
                RideError::Io(std::io::Error::new(
                    err.kind(),
                    format!("{}: {err}", path.display()),
                ))
            })?;
            let conversation = ConversationBundle {
                snapshot: base64::engine::general_purpose::STANDARD.encode(&bytes),
            };
            if let Some(kids) = children.remove(&agent.id) {
                queue.extend(kids);
            }
            tree.push(AgentRecord {
                agent,
                conversation,
            });
        }
        let media = self.collect_media(&owner, "agent").await?;
        let media_names = media.iter().map(|file| file.relative.clone()).collect();
        self.pack(
            AgentBundle {
                schema: SCHEMA,
                kind: BundleKind::Agent,
                exported_at: Utc::now(),
                agents: tree,
                media: media_names,
            },
            media,
        )
        .await
    }

    /// Imports one Agent bundle. Every object is new; names that already
    /// exist are suffixed, and references are remapped.
    pub async fn import_bundle(&self, bytes: Vec<u8>) -> Result<ImportSummary, RideError> {
        if bytes.len() > MAX_BUNDLE_BYTES {
            return Err(RideError::Usage {
                usage: "the bundle is too large".into(),
            });
        }
        let (manifest, media) = read_zip(bytes).map_err(|usage| RideError::Usage { usage })?;
        let envelope: Envelope = serde_json::from_slice(&manifest).map_err(invalid_bundle)?;
        if envelope.schema != SCHEMA {
            return Err(RideError::Usage {
                usage: format!("unsupported bundle schema {}", envelope.schema),
            });
        }
        match envelope.kind {
            BundleKind::Agent => {
                let bundle: AgentBundle =
                    serde_json::from_slice(&manifest).map_err(invalid_bundle)?;
                self.import_agent(bundle, media).await
            }
        }
    }

    /// Every media file `owner` holds, each named in the bundle under
    /// `prefix` so two owners cannot claim one name.
    async fn collect_media(&self, owner: &str, prefix: &str) -> Result<Vec<MediaFile>, RideError> {
        let dir = self.media_dir(owner).await?;
        let files = collect_dir(&dir).map_err(|usage| RideError::Usage { usage })?;
        Ok(files
            .into_iter()
            .map(|file| MediaFile {
                relative: format!("{prefix}/{}", file.relative),
                bytes: file.bytes,
            })
            .collect())
    }

    async fn pack<T: Serialize>(
        &self,
        bundle: T,
        media: Vec<MediaFile>,
    ) -> Result<Vec<u8>, RideError> {
        let manifest = serde_json::to_vec(&bundle)?;
        build_zip(manifest, media).map_err(|usage| RideError::Usage { usage })
    }

    async fn import_agent(
        &self,
        bundle: AgentBundle,
        media: BTreeMap<String, Vec<u8>>,
    ) -> Result<ImportSummary, RideError> {
        if bundle.schema != SCHEMA || bundle.kind != BundleKind::Agent {
            return Err(RideError::Usage {
                usage: "the manifest is not an Agent bundle".into(),
            });
        }
        if bundle.agents.is_empty() {
            return Err(RideError::Usage {
                usage: "the Agent bundle is empty".into(),
            });
        }
        let roots: Vec<&AgentRecord> = bundle
            .agents
            .iter()
            .filter(|record| record.agent.parent_id.is_none())
            .collect();
        if roots.len() != 1 {
            return Err(RideError::Usage {
                usage: "an Agent bundle must have exactly one top-level Agent".into(),
            });
        }
        let mut warnings = Vec::new();
        let agent_map: HashMap<String, String> = bundle
            .agents
            .iter()
            .map(|record| (record.agent.id.clone(), Uuid::new_v4().to_string()))
            .collect();
        let mut children: HashMap<String, Vec<AgentRecord>> = HashMap::new();
        let mut root = None;
        let agent_count = bundle.agents.len();
        for record in bundle.agents {
            match record.agent.parent_id.clone() {
                Some(parent) if agent_map.contains_key(&parent) => {
                    children.entry(parent).or_default().push(record);
                }
                Some(_) => {
                    return Err(RideError::Usage {
                        usage: "an Agent bundle has a missing parent".into(),
                    });
                }
                None if root.is_none() => root = Some(record),
                None => {
                    return Err(RideError::Usage {
                        usage: "an Agent bundle has more than one root".into(),
                    });
                }
            }
        }
        let mut ordered = Vec::new();
        let mut queue = VecDeque::from([root.expect("checked above")]);
        while let Some(record) = queue.pop_front() {
            if let Some(kids) = children.remove(&record.agent.id) {
                queue.extend(kids);
            }
            ordered.push(record);
        }
        if ordered.len() != agent_map.len() {
            return Err(RideError::Usage {
                usage: "an Agent bundle is not one tree".into(),
            });
        }
        let root_id = agent_map[&ordered[0].agent.id].clone();
        let mut new_agent_ids = Vec::new();
        let mut written: Vec<String> = Vec::new();
        let mut snapshots: Vec<(std::path::PathBuf, ConversationBundle)> = Vec::new();
        let root_name = self
            .unique_agent_name(&ordered[0].agent.name, &root_id)
            .await?;
        for record in ordered {
            let agent = record.agent;
            let new_id = agent_map[&agent.id].clone();
            let name = if agent.parent_id.is_none() {
                root_name.clone()
            } else {
                self.unique_agent_name(&agent.name, &new_id).await?
            };
            let parent = agent
                .parent_id
                .as_ref()
                .and_then(|parent| agent_map.get(parent).cloned());
            if let Some(model) = agent.model.as_deref()
                && self.settings.config().model(model).is_none()
            {
                warnings.push(format!("model `{model}` is not configured"));
            }
            let written_agent = agents::Model {
                id: new_id.clone(),
                name,
                model: agent.model,
                effort: agent.effort,
                created_at: agent.created_at,
                parent_id: parent,
                description: agent.description,
                avatar: agent.avatar,
                cached_spent: Default::default(),
                last_active_at: None,
            };
            let home = match self
                .home_for(&new_id, written_agent.parent_id.as_deref())
                .await
            {
                Ok(home) => home,
                Err(err) => {
                    for id in &written {
                        self.remove_agent_files(id).await;
                    }
                    return Err(err);
                }
            };
            if let Err(err) = self.store.write(&home.join(AGENT), &written_agent).await {
                for id in &written {
                    self.remove_agent_files(id).await;
                }
                return Err(err);
            }
            written.push(new_id.clone());
            new_agent_ids.push(new_id.clone());
            snapshots.push((home, record.conversation));
        }

        let restored = self.write_snapshots(&snapshots).await;
        if let Err(err) = restored {
            for id in &written {
                self.remove_agent_files(id).await;
            }
            return Err(err);
        }
        for id in new_agent_ids {
            let _ = self.changes.send(id);
        }
        let media_files = self
            .write_agent_media(&media, &root_id, &mut warnings)
            .await;
        Ok(ImportSummary {
            kind: "agent".into(),
            agent: Some(ImportedAgent {
                id: root_id,
                name: root_name,
                agents: agent_count,
            }),
            media_files,
            warnings,
        })
    }

    /// Lands each imported agent's conversation, whole, under its directory.
    ///
    /// The bytes go to a staging file under the agent's own home and are then
    /// handed to the persistence module, which reads and validates them before
    /// replacing what is there: a bundle's conversation may name a file that
    /// is not a conversation, and that arrival has to be refused without
    /// taking the one already in place with it.
    async fn write_snapshots(
        &self,
        snapshots: &[(std::path::PathBuf, ConversationBundle)],
    ) -> Result<(), RideError> {
        for (home, conversation) in snapshots {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&conversation.snapshot)
                .map_err(|err| RideError::Usage {
                    usage: format!("a bundle's conversation is not base64: {err}"),
                })?;
            let staging = History::conversation(home).join("import.staging");
            if let Some(parent) = staging.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&staging, &bytes)?;
            let landed = History::import_snapshot(home, &staging).await;
            let _ = std::fs::remove_file(&staging);
            landed?;
        }
        Ok(())
    }

    /// Writes an Agent bundle's `agent/<path>` files under `owner`.
    async fn write_agent_media(
        &self,
        media: &BTreeMap<String, Vec<u8>>,
        owner: &str,
        warnings: &mut Vec<String>,
    ) -> usize {
        let mut copied = 0;
        for (key, bytes) in media {
            let Some(path) = key.strip_prefix("agent/") else {
                warnings.push(format!("media `{key}` names no owner"));
                continue;
            };
            match self.media_write(owner, path, bytes).await {
                Ok(()) => copied += 1,
                Err(err) => warnings.push(format!("media `{key}`: {err}")),
            }
        }
        copied
    }

    async fn unique_agent_name(&self, name: &str, id: &str) -> Result<String, RideError> {
        let base = name.trim();
        let base = if base.is_empty() { "Agent" } else { base };
        let taken: Vec<String> = self
            .agents()
            .await?
            .into_iter()
            .map(|agent| agent.name)
            .collect();
        Ok(unique(base, id, |name| {
            taken.iter().any(|taken| taken == name)
        }))
    }
}

/// `base`, or `base · <8 of id>` until no name in `taken` holds it.
fn unique(base: &str, id: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut candidate = base.to_string();
    for _ in 0..100 {
        if !taken(&candidate) {
            return candidate;
        }
        candidate = format!("{base} · {}", &id[..8]);
    }
    format!("{base} · {id}")
}

fn invalid_bundle(err: serde_json::Error) -> RideError {
    RideError::Usage {
        usage: format!("invalid bundle manifest: {err}"),
    }
}

fn build_zip(manifest: Vec<u8>, media: Vec<MediaFile>) -> Result<Vec<u8>, String> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file(MANIFEST, deflated)
        .map_err(|err| err.to_string())?;
    zip.write_all(&manifest).map_err(|err| err.to_string())?;
    let mut total = manifest.len();
    for file in media {
        total = total
            .checked_add(file.bytes.len())
            .ok_or_else(|| "the bundle is too large".to_string())?;
        if total > MAX_BUNDLE_BYTES {
            return Err("the bundle is too large".into());
        }
        zip.start_file(format!("{MEDIA}{}", file.relative), stored)
            .map_err(|err| err.to_string())?;
        zip.write_all(&file.bytes).map_err(|err| err.to_string())?;
    }
    zip.finish()
        .map(Cursor::into_inner)
        .map_err(|err| err.to_string())
}

fn collect_dir(root: &Path) -> Result<Vec<MediaFile>, String> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    let mut total = 0usize;
    walk(root, root, &mut files, &mut total)?;
    files.sort_by(|left, right| left.relative.cmp(&right.relative));
    Ok(files)
}

fn walk(
    root: &Path,
    dir: &Path,
    files: &mut Vec<MediaFile>,
    total: &mut usize,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|err| err.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|err| err.to_string())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            walk(root, &path, files, total)?;
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        if meta.len() > media_limit(&path) as u64 {
            return Err(format!("media `{}` is too large", path.display()));
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| "a media path left its owner".to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        safe_relative(&relative)?;
        let bytes = std::fs::read(&path).map_err(|err| err.to_string())?;
        *total = total
            .checked_add(bytes.len())
            .ok_or_else(|| "the bundle is too large".to_string())?;
        if *total > MAX_BUNDLE_BYTES {
            return Err("the bundle is too large".into());
        }
        files.push(MediaFile { relative, bytes });
    }
    Ok(())
}

/// What a bundle's zip unpacks to: the manifest bytes and every file by path.
type Unpacked = (Vec<u8>, BTreeMap<String, Vec<u8>>);

fn read_zip(bytes: Vec<u8>) -> Result<Unpacked, String> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|err| err.to_string())?;
    if archive.len() > MAX_ENTRIES {
        return Err("the bundle has too many files".into());
    }
    let mut manifest = None;
    let mut media = BTreeMap::new();
    let mut total = 0usize;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).map_err(|err| err.to_string())?;
        let name = file.name().map_err(|err| err.to_string())?.into_owned();
        if name.ends_with('/') {
            continue;
        }
        if name == MANIFEST {
            if manifest.is_some() {
                return Err("the bundle has more than one manifest".into());
            }
            if file.size() > MAX_MANIFEST_BYTES as u64 {
                return Err("the manifest is too large".into());
            }
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)
                .map_err(|err| err.to_string())?;
            manifest = Some(bytes);
            continue;
        }
        let relative = name
            .strip_prefix(MEDIA)
            .ok_or_else(|| format!("unexpected bundle file `{name}`"))?;
        safe_relative(relative)?;
        if file.size() > media_limit(std::path::Path::new(relative)) as u64 {
            return Err(format!("media `{relative}` is too large"));
        }
        if media.contains_key(relative) {
            return Err(format!("the bundle repeats `{relative}`"));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|err| err.to_string())?;
        total = total
            .checked_add(bytes.len())
            .ok_or_else(|| "the bundle is too large".to_string())?;
        if total > MAX_BUNDLE_BYTES {
            return Err("the bundle is too large".into());
        }
        media.insert(relative.to_string(), bytes);
    }
    let manifest = manifest.ok_or_else(|| "the bundle has no manifest".to_string())?;
    Ok((manifest, media))
}

fn safe_relative(relative: &str) -> Result<PathBuf, String> {
    let relative = relative.trim().replace('\\', "/");
    if relative.is_empty() || relative.starts_with('/') || relative.contains('\0') {
        return Err("a bundle media path must be relative".into());
    }
    let mut path = PathBuf::new();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains(':') {
            return Err("a bundle media path must stay inside its owner".into());
        }
        path.push(part);
    }
    Ok(path)
}

/// A video is streamed a range at a time, so its file is never held whole;
/// images and other media stay under the smaller cap.
const MAX_VIDEO_BYTES: usize = 512 * 1024 * 1024;

fn media_limit(path: &std::path::Path) -> usize {
    let video = matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("mp4" | "mov" | "webm" | "mkv")
    );
    if video {
        MAX_VIDEO_BYTES
    } else {
        super::media::MAX_MEDIA_BYTES
    }
}
