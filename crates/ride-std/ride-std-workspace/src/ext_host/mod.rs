//! The standard extension host: the channels optional bundles use to extend
//! the core without owning any of its state.
//!
//! The hooks (`EXT_*`) are *emitted* by the core and every subscribed bundle
//! contributes to a frame; with no subscriber the host completes the emit as a
//! no-op and the caller's value stands. The controlled APIs (`CORE_*`) are
//! *answered* here: a zero-permission bundle asks the core to read an agent's
//! extensions, patch its own config namespace, or perform one of a fixed list
//! of agent operations, never touching the document or the filesystem itself.

mod agent_ops;

pub use agent_ops::agent_ops;

use crate::BusError;
use crate::ride::kernel::ride_network_host::Context;
use ride_std_core::channel::ToolExecuteFrame;
use ride_std_core::channels::{
    EXT_COMPACTION_FACTS, EXT_CONFIG_VALIDATE, EXT_HTTP, EXT_INSTRUCTION, EXT_TOOL_CATALOG,
    EXT_TOOL_EXECUTE,
};
use ride_std_core::frame::{call_as, emit_optional_as, emit_optional_slice};
use ride_std_core::types::{
    CompactionFactsFrame, ConfigValidateFrame, ExtConfigRequest, ExtConfigResponse, ExtHttpRequest,
    ExtHttpResponse, ExtStateRequest, ExtStateResponse, InstructionFrame, InstructionSection,
    ToolCatalogFrame,
};

/// The instruction sections every extension contributed, in a deterministic
/// order: an extension cannot race another for a position in the system prompt.
pub async fn instruction_sections(agent_id: &str, subagent: bool) -> Vec<InstructionSection> {
    let frame = InstructionFrame {
        agent_id: agent_id.to_string(),
        subagent,
        sections: Vec::new(),
    };
    let chain = Context::new();
    let mut sections =
        emit_optional_slice::<InstructionFrame, BusError>(EXT_INSTRUCTION, &frame, &chain)
            .await
            .map(|frame| frame.sections)
            .unwrap_or_default();
    sections.sort_by(|a, b| a.priority.cmp(&b.priority).then(a.id.cmp(&b.id)));
    sections
}

/// The catalog after every extension has added its tools. The turn's context
/// travels with the specs so a bundle can decide which of its tools belong to
/// a subagent, a seeing model, or a machine-bound turn.
pub async fn extend_catalog(frame: &ToolCatalogFrame) -> ToolCatalogFrame {
    let chain = Context::new();
    emit_optional_slice::<ToolCatalogFrame, BusError>(EXT_TOOL_CATALOG, frame, &chain)
        .await
        .unwrap_or_else(|_| frame.clone())
}

/// Let extensions handle a tool call. The frame's `handled` flag tells the
/// core's chain tail whether it still has to run one of its own tools.
pub async fn extend_tool_execute(frame: &ToolExecuteFrame) -> Result<ToolExecuteFrame, BusError> {
    let chain = Context::new();
    emit_optional_slice::<ToolExecuteFrame, BusError>(EXT_TOOL_EXECUTE, frame, &chain).await
}

/// Extra facts a compaction should carry forward, from every extension that
/// keeps state outside the conversation's history.
pub async fn compaction_facts(frame: &CompactionFactsFrame) -> Vec<String> {
    let chain = Context::new();
    emit_optional_slice::<CompactionFactsFrame, BusError>(EXT_COMPACTION_FACTS, frame, &chain)
        .await
        .map(|frame| frame.facts)
        .unwrap_or_default()
}

/// Let config-owning extensions check a patch before it is saved.
pub async fn config_issues(frame: &ConfigValidateFrame) -> Vec<String> {
    let chain = Context::new();
    emit_optional_slice::<ConfigValidateFrame, BusError>(EXT_CONFIG_VALIDATE, frame, &chain)
        .await
        .map(|frame| frame.issues)
        .unwrap_or_default()
}

