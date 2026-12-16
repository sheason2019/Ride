//! Portable Agent bundles: export/import inside `ride-std-agent`.

use super::agents::{self, CreateAgent};
use super::api::agent_meta;
use super::error::AgentError;
use super::media::{MAX_MEDIA_BYTES, MAX_VIDEO_BYTES, check_relative};
use super::store::AgentRecord;
use crate::model_cache;
use crate::ride::std_agent::api::BundleImportSummary;
use crate::ride::std_agent::events::Status;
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
const MAX_BUNDLE_BYTES: usize = MAX_VIDEO_BYTES;
const MAX_MANIFEST_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BundleKind {
    Agent,
}

#[derive(Debug, Serialize, Deserialize)]
struct ConversationBundle {
    snapshot: String,
}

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

pub(crate) async fn export_agent(agent_id: &str) -> Result<Vec<u8>, AgentError> {
    let reg = agents::get()?;
    let mut root = reg.record(agent_id).await?;
    root.media_owner = None;
    if root.parent_id.is_some() {
        return Err(AgentError::Usage {
            usage: "export a top-level Agent".into(),
        });
    }
    let rows = reg.rows().await?;
    let mut by_parent: HashMap<String, Vec<AgentRecord>> = HashMap::new();
    for mut rec in rows {
        rec.media_owner = None;
        if let Some(parent) = rec.parent_id.clone() {
            by_parent.entry(parent).or_default().push(rec);
        }
    }
    let mut queue = VecDeque::from([root]);
    let mut tree = Vec::new();
    while let Some(record) = queue.pop_front() {
        let view = reg.view(&record.id, true).await?;
        if matches!(view.status, Status::Answering | Status::Compacting) {
            return Err(AgentError::Usage {
                usage: "cannot export an Agent while it or a sub-agent is running".into(),
            });
        }
        let bytes = crate::storage::snapshot_bytes(&record.id)
            .await
            .map_err(|f| AgentError::agent(f.code, f.message, f.status.unwrap_or(500)))?;
        let parent_id = record.parent_id.clone();
        if let Some(children) = by_parent.remove(&record.id) {
            for child in children {
                queue.push_back(child);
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
    .map_err(|usage| AgentError::Usage { usage })
}

pub(crate) async fn import_bundle(bytes: Vec<u8>) -> Result<BundleImportSummary, AgentError> {
    if bytes.len() > MAX_BUNDLE_BYTES {
        return Err(AgentError::Usage {
            usage: "the bundle is too large".into(),
        });
    }
    let (manifest, media) = read_zip(bytes).map_err(|usage| AgentError::Usage { usage })?;
    let bundle: AgentBundle = serde_json::from_slice(&manifest).map_err(invalid_bundle)?;
    if bundle.schema != SCHEMA {
        return Err(AgentError::Usage {
            usage: format!("unsupported bundle schema {}", bundle.schema),
        });
    }
    if bundle.kind != BundleKind::Agent {
        return Err(AgentError::Usage {
            usage: "the manifest is not an Agent bundle".into(),
        });
    }
    if bundle.agents.is_empty() {
        return Err(AgentError::Usage {
            usage: "the Agent bundle is empty".into(),
        });
    }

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
        return Err(AgentError::Usage {
            usage: "an Agent bundle must have exactly one top-level Agent".into(),
        });
    }
    let old_root = roots.into_iter().next().expect("checked above");
    let root_name = by_id
        .get(&old_root)
        .map(|r| r.agent.name.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "Agent".into());

    let mut queue = VecDeque::from([old_root.clone()]);
    let mut ordered = vec![old_root.clone()];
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
        return Err(AgentError::Usage {
            usage: "an Agent bundle is not one tree".into(),
        });
    }

    let reg = agents::get()?;
    let mut skipped = Vec::new();
    let resolve_imported_model =
        |model: Option<&str>, effort: Option<&str>, skipped: &mut Vec<String>| {
            let Some(model) = model else {
                return (None, None);
            };
            if model_cache::model_entry(model).is_none() {
                skipped.push(format!("model `{model}` is not configured"));
                return (None, None);
            }
            (Some(model.to_string()), effort.map(str::to_string))
        };

    let (root_model, root_effort) = resolve_imported_model(
        by_id[&old_root].agent.model.as_deref(),
        by_id[&old_root].agent.effort.as_deref(),
        &mut skipped,
    );
    let root_record = reg
        .create(CreateAgent {
            name: &root_name,
            model: root_model.as_deref(),
            effort: root_effort.as_deref(),
            parent_id: None,
            media_owner: None,
            subagent: false,
        })
        .await?;
    let new_root_id = root_record.id.clone();
    let mut created_ids = vec![new_root_id.clone()];
    let mut created_metas = vec![agent_meta(&root_record)];
    let mut remap: HashMap<String, String> = HashMap::from([(old_root, new_root_id.clone())]);

    for old_id in ordered.iter().skip(1) {
        let record = &by_id[old_id];
        let new_parent = record
            .parent_id
            .as_ref()
            .and_then(|parent| remap.get(parent))
            .cloned();
        let (child_model, child_effort) = resolve_imported_model(
            record.agent.model.as_deref(),
            record.agent.effort.as_deref(),
            &mut skipped,
        );
        let child = match reg
            .create(CreateAgent {
                name: &record.agent.name,
                model: child_model.as_deref(),
                effort: child_effort.as_deref(),
                parent_id: new_parent.as_deref(),
                media_owner: Some(&new_root_id),
                subagent: true,
            })
            .await
        {
            Ok(child) => child,
            Err(err) => {
                cleanup(&created_ids).await;
                return Err(err);
            }
        };
        remap.insert(old_id.clone(), child.id.clone());
        created_ids.push(child.id.clone());
        created_metas.push(agent_meta(&child));
    }

    for old_id in &ordered {
        let Some(new_id) = remap.get(old_id) else {
            continue;
        };
        let record = &by_id[old_id];
        if let Err(err) = land_snapshot(new_id, &record.conversation) {
            cleanup(&created_ids).await;
            return Err(err);
        }
    }
    write_agent_media(&new_root_id, &media, &mut skipped).await;
    Ok(BundleImportSummary {
        created: created_metas,
        skipped,
    })
}

async fn cleanup(created: &[String]) {
    if let Ok(reg) = agents::get() {
        for id in created.iter().rev() {
            let _ = reg.delete_subtree(id).await;
        }
    }
}

fn land_snapshot(id: &str, conversation: &ConversationBundle) -> Result<(), AgentError> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&conversation.snapshot)
        .map_err(|err| AgentError::Usage {
            usage: format!("a bundle's conversation is not base64: {err}"),
        })?;
    crate::storage::import_snapshot_bytes(id, &bytes)
        .map_err(|f| AgentError::agent(f.code, f.message, f.status.unwrap_or(400)))
}

