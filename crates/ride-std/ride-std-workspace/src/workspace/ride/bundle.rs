//! Portable Agent bundles: the zip a ride exports and imports whole.
//!
//! A bundle is one `manifest.json` plus the owner's `media/` files. What it
//! carries beyond that is one `AgentRecord` per agent, the parent each one
//! hangs off (the tree is this instance's `relations.json`, so the bundle
//! flattens it into the manifest), and each conversation's snapshot bytes.
//!
//! The snapshots and the media are `ride-std-agent`'s to hand over and to land:
//! this side reads a snapshot file straight off the disk and asks the agent
//! module where that file and those bytes belong, so a conversation of tens of
//! megabytes is never carried across the bus.

use crate::agent_api::{self, Request};
use crate::doc::error::RideError;
use crate::doc::status::AgentRecord;
use crate::server::media::MediaFile;
use crate::workspace::Ride;
use base64::Engine;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Cursor, Read, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const SCHEMA: u32 = 5;
const MANIFEST: &str = "manifest.json";
const MEDIA: &str = "media/";
const MAX_BUNDLE_BYTES: usize = 512 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
/// The largest image one agent's media may hold.
const MAX_MEDIA_BYTES: usize = 32 * 1024 * 1024;
/// The largest video: streamed a range at a time, so its file is never held
/// whole.
const MAX_VIDEO_BYTES: usize = 512 * 1024 * 1024;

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

/// One agent in the bundle: its row, the agent it hangs off (the bundle's own
/// id space), and its conversation.
#[derive(Debug, Serialize, Deserialize)]
struct BundledAgent {
    agent: AgentRecord,
    parent_id: Option<String>,
    conversation: ConversationBundle,
}

#[derive(Debug, Serialize, Deserialize)]
struct AgentBundle {
    schema: u32,
    kind: BundleKind,
    exported_at: DateTime<Utc>,
    agents: Vec<BundledAgent>,
    media: Vec<String>,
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
/// A full Agent bundle: one top-level Agent, every descendant, the conversation
/// each keeps, and the owner's media.
pub async fn export_agent(ride: &Ride, agent_id: &str) -> Result<Vec<u8>, RideError> {
    let root: AgentRecord = agent_api::call_typed(&Request::Get {
        id: agent_id.to_string(),
        open: false,
    })
    .await?;
    if ride.relations.parent_of(agent_id).await.is_some() {
        return Err(RideError::Usage {
            usage: "export a top-level Agent".into(),
        });
    }
    let edges = ride.relations.edges().await;
    let mut queue = VecDeque::from([root]);
    let mut tree = Vec::new();
    while let Some(record) = queue.pop_front() {
        let view: crate::server::agents::AgentView = agent_api::call_typed(&Request::Get {
            id: record.id.clone(),
            open: true,
        })
        .await?;
        if view.status.is_busy() {
            return Err(RideError::Usage {
                usage: "cannot export an Agent while it or a sub-agent is running".into(),
            });
        }
        // The document is compacted and flushed first, then read from the file
        // it was written to: a conversation of tens of megabytes is not carried
        // across the bus just to be base64'd here.
        let path = agent_api::path(&Request::SnapshotFile {
            id: record.id.clone(),
        })
        .await?;
        let bytes = std::fs::read(&path).map_err(|err| {
            RideError::Io(std::io::Error::new(err.kind(), format!("{path}: {err}")))
        })?;
        let parent_id = edges.get(&record.id).cloned();
        for child in ride.relations.children_of(&record.id).await {
            if let Ok(child_row) = agent_api::call_typed::<AgentRecord>(&Request::Get {
                id: child,
                open: false,
            })
            .await
            {
                queue.push_back(child_row);
            }
        }
        tree.push(BundledAgent {
            agent: record,
            parent_id,
            conversation: ConversationBundle {
                snapshot: base64::engine::general_purpose::STANDARD.encode(&bytes),
            },
        });
    }
    let media = collect_media(agent_id).await?;
    let media_names = media.iter().map(|file| file.relative.clone()).collect();
    build_zip(
        serde_json::to_vec(&AgentBundle {
            schema: SCHEMA,
            kind: BundleKind::Agent,
            exported_at: Utc::now(),
            agents: tree,
            media: media_names,
        })?,
        media,
    )
    .map_err(|usage| RideError::Usage { usage })
}

/// Imports one Agent bundle. Every object is new; names that already exist are
/// suffixed, and references are remapped.
pub async fn import_bundle(ride: &Ride, bytes: Vec<u8>) -> Result<ImportSummary, RideError> {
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
            let bundle: AgentBundle = serde_json::from_slice(&manifest).map_err(invalid_bundle)?;
            import_agent(ride, bundle, media).await
        }
    }
}

