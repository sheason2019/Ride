//! Zero-permission `ride-std-time` extension module.
//!
//! Attaches write-time `[time: ...]` `ContentBlock::Info` annotations to:
//! - Incoming messages on `ride-std::ext::prompt-ingest` (before persistence)
//! - Tool results on `ride-std::ext::tool-execute` (onion `intercept`, before
//!   `ToolFinished` persists them)

use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_provider::types::ContentBlock;
use crate::ride::std_workspace::ext::{
    PromptIngestRequest, PromptIngestResponse, ToolExecuteResponse,
};
use chrono::{DateTime, SecondsFormat, Utc};

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-time/time-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

const PROMPT_INGEST: &str = "ride-std::ext::prompt-ingest";
const TOOL_EXECUTE: &str = "ride-std::ext::tool-execute";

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
    let content = match ctx.get_value("response") {
        Some(raw) => {
            serde_json::from_slice::<PromptIngestResponse>(&raw)
                .map_err(|err| err.to_string())?
                .content
        }
        None => {
            let Some(req_raw) = ctx.get_value("request") else {
                return Ok(());
            };
            serde_json::from_slice::<PromptIngestRequest>(&req_raw)
                .map_err(|err| err.to_string())?
                .content
        }
    };
    let updated = PromptIngestResponse {
        content: annotate_ingest(content, Utc::now()),
    };
    let encoded = serde_json::to_vec(&updated).map_err(|err| err.to_string())?;
    ctx.set_value("response", &encoded);
    Ok(())
}

async fn handle_tool_execute(ctx: &Context) -> Result<(), String> {
    let started = Utc::now();
    ctx.next().await?;
    let Some(raw) = ctx.get_value("response") else {
        return Ok(());
    };
    let ended = Utc::now();
    let Ok(response) = serde_json::from_slice::<ToolExecuteResponse>(&raw) else {
        return Ok(());
    };
    let updated = annotate_tool_response(response, started, ended);
    let encoded = serde_json::to_vec(&updated).map_err(|err| err.to_string())?;
    ctx.set_value("response", &encoded);
    Ok(())
}

impl exports::ride::kernel::ride_network_guest::Guest for TimeComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        match channel.as_str() {
            PROMPT_INGEST => handle_ingest(ctx).await,
            TOOL_EXECUTE => handle_tool_execute(ctx).await,
            other => Err(format!("unexpected channel `{other}` for ride-std-time")),
        }
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for TimeComponent {
    async fn init() -> Result<(), String> {
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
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
