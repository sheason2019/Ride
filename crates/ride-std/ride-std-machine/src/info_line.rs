//! The `info line` pipeline, moved off hardcoded sender enums and onto an
//! ordered extra table that travels with every prompt. Three channels, one
//! file: client-side enrichment (`prompt-extra`), daemon-side normalisation
//! (`prompt-ingest`) and provider-bound rendering (`provider::stream`). The
//! system-prompt segment that teaches the model to read `#[info(...)]` lives
//! here too, appended to the instruction onion by the machine module.

use ride_std_core::channel::PromptExtraFrame;
use ride_std_core::identity;
use ride_std_core::types::{ContentBlock, Extra, Prompt, Role};
use serde_json::{Value, json};

use crate::ride::kernel::ride_network_host::Context;

pub(crate) const PROMPT_EXTRA: &str = "ride-std::core::prompt-extra";
pub(crate) const PROMPT_INGEST: &str = "ride-std::core::prompt-ingest";
pub(crate) const PROVIDER_STREAM: &str = "ride-std::provider::stream";

pub(crate) const INFO_LINE_PROMPT: &str = r##"消息可能以 `#[info({"source":"…","machine":"…","time":"…",…})]` 元数据开头（回复时不要复述它）：
- `source`：谁发的——`user`、`agent:<名字>`、`<渠道>:<发送者>` 或 `unknown`。
- `machine`：`user` 消息来自的机器 URL（`<machine-code>@<random-id>:<machine-path>`），就是 `machines` 列表里那台。
- `time`：何时发出。
- `kind`：可选语义标记，例如 `report` 表示子 agent 的任务汇报。
- 其余字段（如 `tips`、`conversation` 等）：由外部来源或扩展附带的上下文；若含 `tips`，按其说明回信。"##;

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn client_machine_url() -> String {
    let code = identity::machine_code();
    let cwd = identity::host_cwd();
    // Before the component's `init` refreshes the host env, either may be
    // empty; an incomplete URL is worse than none — the caller then skips the
    // machine key instead of writing a malformed `"@connect:"` value.
    if code.is_empty() || cwd.is_empty() {
        return String::new();
    }
    format!("{}@{}:{}", code, identity::connect_id(), cwd)
}

/// Fill only the metadata a client owns and only where the caller left it out.
fn inject_client_extra(extra: &mut Extra, machine: String, time: String) {
    extra
        .entry("source".into())
        .or_insert_with(|| json!("user"));
    if !machine.is_empty() {
        extra
            .entry("machine".into())
            .or_insert_with(|| Value::String(machine));
    }
    extra
        .entry("time".into())
        .or_insert_with(|| Value::String(time));
}

/// The daemon's fallback for a prompt that crossed the wire without a source
/// or a time. Existing values are never overwritten.
fn normalize_ingest_extra(extra: &mut Extra, time: String) {
    extra
        .entry("source".into())
        .or_insert_with(|| json!("unknown"));
    extra
        .entry("time".into())
        .or_insert_with(|| Value::String(time));
}

/// Render each prompt's extra as the first content block the model reads, then
/// clear it so a second pass cannot render it twice. System prompts carry no
/// conversational metadata, and an empty table renders nothing.
fn render_info_lines(prompts: &mut [Prompt]) {
    for prompt in prompts.iter_mut() {
        if prompt.role == Role::System || prompt.extra.is_empty() {
            continue;
        }
        let Ok(json_text) = serde_json::to_string(&prompt.extra) else {
            continue;
        };
        let block = ContentBlock::Text {
            text: format!("#[info({json_text})]"),
        };
        let at = if matches!(
            prompt.content.first(),
            Some(ContentBlock::Text { text }) if text.starts_with("BEGIN PROMPT [record:")
        ) {
            1
        } else {
            0
        };
        prompt.content.insert(at, block);
        prompt.extra.clear();
    }
}

/// Client side: enrich an inbox entry's extra with the machine and time the
/// client alone knows, in place on the onion answer.
pub(crate) async fn prompt_extra(ctx: &Context) -> Result<(), String> {
    ride_std_core::frame::unwind_chain(ctx, |frame: &mut PromptExtraFrame| {
        inject_client_extra(&mut frame.extra, client_machine_url(), now_rfc3339());
    })
    .await
}

