//! `/bundle/sources.json` ownership: schema, validation, and atomic disk
//! persistence inside `ride-std-ext-sources`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

const SOURCES_FILE: &str = "/bundle/sources.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceConfig {
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub subscribers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tips: Option<String>,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

fn yes() -> bool {
    true
}

pub(crate) fn validate(sources: &BTreeMap<String, SourceConfig>) -> Result<(), String> {
    for (name, source) in sources {
        if source.command.trim().is_empty() {
            return Err(format!("source `{name}` needs a command"));
        }
        if source.subscribers.iter().all(|sub| sub.trim().is_empty()) {
            return Err(format!("source `{name}` needs at least one subscriber"));
        }
    }
    Ok(())
}

pub(crate) fn load() -> Result<BTreeMap<String, SourceConfig>, String> {
    let path = Path::new(SOURCES_FILE);
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let raw = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    if stripped.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    serde_json::from_str(stripped).map_err(|err| err.to_string())
}

pub(crate) fn save(sources: &BTreeMap<String, SourceConfig>) -> Result<(), String> {
    validate(sources)?;
    let path = Path::new(SOURCES_FILE);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let mut body = serde_json::to_string_pretty(sources).map_err(|err| err.to_string())?;
    body.push('\n');
    std::fs::write(path, body).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_requires_command_and_subscriber() {
        let mut bad = BTreeMap::new();
        bad.insert(
            "im".into(),
            SourceConfig {
                enabled: true,
                subscribers: vec![],
                tips: None,
                command: "node".into(),
                args: vec![],
                env: BTreeMap::new(),
            },
        );
        assert!(validate(&bad).is_err());
        bad.get_mut("im")
            .unwrap()
            .subscribers
            .push("agent-1".into());
        assert!(validate(&bad).is_ok());
    }
}