async fn collect_media(owner: &str) -> Result<Vec<MediaFile>, AgentError> {
    let reg = agents::get()?;
    let real_owner = reg.media().owner_of(owner).await?;
    let dir = reg.media().dir(&real_owner).await?;
    let files = collect_dir(&dir).map_err(|usage| AgentError::Usage { usage })?;
    Ok(files
        .into_iter()
        .map(|file| MediaFile {
            relative: format!("agent/{}", file.relative),
            bytes: file.bytes,
        })
        .collect())
}

async fn write_agent_media(
    owner: &str,
    media: &BTreeMap<String, Vec<u8>>,
    skipped: &mut Vec<String>,
) {
    let Ok(reg) = agents::get() else {
        return;
    };
    for (key, bytes) in media {
        let Some(path) = key.strip_prefix("agent/") else {
            skipped.push(format!("media `{key}` names no owner"));
            continue;
        };
        if let Err(err) = reg.media().write(owner, path, bytes).await {
            skipped.push(format!("media `{key}`: {err}"));
        }
    }
}

fn invalid_bundle(err: serde_json::Error) -> AgentError {
    AgentError::Usage {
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
        check_relative(relative.trim())?;
        if file.size() > media_limit(std::path::Path::new(relative)) {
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

fn media_limit(path: &std::path::Path) -> u64 {
    let video = matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("mp4" | "mov" | "webm" | "mkv")
    );
    if video {
        MAX_VIDEO_BYTES as u64
    } else {
        MAX_MEDIA_BYTES as u64
    }
}

struct MediaFile {
    relative: String,
    bytes: Vec<u8>,
}

fn collect_dir(root: &std::path::Path) -> Result<Vec<MediaFile>, String> {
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
    root: &std::path::Path,
    dir: &std::path::Path,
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
        if meta.len() > MAX_VIDEO_BYTES as u64 {
            return Err(format!("media `{}` is too large", path.display()));
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| "a media path left its owner".to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        check_relative(&relative)?;
        let bytes = std::fs::read(&path).map_err(|err| err.to_string())?;
        *total = total
            .checked_add(bytes.len())
            .ok_or_else(|| "the bundle is too large".to_string())?;
        files.push(MediaFile { relative, bytes });
    }
    Ok(())
}
