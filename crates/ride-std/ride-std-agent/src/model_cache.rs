//! Secret-free model catalog cache inside `ride-std-agent`, populated from
//! `ride-std::provider::catalog` and kept fresh by `ride-std::provider::models/live`.

use crate::contract::Effort;
use crate::contract::{CatalogResponse, PublicModel};
use crate::foundation::AgentError;
use crate::ride::kernel::bus::{self, RequestOptions};
use std::sync::{LazyLock, RwLock};

const CATALOG_CHANNEL: &str = crate::contract::channels::PROVIDER_CATALOG_READ;
pub(crate) const MODELS_LIVE_CHANNEL: &str = crate::contract::channels::PROVIDER_MODELS_LIVE;
const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 8192;

#[derive(Clone, Debug)]
pub(crate) struct RunConfig {
    pub(crate) model: String,
    pub(crate) effort: Option<Effort>,
    pub(crate) max_output_tokens: u32,
    pub(crate) compact_effort: Option<Effort>,
    pub(crate) context_window: Option<u32>,
    pub(crate) vision: bool,
    pub(crate) group: Option<String>,
}

static CATALOG: LazyLock<RwLock<CatalogResponse>> =
    LazyLock::new(|| RwLock::new(CatalogResponse { models: Vec::new() }));

pub(crate) fn update(catalog: CatalogResponse) {
    *CATALOG.write().unwrap_or_else(|e| e.into_inner()) = catalog;
}

pub(crate) fn apply_changed(bytes: &[u8]) {
    if let Ok(catalog) = serde_json::from_slice::<CatalogResponse>(bytes) {
        update(catalog);
    }
}

pub(crate) async fn refresh() {
    let opts = RequestOptions {
        node: crate::ride::kernel::bus::RequestNode::Local,
        allow_draining: false,
        target: None,
        timeout_ms: None,
        trace_id: None,
    };
    match bus::request(CATALOG_CHANNEL.to_string(), b"{}".to_vec(), opts).await {
        Ok(raw) if !raw.is_empty() => match serde_json::from_slice::<CatalogResponse>(&raw) {
            Ok(catalog) => update(catalog),
            Err(err) => eprintln!("warning: invalid provider catalog response: {err}"),
        },
        Ok(_) => {}
        Err(err) => eprintln!("warning: failed to refresh provider catalog: {err}"),
    }
}

pub(crate) async fn ensure_fresh_for(model: Option<&str>) {
    let clean = model.map(str::trim).filter(|m| !m.is_empty());
    let needs_refresh = {
        let catalog = CATALOG.read().unwrap_or_else(|e| e.into_inner());
        catalog.models.is_empty()
            || clean.is_some_and(|name| !catalog.models.iter().any(|m| m.name == name))
    };
    if needs_refresh {
        refresh().await;
    }
}

pub(crate) fn model_entry(name: &str) -> Option<PublicModel> {
    CATALOG
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .models
        .iter()
        .find(|m| m.name == name)
        .cloned()
}

pub(crate) fn available_model_names() -> Vec<String> {
    CATALOG
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .models
        .iter()
        .map(|m| m.name.clone())
        .collect()
}

fn format_available_suffix(names: &[String]) -> String {
    if names.is_empty() {
        " (no models configured)".to_string()
    } else {
        format!(" (available: {})", names.join(", "))
    }
}

pub(crate) fn unknown_model_error(name: &str) -> AgentError {
    let suffix = format_available_suffix(&available_model_names());
    AgentError::agent(
        "unknown_model",
        format!("unknown model `{name}`{suffix}"),
        400,
    )
}

pub(crate) fn no_model_error(agent_id: &str) -> AgentError {
    let suffix = format_available_suffix(&available_model_names());
    AgentError::agent(
        "no_model",
        format!("agent `{agent_id}` has no model selected{suffix}"),
        400,
    )
}

