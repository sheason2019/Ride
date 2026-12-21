//! `config.json["sources"]` ownership: schema and validation backed by
//! `host/kernel#config`.

use crate::ride::kernel::bus::{self, RequestOptions};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const KERNEL_CONFIG_CHANNEL: &str = "host/kernel#config";
const SECTION: &str = "sources";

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

#[derive(Serialize)]
struct GetSourcesReq<'a> {
    op: &'a str,
    section: &'a str,
}

#[derive(Serialize)]
struct SetSourcesReq<'a> {
    op: &'a str,
    section: &'a str,
    value: &'a BTreeMap<String, SourceConfig>,
}

fn default_opts() -> RequestOptions {
    RequestOptions {
        node: crate::ride::kernel::bus::RequestNode::Local,
        allow_draining: false,
        target: None,
        timeout_ms: None,
    }
}

pub(crate) async fn load() -> Result<BTreeMap<String, SourceConfig>, String> {
    let payload = serde_json::to_vec(&GetSourcesReq {
        op: "get",
        section: SECTION,
    })
    .map_err(|err| err.to_string())?;
    let raw = bus::request(KERNEL_CONFIG_CHANNEL.to_string(), payload, default_opts()).await?;
    let sources: Option<BTreeMap<String, SourceConfig>> =
        serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let sources = sources.unwrap_or_default();
    validate(&sources)?;
    Ok(sources)
}

pub(crate) async fn save(sources: &BTreeMap<String, SourceConfig>) -> Result<(), String> {
    validate(sources)?;
    let payload = serde_json::to_vec(&SetSourcesReq {
        op: "set",
        section: SECTION,
        value: sources,
    })
    .map_err(|err| err.to_string())?;
    let _ = bus::request(KERNEL_CONFIG_CHANNEL.to_string(), payload, default_opts()).await?;
    Ok(())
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
