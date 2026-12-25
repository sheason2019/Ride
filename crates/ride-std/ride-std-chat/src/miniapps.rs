//! Ride-network MiniApp discovery owned by `ride-std-chat`.
//!
//! Modules expose Tauri MiniApps by subscribing to
//! `ghcr.io/sheason2019/ride-std-chat#ext/miniapps` and replying with
//! `{ "miniapps": [ ... ] }`. The host stamps each contributor's unforgeable
//! `module_id` on the gather reply.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::ride::kernel::bus;

pub const CHAT_EXT_MINIAPPS: &str = "ghcr.io/sheason2019/ride-std-chat#ext/miniapps";
const MINIAPPS_GATHER_TIMEOUT_MS: u64 = 2_000;

fn default_miniapp_path() -> String {
    "/".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MiniAppSpec {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub title_i18n: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub description_i18n: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default = "default_miniapp_path")]
    pub path: String,
    #[serde(default)]
    pub order: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MiniAppsContribution {
    pub miniapps: Vec<MiniAppSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MiniAppEntry {
    pub module_id: String,
    #[serde(flatten)]
    pub spec: MiniAppSpec,
}

pub fn normalize_miniapp_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return Some("/".to_string());
    }
    if trimmed.contains('\0')
        || trimmed.contains('\\')
        || trimmed.contains("://")
        || trimmed.contains('#')
        || trimmed.starts_with("//")
    {
        return None;
    }
    let (raw_path, raw_query) = match trimmed.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (trimmed, None),
    };
    let with_leading = if raw_path.is_empty() {
        "/".to_string()
    } else if raw_path.starts_with('/') {
        raw_path.to_string()
    } else {
        format!("/{raw_path}")
    };
    if with_leading.starts_with("//") {
        return None;
    }
    for seg in with_leading.split('/') {
        if seg == ".." || seg.eq_ignore_ascii_case("%2e%2e") {
            return None;
        }
    }
    match raw_query {
        Some(q) if !q.is_empty() => Some(format!("{with_leading}?{q}")),
        _ => Some(with_leading),
    }
}

pub(crate) fn collect_miniapps_from_contributions(
    contributions: Vec<bus::Contribution>,
) -> Vec<MiniAppEntry> {
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut entries = Vec::new();
    for contribution in contributions {
        let raw = match contribution.outcome {
            Ok(raw) => raw,
            Err(err) => {
                eprintln!(
                    "chat: miniapps contributor `{}` failed: {err}",
                    contribution.source
                );
                continue;
            }
        };
        if raw.is_empty() {
            continue;
        }
        let parsed = match serde_json::from_slice::<MiniAppsContribution>(&raw) {
            Ok(parsed) => parsed,
            Err(err) => {
                eprintln!(
                    "chat: invalid miniapps contribution from `{}`: {err}",
                    contribution.source
                );
                continue;
            }
        };
        for mut spec in parsed.miniapps {
            spec.id = spec.id.trim().to_string();
            spec.title = spec.title.trim().to_string();
            if spec.id.is_empty() || spec.title.is_empty() {
                continue;
            }
            let Some(path) = normalize_miniapp_path(&spec.path) else {
                eprintln!(
                    "chat: rejecting unsafe miniapp path `{}` from `{}`",
                    spec.path, contribution.source
                );
                continue;
            };
            if !seen.insert((contribution.source.clone(), spec.id.clone())) {
                continue;
            }
            spec.path = path;
            spec.description = spec
                .description
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            spec.icon = spec
                .icon
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            entries.push(MiniAppEntry {
                module_id: contribution.source.clone(),
                spec,
            });
        }
    }
    entries.sort_by(|a, b| {
        a.spec
            .order
            .cmp(&b.spec.order)
            .then_with(|| {
                a.spec
                    .title
                    .to_lowercase()
                    .cmp(&b.spec.title.to_lowercase())
            })
            .then_with(|| a.module_id.cmp(&b.module_id))
            .then_with(|| a.spec.id.cmp(&b.spec.id))
    });
    entries
}