pub(crate) fn context_window_of(model: Option<&str>) -> Option<u32> {
    model.and_then(model_entry).and_then(|m| m.context_length)
}

pub(crate) fn check_model_effort(
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<Option<Effort>, AgentError> {
    let resolved = match model {
        Some(name) => Some(model_entry(name).ok_or_else(|| unknown_model_error(name))?),
        None => None,
    };
    let Some(effort) = effort else {
        return Ok(None);
    };
    let parsed = effort_from_name(effort).ok_or_else(|| AgentError::Usage {
        usage: format!("unknown effort `{effort}`; use low, medium, high, xhigh, or max"),
    })?;
    let accepted = resolved.map(|m| m.efforts).unwrap_or_default();
    if accepted.is_empty() {
        return Err(AgentError::Usage {
            usage: format!(
                "model `{}` has no thinking effort to set",
                model.unwrap_or("none")
            ),
        });
    }
    if !accepted.contains(&parsed) {
        let accepted_names = accepted
            .iter()
            .map(|e| effort_name(*e))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(AgentError::Usage {
            usage: format!(
                "model `{}` accepts effort {accepted_names}, not `{}`",
                model.unwrap_or("none"),
                effort_name(parsed)
            ),
        });
    }
    Ok(Some(parsed))
}

pub(crate) fn resolve_run_config(
    agent_id: &str,
    model: Option<&str>,
    effort: Option<&str>,
    group: Option<&str>,
) -> Result<RunConfig, AgentError> {
    let model_name = model
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_string)
        .ok_or_else(|| no_model_error(agent_id))?;
    let entry = model_entry(&model_name).ok_or_else(|| unknown_model_error(&model_name))?;
    let effort = effort
        .and_then(effort_from_name)
        .filter(|e| entry.efforts.contains(e));
    Ok(RunConfig {
        model: model_name,
        effort,
        max_output_tokens: if entry.max_output_tokens == 0 {
            DEFAULT_MAX_OUTPUT_TOKENS
        } else {
            entry.max_output_tokens
        },
        compact_effort: entry.compact_effort,
        context_window: entry.context_length,
        vision: entry.vision,
        group: group.map(str::to_string),
    })
}

pub(crate) fn effort_name(effort: Effort) -> &'static str {
    match effort {
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::Xhigh => "xhigh",
        Effort::Max => "max",
    }
}

pub(crate) fn effort_from_name(name: &str) -> Option<Effort> {
    Some(match name {
        "low" => Effort::Low,
        "medium" => Effort::Medium,
        "high" => Effort::High,
        "xhigh" => Effort::Xhigh,
        "max" => Effort::Max,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_model(name: &str) -> PublicModel {
        PublicModel {
            name: name.into(),
            provider: "stub".into(),
            id: name.into(),
            context_length: Some(128_000),
            max_output_tokens: 8192,
            efforts: Vec::new(),
            compact_effort: None,
            vision: false,
        }
    }

    #[test]
    fn model_errors_list_available_models_and_reject_case_mismatch() {
        update(CatalogResponse {
            models: vec![sample_model("glm-5.3-flash"), sample_model("glm-5.4")],
        });

        let err = resolve_run_config("agent-1", Some("GLM-5.3-flash"), None, None)
            .expect_err("case mismatch must fail");
        match err {
            AgentError::Agent { code, message, .. } => {
                assert_eq!(code, "unknown_model");
                assert!(message.contains("GLM-5.3-flash"), "{message}");
                assert!(message.contains("glm-5.3-flash"), "{message}");
                assert!(message.contains("glm-5.4"), "{message}");
            }
            other => panic!("unexpected error: {other:?}"),
        }

        let missing =
            resolve_run_config("agent-1", None, None, None).expect_err("missing model must fail");
        match missing {
            AgentError::Agent { code, message, .. } => {
                assert_eq!(code, "no_model");
                assert!(message.contains("glm-5.3-flash"), "{message}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }
}
