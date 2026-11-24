//! Client-side enrichment of a prompt's `extra` table. The daemon's
//! normalisation and the provider-bound `#[info(...)]` rendering live in the
//! workspace now: those are session concerns, and running them here as well
//! rendered the same table twice.

use ride_std_core::channel::PromptExtraFrame;
use ride_std_core::identity;
use ride_std_core::types::Extra;
use serde_json::{Value, json};

use crate::ride::kernel::ride_network_host::Context;

pub(crate) const PROMPT_EXTRA: &str = "ride-std::core::prompt-extra";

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

/// Client side: enrich an inbox entry's extra with the machine and time the
/// client alone knows, in place on the onion answer.
pub(crate) async fn prompt_extra(ctx: &Context) -> Result<(), String> {
    ride_std_core::frame::unwind_chain(ctx, |frame: &mut PromptExtraFrame| {
        inject_client_extra(&mut frame.extra, client_machine_url(), now_rfc3339());
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
