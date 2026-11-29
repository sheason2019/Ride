//! The `instructions` tool: the same host paragraphs the system prompt
//! carries, read on demand for a directory the caller names.

use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_agent::agent::ToolExecuteFrame;
use crate::ride::std_provider::types::{ContentBlock, ToolDisplayMeta, ToolDisplayStyle, ToolSpec};
use crate::ride::std_workspace::ext::ToolCatalogFrame;
use schemars::JsonSchema;
use serde::Deserialize;
use std::path::PathBuf;

pub(crate) const NAME: &str = "instructions";

pub(crate) const DESCRIPTION: &str = "读取某个目录适用的规则文件和技能清单：该目录及其上级（到 git 根为止）的 `AGENTS.md`、`CLAUDE.md`、`GEMINI.md`，加上机器级的同类文件；技能沿目录向上收到仓库根，再加主目录。默认读当前目录；开始改子目录里的文件前，用它读那一层自己的规则。越近的文件越靠后、越说了算；同名技能最近的赢。技能正文用 `read` 打开返回的路径。";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct InstructionsInput {
    /// The directory whose rules are read; defaults to this machine's cwd.
    #[serde(default)]
    pub(crate) cwd: Option<String>,
}

fn spec() -> ToolSpec {
    let schema = schemars::schema_for!(InstructionsInput);
    ToolSpec {
        name: NAME.into(),
        description: DESCRIPTION.into(),
        input_schema_json: serde_json::to_string(&schemars::schema::Schema::Object(schema.schema))
            .expect("a JSON schema is serializable"),
        display: Some(ToolDisplayMeta {
            verb: Some("instructions".into()),
            style: ToolDisplayStyle::Prose,
            tail_preview: false,
            summary_key: None,
            location_key: None,
        }),
    }
}

pub(crate) async fn catalog(ctx: &Context) -> Result<(), String> {
    ctx.next().await?;
    let frame_wire = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut frame: ToolCatalogFrame =
        serde_json::from_slice(&frame_wire).map_err(|err| err.to_string())?;
    if !frame.subagent && !frame.specs.iter().any(|spec| spec.name == NAME) {
        frame.specs.push(spec());
    }
    let encoded_frame = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", encoded_frame.as_slice());
    Ok(())
}

pub(crate) async fn execute(ctx: &Context) -> Result<(), String> {
    let raw = ctx.get_value("frame").unwrap_or_default();
    let mut frame: ToolExecuteFrame =
        serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    if frame.tool_name != NAME {
        // Not ours: the next listener owns it. Never claim the whole chain.
        return ctx.next().await;
    }
    let input: InstructionsInput = serde_json::from_str(&frame.arguments_json)
        .map_err(|err| format!("invalid instructions arguments: {err}"))?;
    let cwd = input.cwd.map(PathBuf::from);
    match text(cwd) {
        Ok(content) => {
            frame.content_json = serde_json::to_string(&vec![ContentBlock::Text(content)])
                .map_err(|err| err.to_string())?;
            frame.handled = true;
        }
        Err(err) => {
            frame.is_error = true;
            frame.content_json = serde_json::to_string(&vec![ContentBlock::Text(err)])
                .map_err(|err| err.to_string())?;
            frame.handled = true;
        }
    }
    let bytes = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

fn text(cwd: Option<PathBuf>) -> Result<String, String> {
    let host = crate::host(cwd)?;
    let (mut text, skills) = crate::assemble::host_paragraphs(&host, 0, None);
    if host.rules.is_empty() {
        text.push_str(
            "\n没有可读的规则文件：这个目录到 git 根为止都没有 `AGENTS.md`、`CLAUDE.md`、`GEMINI.md`，主目录下也没有。\n",
        );
    }
    if let Some(skills) = skills {
        text.push('\n');
        text.push_str(&skills);
    }
    text.push('\n');
    Ok(text)
}