async fn import_agent(
    ride: &Ride,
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
    // The tree arrives flattened: one root, every other record naming a parent
    // the bundle itself holds.
    let by_id: HashMap<String, BundledAgent> = bundle
        .agents
        .into_iter()
        .map(|record| (record.agent.id.clone(), record))
        .collect();
    let agent_count = by_id.len();
    let roots: Vec<String> = by_id
        .iter()
        .filter(|(_, record)| record.parent_id.is_none())
        .map(|(id, _)| id.clone())
        .collect();
    if roots.len() != 1 {
        return Err(RideError::Usage {
            usage: "an Agent bundle must have exactly one top-level Agent".into(),
        });
    }
    let old_root = roots.into_iter().next().expect("checked above");
    let root_name = bundle_root_name(&by_id, &old_root);

    // Every agent is one create: a row the agent module writes, and an id it
    // generates. The bundle's ids are only used to walk its own tree.
    let new_root_id = agent_api::call_typed::<AgentRecord>(&Request::Create {
        name: root_name.clone(),
        model: by_id[&old_root].agent.model.clone(),
        effort: by_id[&old_root].agent.effort.clone(),
        media_owner: None,
        subagent: false,
    })
    .await?
    .id;
    let mut created = vec![new_root_id.clone()];
    let mut warnings = Vec::new();
    let mut remap: HashMap<String, String> =
        HashMap::from([(old_root.clone(), new_root_id.clone())]);
    // The root's conversation lands first; then each child under its parent.
    let mut queue = VecDeque::from([old_root.clone()]);
    let mut ordered = vec![old_root];
    while let Some(parent) = queue.pop_front() {
        let children: Vec<String> = by_id
            .iter()
            .filter(|(_, record)| record.parent_id.as_deref() == Some(parent.as_str()))
            .map(|(id, _)| id.clone())
            .collect();
        for child in children {
            queue.push_back(child.clone());
            ordered.push(child);
        }
    }
    if ordered.len() != agent_count {
        return Err(RideError::Usage {
            usage: "an Agent bundle is not one tree".into(),
        });
    }
    for old_id in ordered.iter().skip(1) {
        let record = &by_id[old_id];
        let parent = record.parent_id.clone();
        let new_parent = parent
            .as_ref()
            .and_then(|parent| remap.get(parent))
            .cloned();
        if parent.is_some() && new_parent.is_none() {
            return Err(RideError::Usage {
                usage: "an Agent bundle has a missing parent".into(),
            });
        }
        if let Some(model) = record.agent.model.as_deref()
            && ride.settings.config().model(model).is_none()
        {
            warnings.push(format!("model `{model}` is not configured"));
        }
        let created_child = agent_api::call_typed::<AgentRecord>(&Request::Create {
            name: record.agent.name.clone(),
            model: record.agent.model.clone(),
            effort: record.agent.effort.clone(),
            media_owner: new_parent.clone(),
            subagent: true,
        })
        .await;
        let child = match created_child {
            Ok(child) => child,
            Err(err) => {
                cleanup(ride, &created).await;
                return Err(err);
            }
        };
        if let Some(parent) = new_parent.as_deref() {
            ride.relations.set_parent(&child.id, Some(parent)).await?;
        }
        remap.insert(old_id.clone(), child.id.clone());
        created.push(child.id.clone());
    }

    // The conversations land whole, through the module that validates them
    // before replacing anything.
    for old_id in &ordered {
        let Some(new_id) = remap.get(old_id) else {
            continue;
        };
        let record = &by_id[old_id];
        if let Err(err) = land_snapshot(new_id, &record.conversation).await {
            cleanup(ride, &created).await;
            return Err(err);
        }
    }
    let media_files = write_agent_media(&new_root_id, &media, &mut warnings).await;
    Ok(ImportSummary {
        kind: "agent".into(),
        agent: Some(ImportedAgent {
            id: new_root_id,
            name: root_name,
            agents: agent_count,
        }),
        media_files,
        warnings,
    })
}

