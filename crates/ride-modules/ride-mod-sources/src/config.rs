//! The `extensions.sources` shape and its controlled config access. The same
//! `SourceConfig` the workspace used, now owned by this bundle.

use crate::ride::std_protocol::ext::{ExtConfigPatch, ExtConfigRequest, ExtConfigResponse};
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

async fn call(request: ExtConfigRequest) -> Result<ExtConfigResponse, String> {
    let chain = crate::ride::kernel::ride_network_host::Context::new();
    ride_std_core::frame::emit_optional_as::<_, ExtConfigResponse>(
        ride_std_core::channels::CORE_EXT_CONFIG,
        &request,
        ExtConfigResponse { value_json: None },
        &chain,
    )
    .await
}

pub(crate) async fn load() -> Result<BTreeMap<String, SourceConfig>, String> {
    let answer = call(ExtConfigRequest::Get(NAMESPACE.into())).await?;
    match answer.value_json {
        Some(text) => serde_json::from_str(&text).map_err(|err| err.to_string()),
        None => Ok(BTreeMap::new()),
    }
}

pub(crate) async fn save(sources: &BTreeMap<String, SourceConfig>) -> Result<(), String> {
    call(ExtConfigRequest::Patch(ExtConfigPatch {
        namespace: NAMESPACE.into(),
        value_json: serde_json::to_string(sources).map_err(|err| err.to_string())?,
    }))
    .await?;
    Ok(())
}
