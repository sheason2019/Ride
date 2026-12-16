//! Zero-permission `ride-std-ext-time` extension module.
//!
//! Attaches write-time `[time: ...]` `ContentBlock::Info` annotations to:
//! - Incoming messages on `ride-std::ext::prompt-ingest` (before persistence)
//! - Tool results on `ride-std::ext::tool-execute` (onion `intercept`, before
//!   `ToolFinished` persists them)

use crate::ride::kernel::bus::{Context, ModuleContext};
use crate::ride::kernel::sys::NodeRole;
use crate::ride::std_agent::ext::{PromptIngestRequest, PromptIngestResponse, ToolExecuteResponse};
use crate::ride::std_provider::types::ContentBlock;
use chrono::{DateTime, SecondsFormat, Utc};
use wit_bindgen::rt::async_support::spawn_local;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-ext-time/time-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

const PROMPT_INGEST: &str = "ghcr.io/sheason2019/ride-api/agent#ext/prompt-ingest";
const TOOL_EXECUTE: &str = "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/*";

pub struct TimeComponent;

fn format_rfc3339(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn has_time_info(blocks: &[ContentBlock]) -> bool {
    blocks
        .iter()
        .any(|block| matches!(block, ContentBlock::Info(text) if text.starts_with("[time:")))
}

fn annotate_ingest(mut content: Vec<ContentBlock>, now: DateTime<Utc>) -> Vec<ContentBlock> {
    if !has_time_info(&content) {
        content.insert(
            0,
            ContentBlock::Info(format!("[time: {}]", format_rfc3339(now))),
        );
    }
    content
}

fn annotate_tool_response(
    mut response: ToolExecuteResponse,
    started: DateTime<Utc>,
    ended: DateTime<Utc>,
) -> ToolExecuteResponse {
    let mut blocks: Vec<ContentBlock> = serde_json::from_str(&response.content_json)
        .unwrap_or_else(|_| vec![ContentBlock::Text(response.content_json.clone())]);
    if !has_time_info(&blocks) {
        let elapsed_ms = ended
            .signed_duration_since(started)
            .num_milliseconds()
            .max(0);
        let tag = format!(
            "[time: started={} ended={} elapsed={}ms]",
            format_rfc3339(started),
            format_rfc3339(ended),
            elapsed_ms
        );
        blocks.insert(0, ContentBlock::Info(tag));
        if let Ok(encoded) = serde_json::to_string(&blocks) {
            response.content_json = encoded;
        }
    }
    response
}

async fn handle_ingest(ctx: &Context) -> Result<(), String> {
    ctx.next().await?;
    let content = match ctx.response() {
        Some(raw) => {
            serde_json::from_slice::<PromptIngestResponse>(&raw)
                .map_err(|err| err.to_string())?
                .content
        }
        None => {
            let req_raw = ctx.request();
            if req_raw.is_empty() {
                return Ok(());
            }
            serde_json::from_slice::<PromptIngestRequest>(&req_raw)
                .map_err(|err| err.to_string())?
                .content
        }
    };
    let updated = PromptIngestResponse {
        content: annotate_ingest(content, Utc::now()),
    };
    let encoded = serde_json::to_vec(&updated).map_err(|err| err.to_string())?;
    ctx.set_response(&encoded);
    Ok(())
}

async fn handle_tool_execute(ctx: &Context) -> Result<(), String> {
    let started = Utc::now();
    ctx.next().await?;
    let Some(raw) = ctx.response() else {
        return Ok(());
    };
    let ended = Utc::now();
    let Ok(response) = serde_json::from_slice::<ToolExecuteResponse>(&raw) else {
        return Ok(());
    };
    let updated = annotate_tool_response(response, started, ended);
    let encoded = serde_json::to_vec(&updated).map_err(|err| err.to_string())?;
    ctx.set_response(&encoded);
    Ok(())
}

impl exports::ride::kernel::module_guest::Guest for TimeComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Center {
            return Ok(());
        }
        let mut ingest_sub = ctx.subscribe(PROMPT_INGEST.to_string()).await?;
        let mut tool_sub = ctx.subscribe(TOOL_EXECUTE.to_string()).await?;
        spawn_local(async move {
            while let Some(c) = ingest_sub.next().await {
                spawn_local(async move {
                    match handle_ingest(&c).await {
                        Ok(()) => c.finish(),
                        Err(err) => c.fail(&err),
                    }
                });
            }
        });
        spawn_local(async move {
            while let Some(c) = tool_sub.next().await {
                spawn_local(async move {
                    match handle_tool_execute(&c).await {
                        Ok(()) => c.finish(),
                        Err(err) => c.fail(&err),
                    }
                });
            }
        });
        ctx.ready();
        ctx.wait_teardown().await;
        Ok(())
    }
}

export!(TimeComponent);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ingest_adds_time_info_and_preserves_existing_time_block() {
        let now = DateTime::parse_from_rfc3339("2026-12-06T05:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let annotated = annotate_ingest(vec![ContentBlock::Text("hello".into())], now);
        assert_eq!(
            annotated,
            vec![
                ContentBlock::Info("[time: 2026-12-06T05:30:00Z]".into()),
                ContentBlock::Text("hello".into()),
            ]
        );

        // Re-running keeps existing `[time: ...]` untouched (idempotent), and
        // an existing channel `[time: ...]` block is preserved over `now`.
        let again = annotate_ingest(annotated.clone(), now);
        assert_eq!(again, annotated);

        let from_ext = annotate_ingest(
            vec![
                ContentBlock::Info("[time: 2026-01-01T00:00:00Z]".into()),
                ContentBlock::Text("hi".into()),
            ],
            now,
        );
        assert_eq!(
            from_ext[0],
            ContentBlock::Info("[time: 2026-01-01T00:00:00Z]".into())
        );
    }

    #[test]
    fn tool_execute_prepends_time_info_without_touching_text_payload_or_error_flag() {
        let started = DateTime::parse_from_rfc3339("2026-12-06T05:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let ended = DateTime::parse_from_rfc3339("2026-12-06T05:30:01.250Z")
            .unwrap()
            .with_timezone(&Utc);
        let payload = r#"{"exit_code":0,"stdout":"ok\n","stderr":""}"#;
        let updated = annotate_tool_response(
            ToolExecuteResponse {
                content_json: serde_json::to_string(&vec![ContentBlock::Text(payload.into())])
                    .unwrap(),
                is_error: true,
            },
            started,
            ended,
        );
        assert!(updated.is_error);
        let blocks: Vec<ContentBlock> = serde_json::from_str(&updated.content_json).unwrap();
        assert_eq!(
            blocks,
            vec![
                ContentBlock::Info(
                    "[time: started=2026-12-06T05:30:00Z ended=2026-12-06T05:30:01Z elapsed=1250ms]"
                        .into()
                ),
                ContentBlock::Text(payload.into()),
            ]
        );
    }
}
