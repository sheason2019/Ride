//! Portable Story and Agent bundles. A bundle is a zip holding one
//! `manifest.json` and the owner's `media/` files. Import always creates new
//! agent ids; each agent's conversation comes along to its own directory.

use super::Ride;
use crate::agent_runtime::History;
use crate::error::RideError;
use crate::store::{
    AGENT, STORY,
    model::{agents, stories},
};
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
    Story,
    Agent,
}

#[derive(Debug, Deserialize)]
struct Envelope {
    schema: u32,
    kind: BundleKind,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoryBundle {
    schema: u32,
    kind: BundleKind,
    exported_at: DateTime<Utc>,
    story: stories::Model,
    narrators: Vec<NarratorBundle>,
    media: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct NarratorBundle {
    agent: agents::Model,
    conversation: ConversationBundle,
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
    pub story: Option<ImportedStory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<ImportedAgent>,
    pub media_files: usize,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportedStory {
    pub id: String,
    pub name: String,
    pub saves: usize,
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
    /// A full Story bundle: the script, every Narrator save, their cast and
    /// logs, the conversation each save keeps, and the Story media.
    pub async fn export_story(&self, story_id: &str) -> Result<Vec<u8>, RideError> {
        let story = self.story_record(story_id).await?;
        if story.published_at.is_none() {
            return Err(RideError::Usage {
                usage: "publish the Story before exporting it".into(),
            });
        }
        let narrators: Vec<agents::Model> = self
            .all_agents()
            .await?
            .into_iter()
            .filter(|agent| agent.role == agents::NARRATOR_ROLE)
            .filter(|agent| agent.story_id.as_deref() == Some(story_id))
            .collect();
        let mut bundles = Vec::with_capacity(narrators.len());
        let mut media = Vec::new();
        for narrator in narrators {
            let runtime = self.narrator(&narrator.id).await?;
            if runtime.status().is_busy() {
                return Err(RideError::Usage {
                    usage: "cannot export a Story while one of its saves is running".into(),
                });
            }
            let conversation = ConversationBundle {
                snapshot: base64::engine::general_purpose::STANDARD
                    .encode(runtime.history().snapshot().await?),
            };
            media.extend(
                self.collect_media(&narrator.id, &format!("saves/{}", narrator.id))
                    .await?,
            );
            bundles.push(NarratorBundle {
                agent: narrator,
                conversation,
            });
        }
        media.extend(self.collect_media(story_id, "story").await?);
        let media_names = media.iter().map(|file| file.relative.clone()).collect();
        self.pack(
            StoryBundle {
                schema: SCHEMA,
                kind: BundleKind::Story,
                exported_at: Utc::now(),
                story,
                narrators: bundles,
                media: media_names,
            },
            media,
        )
        .await
    }

    /// A full Agent bundle: one top-level ordinary Agent, every descendant,
    /// their self state, the conversation each keeps, and the owner's media.
    pub async fn export_agent(&self, agent_id: &str) -> Result<Vec<u8>, RideError> {
        let root = self.agent_record(agent_id).await?;
        if !root.is_agent() || root.parent_id.is_some() {
            return Err(RideError::Usage {
                usage: "export a top-level ordinary Agent; Narrator saves belong to a Story".into(),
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
            if !agent.is_agent() {
                return Err(RideError::Usage {
                    usage: "an Agent bundle cannot contain a Narrator save".into(),
                });
            }
            let runtime = self.agent(&agent.id).await?;
            if runtime.status().is_busy() {
                return Err(RideError::Usage {
                    usage: "cannot export an Agent while it or a sub-agent is running".into(),
                });
            }
            let conversation = ConversationBundle {
                snapshot: base64::engine::general_purpose::STANDARD
                    .encode(runtime.history().snapshot().await?),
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

    /// Imports one Story or Agent bundle. Every object is new; names that
    /// already exist are suffixed, and references are remapped.
    pub async fn import_bundle(&self, bytes: Vec<u8>) -> Result<ImportSummary, RideError> {
        if bytes.len() > MAX_BUNDLE_BYTES {
            return Err(RideError::Usage {
                usage: "the bundle is too large".into(),
            });
        }
        let (manifest, media) = tokio::task::spawn_blocking(move || read_zip(bytes))
            .await
            .map_err(|err| RideError::Usage {
                usage: err.to_string(),
            })?
            .map_err(|usage| RideError::Usage { usage })?;
        let envelope: Envelope = serde_json::from_slice(&manifest).map_err(invalid_bundle)?;
        if envelope.schema != SCHEMA {
            return Err(RideError::Usage {
                usage: format!("unsupported bundle schema {}", envelope.schema),
            });
        }
        match envelope.kind {
            BundleKind::Story => {
                let bundle: StoryBundle =
                    serde_json::from_slice(&manifest).map_err(invalid_bundle)?;
                self.import_story(bundle, media).await
            }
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
        let files = tokio::task::spawn_blocking(move || collect_dir(&dir))
            .await
            .map_err(|err| RideError::Usage {
                usage: err.to_string(),
            })?
            .map_err(|usage| RideError::Usage { usage })?;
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
        tokio::task::spawn_blocking(move || build_zip(manifest, media))
            .await
            .map_err(|err| RideError::Usage {
                usage: err.to_string(),
            })?
            .map_err(|usage| RideError::Usage { usage })
    }

    async fn import_story(
        &self,
        bundle: StoryBundle,
        media: BTreeMap<String, Vec<u8>>,
    ) -> Result<ImportSummary, RideError> {
        if bundle.schema != SCHEMA || bundle.kind != BundleKind::Story {
            return Err(RideError::Usage {
                usage: "the manifest is not a Story bundle".into(),
            });
        }
        if bundle
            .story
            .description
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            return Err(RideError::Usage {
                usage: "the Story bundle has no script".into(),
            });
        }
        let mut warnings = Vec::new();
        let story_id = Uuid::new_v4().to_string();
        let story_name = self
            .unique_story_name(&bundle.story.name, &story_id)
            .await?;
        if bundle.story.published_at.is_none() {
            warnings.push("the imported Story is a draft and has no author".into());
        }
        let story = stories::Model {
            id: story_id.clone(),
            name: story_name.clone(),
            description: bundle.story.description,
            attachments: bundle.story.attachments,
            created_by: None,
            created_at: bundle.story.created_at,
            published_at: bundle.story.published_at,
        };
        self.store
            .write(&self.store.story(&story_id).join(STORY), &story)
            .await?;

        let mut saved = 0usize;
        let mut narrator_ids = Vec::new();
        let mut written: Vec<String> = Vec::new();
        let mut snapshots: Vec<(std::path::PathBuf, ConversationBundle)> = Vec::new();
        let mut narrator_map: HashMap<String, String> = HashMap::new();
        for narrator in bundle.narrators {
            let bundle_id = narrator.agent.id.clone();
            let result = self
                .import_narrator(&story_id, narrator, &mut warnings, &mut written)
                .await;
            let (narrator_id, conversation) = match result {
                Ok(made) => made,
                Err(err) => {
                    for id in &written {
                        self.remove_agent_files(id).await;
                    }
                    self.store.remove_dir(&self.store.story(&story_id)).await?;
                    return Err(err);
                }
            };
            narrator_map.insert(bundle_id, narrator_id.clone());
            snapshots.push((self.store.save(&story_id, &narrator_id), conversation));
            written.push(narrator_id.clone());
            narrator_ids.push(narrator_id);
            saved += 1;
        }
        self.write_snapshots(&snapshots).await?;
        let media_files = self
            .write_story_media(&media, &story_id, &narrator_map, &mut warnings)
            .await;
        for id in narrator_ids {
            let _ = self.changes.send(id);
        }
        let _ = self.story_changes.send(story_id.clone());
        Ok(ImportSummary {
            kind: "story".into(),
            story: Some(ImportedStory {
                id: story_id,
                name: story_name,
                saves: saved,
            }),
            agent: None,
            media_files,
            warnings,
        })
    }

    /// Writes one save of an imported Story and its files: its card ids are
    /// new, and everything that named them follows.
    async fn import_narrator(
        &self,
        story_id: &str,
        bundle: NarratorBundle,
        warnings: &mut Vec<String>,
        written: &mut Vec<String>,
    ) -> Result<(String, ConversationBundle), RideError> {
        if !bundle.agent.is_narrator() {
            return Err(RideError::Usage {
                usage: "a Story bundle contains a non-Narrator save".into(),
            });
        }
        let narrator_id = Uuid::new_v4().to_string();
        let narrator_name = self
            .unique_agent_name(&bundle.agent.name, &narrator_id)
            .await?;
        if let Some(model) = bundle.agent.model.as_deref()
            && self.settings.config().model(model).is_none()
        {
            warnings.push(format!("model `{model}` is not configured"));
        }
        let record = agents::Model {
            id: narrator_id.clone(),
            name: narrator_name,
            model: bundle.agent.model,
            effort: bundle.agent.effort,
            created_at: bundle.agent.created_at,
            parent_id: None,
            description: bundle.agent.description,
            avatar: bundle.agent.avatar,
            role: agents::NARRATOR_ROLE.to_string(),
            story_id: Some(story_id.to_string()),
            archived: bundle.agent.archived,
        };
        let dir = self.store.save(story_id, &narrator_id);
        self.store.write(&dir.join(AGENT), &record).await?;
        written.push(narrator_id.clone());

        Ok((narrator_id, bundle.conversation))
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
        if bundle.agents.iter().any(|record| !record.agent.is_agent()) {
            return Err(RideError::Usage {
                usage: "an Agent bundle cannot contain Narrator saves".into(),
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
        let saves = bundle.agents.len();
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
                role: agents::AGENT_ROLE.to_string(),
                story_id: None,
                archived: false,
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
            story: None,
            agent: Some(ImportedAgent {
                id: root_id,
                name: root_name,
                agents: saves,
            }),
            media_files,
            warnings,
        })
    }

    /// Writes each imported save's conversation, whole, into its directory.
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
            History::write_snapshot(home, &bytes).await?;
        }
        Ok(())
    }

    /// Writes a Story bundle's media: `story/<path>` into the Story itself,
    /// `saves/<narrator>/<path>` into that save's directory.
    async fn write_story_media(
        &self,
        media: &BTreeMap<String, Vec<u8>>,
        story_id: &str,
        narrators: &HashMap<String, String>,
        warnings: &mut Vec<String>,
    ) -> usize {
        let mut copied = 0;
        for (key, bytes) in media {
            let resolved = if let Some(path) = key.strip_prefix("story/") {
                Some((story_id.to_string(), path.to_string()))
            } else if let Some(rest) = key.strip_prefix("saves/") {
                if let Some((save, path)) = rest.split_once('/') {
                    narrators
                        .get(save)
                        .map(|new| (new.clone(), path.to_string()))
                } else {
                    None
                }
            } else {
                None
            };
            let Some((owner, path)) = resolved else {
                warnings.push(format!("media `{key}` names no owner"));
                continue;
            };
            match self.media_write(&owner, &path, bytes).await {
                Ok(()) => copied += 1,
                Err(err) => warnings.push(format!("media `{key}`: {err}")),
            }
        }
        copied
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

    async fn unique_story_name(&self, name: &str, id: &str) -> Result<String, RideError> {
        let base = name.trim();
        let base = if base.is_empty() { "Story" } else { base };
        let mut taken: Vec<String> = Vec::new();
        for dir in self.store.dirs(&self.store.stories()).await? {
            if let Some(story) = self.store.read::<stories::Model>(&dir.join(STORY)).await? {
                taken.push(story.name);
            }
        }
        Ok(unique(base, id, |name| {
            taken.iter().any(|taken| taken == name)
        }))
    }

    async fn unique_agent_name(&self, name: &str, id: &str) -> Result<String, RideError> {
        let base = name.trim();
        let base = if base.is_empty() { "Agent" } else { base };
        let taken: Vec<String> = self
            .all_agents()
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
        if meta.len() > super::media::MAX_MEDIA_BYTES as u64 {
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

fn read_zip(bytes: Vec<u8>) -> Result<(Vec<u8>, BTreeMap<String, Vec<u8>>), String> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|err| err.to_string())?;
    if archive.len() > MAX_ENTRIES {
        return Err("the bundle has too many files".into());
    }
    let mut manifest = None;
    let mut media = BTreeMap::new();
    let mut total = 0usize;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).map_err(|err| err.to_string())?;
        if file.name().ends_with('/') {
            continue;
        }
        let name = file.name().to_string();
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
        if file.size() > super::media::MAX_MEDIA_BYTES as u64 {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_story_bundle_round_trips_with_its_save_and_media() {
        let ride = Ride::bare().await;
        let narrator = ride
            .create_narrator("One", None, Some("A story"))
            .await
            .unwrap();
        let story_id = narrator.story_id.clone().expect("a Story");
        ride.cast_create(&narrator.id, "Alice", Some("A hunter"), None, vec![])
            .await
            .unwrap();
        ride.media_write(&story_id, "avatars/alice.png", b"png")
            .await
            .unwrap();

        let bytes = ride.export_story(&story_id).await.unwrap();
        let summary = ride.import_bundle(bytes).await.unwrap();
        let imported = summary.story.expect("a Story summary");
        assert_ne!(imported.id, story_id);
        assert_eq!(imported.saves, 1);
        assert_eq!(summary.media_files, 1);
        assert!(
            ride.media_path(&imported.id, "avatars/alice.png")
                .await
                .unwrap()
                .exists()
        );

        let save = ride
            .narrators()
            .await
            .unwrap()
            .into_iter()
            .find(|agent| agent.story_id.as_deref() == Some(imported.id.as_str()))
            .expect("an imported save");
        let cast = ride.narrator_characters(&save.id).await.unwrap();
        assert_eq!(cast.len(), 1);
        assert_eq!(cast[0].name, "Alice");
    }

    #[tokio::test]
    async fn an_agent_bundle_round_trips_with_children_and_media() {
        let ride = Ride::bare().await;
        let root = ride.create_agent("Root", None, None, None).await.unwrap();
        ride.create_agent("Child", None, None, Some(&root.id))
            .await
            .unwrap();
        ride.media_write(&root.id, "avatars/root.png", b"png")
            .await
            .unwrap();
        ride.set_avatar(&root.id, "asset:avatars/root.png")
            .await
            .unwrap();

        let bytes = ride.export_agent(&root.id).await.unwrap();
        let summary = ride.import_bundle(bytes).await.unwrap();
        let imported = summary.agent.expect("an Agent summary");
        assert_eq!(imported.agents, 2);
        let agents = ride.agents().await.unwrap();
        let child = agents
            .iter()
            .find(|agent| agent.parent_id.as_deref() == Some(imported.id.as_str()))
            .expect("the imported child");
        assert!(child.name.starts_with("Child"));
        assert!(
            ride.media_path(&imported.id, "avatars/root.png")
                .await
                .unwrap()
                .exists()
        );
    }
}
