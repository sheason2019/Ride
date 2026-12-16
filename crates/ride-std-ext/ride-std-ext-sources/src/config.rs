//! The `extensions.sources` shape and its controlled config access. The same
//! `SourceConfig` the workspace used, now owned by this bundle.

use crate::ride::std_workspace::ext::{ExtConfigPatch, ExtConfigRequest, ExtConfigResponse};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) const NAMESPACE: &str = "sources";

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

async fn call(
    request: ExtConfigRequest,
    optional: bool,
) -> Result<Option<ExtConfigResponse>, String> {
    let channel = "ride-std::core::ext-config";
    let wire = serde_json::to_vec(&request).map_err(|err| err.to_string())?;
    let chain = crate::ride::kernel::bus::Context::new();
    chain.set_request(&wire);
    crate::ride::kernel::bus::call(
        channel.to_string(),
        &chain,
        crate::ride::kernel::bus::CallOptions {
            allow_draining: false,
            optional,
            target: None,
            timeout_ms: None,
        },
    )
    .await?;
    let Some(answer_bytes) = chain.response() else {
        if optional {
            return Ok(None);
        }
        return Err(format!("channel `{channel}` wrote no response"));
    };
    serde_json::from_slice(&answer_bytes)
        .map(Some)
        .map_err(|err| err.to_string())
}

pub(crate) async fn try_load() -> Result<Option<BTreeMap<String, SourceConfig>>, String> {
    let Some(answer) = call(ExtConfigRequest::Get(NAMESPACE.into()), true).await? else {
        return Ok(None);
    };
    match answer.value_json {
        Some(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|err| err.to_string()),
        None => Ok(Some(BTreeMap::new())),
    }
}

pub(crate) async fn load() -> Result<BTreeMap<String, SourceConfig>, String> {
    let answer = call(ExtConfigRequest::Get(NAMESPACE.into()), false)
        .await?
        .expect("non-optional call returns response or error");
    match answer.value_json {
        Some(text) => serde_json::from_str(&text).map_err(|err| err.to_string()),
        None => Ok(BTreeMap::new()),
    }
}

pub(crate) async fn save(sources: &BTreeMap<String, SourceConfig>) -> Result<(), String> {
    call(
        ExtConfigRequest::Patch(ExtConfigPatch {
            namespace: NAMESPACE.into(),
            value_json: serde_json::to_string(sources).map_err(|err| err.to_string())?,
        }),
        false,
    )
    .await?;
    Ok(())
}