/// `CORE_EXT_STATE`: read/write one namespace in an agent's Loro document.
/// Opens the agent lazily so an idle agent is just as reachable as a running
/// one, and flushes the document after a write.
pub async fn ext_state(request: Vec<u8>) -> Result<Vec<u8>, BusError> {
    call_as::<ExtStateRequest, ExtStateResponse, _, _, BusError>(request, |request| async move {
        let workspace = crate::server::workspace()?;
        let agent_id = match &request {
            ExtStateRequest::Get { agent_id, .. }
            | ExtStateRequest::Set { agent_id, .. }
            | ExtStateRequest::Delete { agent_id, .. } => agent_id.clone(),
        };
        let agent = workspace
            .agent(&agent_id)
            .await
            .map_err(|err| BusError::internal(err.to_string()))?;
        let history = agent.history();
        let response = match request {
            ExtStateRequest::Get { namespace, .. } => ExtStateResponse {
                value: history.ext_get(&namespace),
            },
            ExtStateRequest::Set {
                namespace, value, ..
            } => {
                history
                    .ext_set(&namespace, &value)
                    .map_err(BusError::internal)?;
                history.persisted().await;
                ExtStateResponse::default()
            }
            ExtStateRequest::Delete { namespace, .. } => {
                history.ext_delete(&namespace).map_err(BusError::internal)?;
                history.persisted().await;
                ExtStateResponse::default()
            }
        };
        Ok(response)
    })
    .await
}

/// `CORE_EXT_CONFIG`: read/patch one namespace of `config.extensions`, then
/// validate, persist and reload so disk and the in-memory settings agree.
pub async fn ext_config(request: Vec<u8>) -> Result<Vec<u8>, BusError> {
    call_as::<ExtConfigRequest, ExtConfigResponse, _, _, BusError>(request, |request| async move {
        let workspace = crate::server::workspace()?;
        let mut config = crate::platform::config::load_config()
            .await
            .map_err(BusError::internal)?;
        let response = match &request {
            ExtConfigRequest::Get { namespace } => ExtConfigResponse {
                value: config.extensions.get(namespace).cloned(),
            },
            ExtConfigRequest::Patch { namespace, value } => {
                if value.is_null() {
                    config.extensions.remove(namespace);
                } else {
                    config.extensions.insert(namespace.clone(), value.clone());
                }
                crate::server::agents::validate_config(&config)
                    .await
                    .map_err(|err| BusError::internal(err.to_string()))?;
                crate::platform::config::save_config(&config)
                    .await
                    .map_err(BusError::internal)?;
                workspace.reload(config);
                ExtConfigResponse::default()
            }
        };
        Ok(response)
    })
    .await
}

/// `EXT_HTTP`: a bundle serves `/api/ext/<module>/<path>` by emitting this
/// frame. A bundle that does not claim the route leaves `handled` false so
/// the next one in the chain gets a turn; with none, the route 404s.
pub async fn ext_http(request: &ExtHttpRequest) -> ExtHttpResponse {
    let chain = Context::new();
    let not_handled = ExtHttpResponse {
        status: 404,
        handled: false,
        content_type: String::new(),
        body: b"no extension serves this route".to_vec(),
    };
    match emit_optional_as::<ExtHttpRequest, ExtHttpResponse, BusError>(
        EXT_HTTP,
        request,
        not_handled.clone(),
        &chain,
    )
    .await
    {
        Ok(response) if response.handled => response,
        _ => not_handled,
    }
}

#[cfg(test)]
mod tests {
    use ride_std_core::config::{RideConfig, RideConfigPatch};

    #[test]
    fn a_config_patch_persists_one_namespace_without_touching_others() {
        let mut config = RideConfig::default();
        config
            .set_extension("media", &serde_json::json!({"enabled": true}))
            .expect("media writes");
        config
            .set_extension("sources", &serde_json::json!({"bot": {"enabled": true}}))
            .expect("sources writes");

        let patch: RideConfigPatch = serde_json::from_value(serde_json::json!({
            "extensions": { "media": {"enabled": false, "flow": "draw"} }
        }))
        .expect("a patch parses");
        patch.apply(&mut config);

        assert_eq!(
            config.extensions.get("media"),
            Some(&serde_json::json!({"enabled": false, "flow": "draw"}))
        );
        assert!(
            config.extensions.contains_key("sources"),
            "other namespaces stay"
        );

        let delete: RideConfigPatch = serde_json::from_value(serde_json::json!({
            "extensions": { "media": null }
        }))
        .expect("a delete parses");
        delete.apply(&mut config);
        assert!(!config.extensions.contains_key("media"));
        let bytes = serde_json::to_vec(&config).expect("config serializes");
        let reread: RideConfig = serde_json::from_slice(&bytes).expect("config round trips");
        assert_eq!(reread.extensions, config.extensions);
    }
}