/// Daemon side: normalise the extra a prompt arrived with (source, time) and
/// hand it on. The workspace listener after this one writes the answer.
pub(crate) async fn prompt_ingest(ctx: &Context) -> Result<(), String> {
    let mut record: Value = serde_json::from_slice(&ctx.get_value("frame").unwrap_or_default())
        .map_err(|err| err.to_string())?;
    let mut extra: Extra = record["extra_json"]
        .as_str()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default();
    normalize_ingest_extra(&mut extra, now_rfc3339());
    record["extra_json"] =
        Value::String(serde_json::to_string(&extra).unwrap_or_else(|_| "{}".into()));
    ctx.set_value(
        "frame",
        serde_json::to_vec(&record)
            .map_err(|err| err.to_string())?
            .as_slice(),
    );
    ctx.next().await
}

/// Provider-bound: turn each prompt's extra into an `#[info(...)]` block just
/// before the provider streams, then hand on. The provider listener after this
/// one writes the response and the stream.
pub(crate) async fn provider_stream(ctx: &Context) -> Result<(), String> {
    let mut request: ride_std_core::channel::ProviderStreamRequest =
        serde_json::from_slice(&ctx.get_value("frame").unwrap_or_default())
            .map_err(|err| err.to_string())?;
    render_info_lines(&mut request.prompts);
    ctx.set_value(
        "frame",
        serde_json::to_vec(&request)
            .map_err(|err| err.to_string())?
            .as_slice(),
    );
    ctx.next().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(role: Role, extra: Extra) -> Prompt {
        Prompt {
            role,
            content: vec![ContentBlock::Text {
                text: "hello".into(),
            }],
            extra,
        }
    }

    #[test]
    fn render_info_lines_prepends_deterministic_json_and_clears_extra() {
        let extra: Extra = [
            ("source".to_string(), json!("user")),
            ("time".to_string(), json!("2026-01-01T00:00:00Z")),
        ]
        .into_iter()
        .collect();
        let mut prompts = vec![prompt(Role::User, extra)];
        render_info_lines(&mut prompts);
        let first = match &prompts[0].content.first() {
            Some(ContentBlock::Text { text }) => text.clone(),
            other => panic!("expected an info text block, got {other:?}"),
        };
        // BTreeMap order: "source" then "time".
        assert_eq!(
            first,
            r#"#[info({"source":"user","time":"2026-01-01T00:00:00Z"})]"#
        );
        assert!(prompts[0].extra.is_empty());
        // Idempotent: a second pass inserts nothing new.
        render_info_lines(&mut prompts);
        assert_eq!(prompts[0].content.len(), 2);
    }

    #[test]
    fn render_info_lines_skips_system_and_empty_extra() {
        let mut prompts = vec![
            prompt(
                Role::System,
                [("source".into(), json!("user"))].into_iter().collect(),
            ),
            prompt(Role::User, Extra::new()),
        ];
        render_info_lines(&mut prompts);
        assert_eq!(prompts[0].content.len(), 1);
        assert_eq!(prompts[1].content.len(), 1);
    }

    #[test]
    fn render_info_lines_inserts_after_compaction_begin_anchor() {
        let mut p = prompt(
            Role::User,
            [("source".into(), json!("user"))].into_iter().collect(),
        );
        p.content = vec![
            ContentBlock::Text {
                text: "BEGIN PROMPT [record:abc]".into(),
            },
            ContentBlock::Text {
                text: "body".into(),
            },
        ];
        let mut prompts = vec![p];
        render_info_lines(&mut prompts);
        assert!(matches!(
            &prompts[0].content[1],
            ContentBlock::Text { text } if text.starts_with("#[info(")
        ));
    }

    #[test]
    fn inject_client_extra_preserves_existing_keys() {
        let mut extra: Extra = [
            ("source".to_string(), json!("agent:worker")),
            ("machine".to_string(), json!("mine")),
            ("time".to_string(), json!("then")),
        ]
        .into_iter()
        .collect();
        inject_client_extra(&mut extra, "other".into(), "now".into());
        assert_eq!(extra["source"], json!("agent:worker"));
        assert_eq!(extra["machine"], json!("mine"));
        assert_eq!(extra["time"], json!("then"));
    }

    #[test]
    fn normalize_ingest_extra_fills_unknown_and_time() {
        let mut extra = Extra::new();
        normalize_ingest_extra(&mut extra, "now".into());
        assert_eq!(extra["source"], json!("unknown"));
        assert_eq!(extra["time"], json!("now"));

        let mut kept: Extra = [("source".to_string(), json!("lark:Alice"))]
            .into_iter()
            .collect();
        normalize_ingest_extra(&mut kept, "now".into());
        assert_eq!(kept["source"], json!("lark:Alice"));
    }
}