fn bundle_root_name(by_id: &HashMap<String, BundledAgent>, root: &str) -> String {
    let name = by_id
        .get(root)
        .map(|record| record.agent.name.trim().to_string())
        .unwrap_or_default();
    if name.is_empty() {
        "Agent".into()
    } else {
        name
    }
}

/// Undoes a half-landed import: every agent it created goes, and the edges it
/// wrote with them.
async fn cleanup(ride: &Ride, created: &[String]) {
    for id in created.iter().rev() {
        let _ = ride.relations.set_parent(id, None).await;
        let _ = agent_api::call(&Request::Delete { id: id.clone() }).await;
    }
}

/// Lands one imported conversation under `id`: the bytes go to a staging file
/// under the agent's own home, then to the module that reads and validates them
/// before replacing what is there — a bundle's conversation may name a file that
/// is not a conversation, and that arrival has to be refused without taking the
/// one already in place.
async fn land_snapshot(id: &str, conversation: &ConversationBundle) -> Result<(), RideError> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&conversation.snapshot)
        .map_err(|err| RideError::Usage {
            usage: format!("a bundle's conversation is not base64: {err}"),
        })?;
    let media = agent_api::path(&Request::MediaDir {
        owner: id.to_string(),
    })
    .await?;
    let dir = std::path::PathBuf::from(media).with_file_name("conversation");
    let staging = dir.join("import.staging");
    if let Some(parent) = staging.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&staging, &bytes)?;
    let landed = agent_api::call(&Request::ImportSnapshot {
        id: id.to_string(),
        path: staging.display().to_string(),
    })
    .await;
    let _ = std::fs::remove_file(&staging);
    landed?;
    Ok(())
}

/// Every media file `owner` holds, each named in the bundle under `agent/` so
/// two owners cannot claim one name.
async fn collect_media(owner: &str) -> Result<Vec<MediaFile>, RideError> {
    let dir = agent_api::path(&Request::MediaDir {
        owner: owner.to_string(),
    })
    .await?;
    let files = crate::server::media::collect_dir(std::path::Path::new(&dir))
        .map_err(|usage| RideError::Usage { usage })?;
    Ok(files
        .into_iter()
        .map(|file| MediaFile {
            relative: format!("agent/{}", file.relative),
            bytes: file.bytes,
        })
        .collect())
}

/// Writes an Agent bundle's `agent/<path>` files under `owner`.
async fn write_agent_media(
    owner: &str,
    media: &BTreeMap<String, Vec<u8>>,
    warnings: &mut Vec<String>,
) -> usize {
    let mut copied = 0;
    for (key, bytes) in media {
        let Some(path) = key.strip_prefix("agent/") else {
            warnings.push(format!("media `{key}` names no owner"));
            continue;
        };
        let relative = path.to_string();
        let bytes_base64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        match agent_api::call(&Request::MediaWrite {
            owner: owner.to_string(),
            relative,
            bytes_base64,
        })
        .await
        {
            Ok(_) => copied += 1,
            Err(err) => warnings.push(format!("media `{key}`: {err}")),
        }
    }
    copied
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

/// A bundle's media path, checked: relative, no climb, no drive.
pub(crate) fn safe_relative(relative: &str) -> Result<std::path::PathBuf, String> {
    let relative = relative.trim().replace('\\', "/");
    if relative.is_empty() || relative.starts_with('/') || relative.contains('\0') {
        return Err("a bundle media path must be relative".into());
    }
    let mut path = std::path::PathBuf::new();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains(':') {
            return Err("a bundle media path must stay inside its owner".into());
        }
        path.push(part);
    }
    Ok(path)
}

fn media_limit(path: &std::path::Path) -> usize {
    let video = matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("mp4" | "mov" | "webm" | "mkv")
    );
    if video {
        MAX_VIDEO_BYTES
    } else {
        MAX_MEDIA_BYTES
    }
}