pub async fn gather_miniapps() -> Result<Vec<MiniAppEntry>, String> {
    let contributions = bus::gather(
        CHAT_EXT_MINIAPPS.to_string(),
        b"{}".to_vec(),
        bus::GatherOptions {
            scope: bus::GatherScope::All,
            timeout_ms: Some(MINIAPPS_GATHER_TIMEOUT_MS),
            trace_id: None,
        },
    )
    .await?;
    Ok(collect_miniapps_from_contributions(contributions))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn contrib(source: &str, body: serde_json::Value) -> bus::Contribution {
        bus::Contribution {
            source: source.to_string(),
            outcome: Ok(serde_json::to_vec(&body).unwrap()),
        }
    }

    #[test]
    fn normalize_miniapp_path_handles_relative_query_and_rejects_unsafe() {
        assert_eq!(normalize_miniapp_path(""), Some("/".into()));
        assert_eq!(normalize_miniapp_path("/"), Some("/".into()));
        assert_eq!(
            normalize_miniapp_path("miniapp/a"),
            Some("/miniapp/a".into())
        );
        assert_eq!(
            normalize_miniapp_path("/miniapp/a?tab=1"),
            Some("/miniapp/a?tab=1".into())
        );
        assert_eq!(
            normalize_miniapp_path("/miniapp/a?"),
            Some("/miniapp/a".into())
        );

        for bad in [
            "//evil.example/app",
            "https://evil.example/app",
            "/miniapp/../secret",
            "/miniapp/%2e%2e/secret",
            "/miniapp\\win",
            "/miniapp#frag",
        ] {
            assert_eq!(normalize_miniapp_path(bad), None, "expected reject: {bad}");
        }
    }

    #[test]
    fn collect_miniapps_dedups_validates_and_sorts_deterministically() {
        let entries = collect_miniapps_from_contributions(vec![
            bus::Contribution {
                source: "local/broken".into(),
                outcome: Err("timeout".into()),
            },
            bus::Contribution {
                source: "local/invalid-json".into(),
                outcome: Ok(b"not-json".to_vec()),
            },
            contrib(
                "local/notes",
                json!({
                    "miniapps": [
                        {
                            "id": "board",
                            "title": "Kanban",
                            "title_i18n": { "zh": "看板" },
                            "description": "Board view",
                            "path": "board?view=all",
                            "order": 20
                        },
                        {
                            "id": "bad-path",
                            "title": "Evil",
                            "path": "https://evil.example"
                        },
                        {
                            "id": " ",
                            "title": "Missing id"
                        }
                    ]
                }),
            ),
            // Duplicate contribution from isomorphic Peer + Central nodes
            contrib(
                "local/notes",
                json!({
                    "miniapps": [
                        {
                            "id": "board",
                            "title": "Kanban Duplicate",
                            "path": "/board",
                            "order": 1
                        }
                    ]
                }),
            ),
            contrib(
                "local/timer",
                json!({
                    "miniapps": [
                        {
                            "id": "focus",
                            "title": "Focus Timer",
                            "icon": "timer",
                            "order": 5
                        }
                    ]
                }),
            ),
        ]);

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].module_id, "local/timer");
        assert_eq!(entries[0].spec.id, "focus");
        assert_eq!(entries[0].spec.path, "/");
        assert_eq!(entries[0].spec.icon.as_deref(), Some("timer"));

        assert_eq!(entries[1].module_id, "local/notes");
        assert_eq!(entries[1].spec.id, "board");
        assert_eq!(entries[1].spec.title, "Kanban");
        assert_eq!(
            entries[1].spec.title_i18n.get("zh").map(String::as_str),
            Some("看板")
        );
        assert_eq!(entries[1].spec.path, "/board?view=all");

        let serialized = serde_json::to_value(&entries[1]).unwrap();
        assert_eq!(
            serialized,
            json!({
                "module_id": "local/notes",
                "id": "board",
                "title": "Kanban",
                "title_i18n": { "zh": "看板" },
                "description": "Board view",
                "path": "/board?view=all",
                "order": 20,
            })
        );
    }
}
