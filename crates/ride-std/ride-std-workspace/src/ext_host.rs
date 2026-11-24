//! The standard extension host: the channels optional bundles use to extend
//! the core without owning any of its state.
//!
//! There are two directions. The hooks (`EXT_*`) are *emitted* by the core and
//! every subscribed bundle contributes to a frame; with no subscriber the host
//! completes the emit as a no-op and the caller's value stands. The controlled
//! APIs (`CORE_*`) are *answered* here: a zero-permission bundle asks the core
//! to read an agent's extensions, patch its own config namespace, or perform
//! one of a fixed list of agent operations, never touching the document or the
//! filesystem itself.

use crate::BusError;
use crate::ride::kernel::ride_network_host::Context;
use ride_std_core::channel::ToolExecuteFrame;
use ride_std_core::channels::{
    EXT_COMPACTION_FACTS, EXT_CONFIG_VALIDATE, EXT_HTTP, EXT_INSTRUCTION, EXT_TOOL_CATALOG,
    EXT_TOOL_EXECUTE,
};
use ride_std_core::frame::{call_as, call_channel, emit_optional_slice};
use ride_std_core::types::{
    AgentOpsRequest, AgentOpsResponse, CompactionFactsFrame, ConfigValidateFrame, ExtConfigRequest,
    ExtConfigResponse, ExtHttpRequest, ExtHttpResponse, ExtStateRequest, ExtStateResponse,
    InstructionFrame, InstructionSection, ToolSpec,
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

/// The catalog after every extension has added its tools. The core's own
/// tools are the seed, so a bundle can inject another without replacing them.
pub async fn extend_catalog(specs: Vec<ToolSpec>) -> Vec<ToolSpec> {
    let chain = Context::new();
    emit_optional_slice::<Vec<ToolSpec>, BusError>(EXT_TOOL_CATALOG, &specs, &chain)
        .await
        .unwrap_or(specs)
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
pub async fn ext_state(request: Vec<u8>) -> Result<Vec<u8>, BusError> {
    call_as::<ExtStateRequest, ExtStateResponse, _, _, BusError>(request, |request| async move {
        let history = crate::onion::agent_history(request_agent(&request));
        let value = match request {
            ExtStateRequest::Get { namespace, .. } => history
                .and_then(|history| history.ext_get(&namespace))
                .map(|value| ExtStateResponse { value: Some(value) })
                .unwrap_or_default(),
            ExtStateRequest::Set {
                namespace, value, ..
            } => {
                if let Some(history) = history {
                    history
                        .ext_set(&namespace, &value)
                        .map_err(BusError::internal)?;
                }
                ExtStateResponse::default()
            }
            ExtStateRequest::Delete { namespace, .. } => {
                if let Some(history) = history {
                    history.ext_delete(&namespace).map_err(BusError::internal)?;
                }
                ExtStateResponse::default()
            }
        };
        Ok(value)
    })
    .await
}

fn request_agent(request: &ExtStateRequest) -> &str {
    match request {
        ExtStateRequest::Get { agent_id, .. }
        | ExtStateRequest::Set { agent_id, .. }
        | ExtStateRequest::Delete { agent_id, .. } => agent_id,
    }
}

/// `CORE_EXT_CONFIG`: read/patch one namespace of `config.extensions`, then
/// persist it. Other namespaces are never touched.
pub async fn ext_config(request: Vec<u8>) -> Result<Vec<u8>, BusError> {
    call_as::<ExtConfigRequest, ExtConfigResponse, _, _, BusError>(request, |request| async move {
        let mut config = crate::platform::config::load_config()
            .await
            .map_err(BusError::internal)?;
        let value = match &request {
            ExtConfigRequest::Get { namespace } => ExtConfigResponse {
                value: config.extensions.get(namespace).cloned(),
            },
            ExtConfigRequest::Patch { namespace, value } => {
                if value.is_null() {
                    config.extensions.remove(namespace);
                } else {
                    config.extensions.insert(namespace.clone(), value.clone());
                }
                crate::platform::config::save_config(&config)
                    .await
                    .map_err(BusError::internal)?;
                ExtConfigResponse::default()
            }
        };
        Ok(value)
    })
    .await
}

/// `CORE_AGENT_OPS`: the fixed, capability-checked operations a zero-permission
/// bundle may ask the core to perform for it.
pub async fn agent_ops(request: Vec<u8>) -> Result<Vec<u8>, BusError> {
    call_as::<AgentOpsRequest, AgentOpsResponse, _, _, BusError>(request, |request| async move {
        let value = match &request {
            AgentOpsRequest::AgentProfileGet { agent_id } => crate::onion::agent_history(agent_id)
                .and_then(|history| history.ext_get("profile"))
                .map(|value| AgentOpsResponse { value: Some(value) })
                .unwrap_or_default(),
            AgentOpsRequest::AgentProfileSet { agent_id, profile } => {
                if let Some(history) = crate::onion::agent_history(agent_id) {
                    history
                        .ext_set("profile", profile)
                        .map_err(BusError::internal)?;
                }
                AgentOpsResponse::default()
            }
            _ => {
                return Err(BusError::internal(format!(
                    "agent operation is not available: {request:?}"
                )));
            }
        };
        Ok(value)
    })
    .await
}

/// `EXT_HTTP`: a bundle serves `/api/ext/<module>/<path>` by emitting this
/// frame. With no bundle mounted the request falls through as a 404 rather
/// than taking the daemon's WebSocket route by mistake.
pub async fn ext_http(request: &ExtHttpRequest) -> ExtHttpResponse {
    let chain = Context::new();
    call_channel::<ExtHttpRequest, ExtHttpResponse, BusError>(EXT_HTTP, request, &chain)
        .await
        .unwrap_or(ExtHttpResponse {
            status: 404,
            body: b"no extension serves this route".to_vec(),
        })
}
