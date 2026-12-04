//! The `instructions` tool: the same host paragraphs the system prompt
//! carries, read on demand for a directory the caller names.

use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_provider::types::{ContentBlock, ToolDisplayMeta, ToolDisplayStyle, ToolSpec};
use crate::ride::std_workspace::ext::{
    ToolCatalogRequest, ToolCatalogResponse, ToolExecuteRequest, ToolExecuteResponse,
};
use serde::Deserialize;
use std::path::PathBuf;

pub(crate) const NAME: &str = "instructions";

pub(crate) const DESCRIPTION: &str = "读取某个目录适用的规则文件和技能清单：该目录及其上级（到 git 根为止）的 `AGENTS.md`、`CLAUDE.md`、`GEMINI.md`，加上机器级的同类文件；技能沿目录向上收到仓库根，再加主目录。默认读当前目录；开始改子目录里的文件前，用它读那一层自己的规则。越近的文件越靠后、越说了算；同名技能最近的赢。技能正文用 `read` 打开返回的路径。";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InstructionsInput {
    /// The directory whose rules are read; defaults to this machine's cwd.
    #[serde(default)]
    pub(crate) cwd: Option<String>,
}

const INPUT_SCHEMA: &str = r#"{"$schema":"http://json-schema.org/draft-07/schema#","title":"InstructionsInput","type":"object","properties":{"cwd":{"description":"The directory whose rules are read; defaults to this machine's cwd.","type":["string","null"]}},"additionalProperties":false}"#;

fn spec() -> ToolSpec {
    ToolSpec {
        name: NAME.into(),
        description: DESCRIPTION.into(),
        input_schema_json: INPUT_SCHEMA.into(),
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
    let raw = ctx.get_value("request").unwrap_or_default();
    let request: ToolCatalogRequest =
        serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    ctx.next().await?;
    let mut response = match ctx.get_value("response") {
        Some(raw) => {
            serde_json::from_slice::<ToolCatalogResponse>(&raw).map_err(|err| err.to_string())?
        }
        None => ToolCatalogResponse { specs: Vec::new() },
    };
    if !request.subagent && !response.specs.iter().any(|spec| spec.name == NAME) {
        response.specs.push(spec());
    }
    let encoded = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", encoded.as_slice());
    Ok(())
}

pub(crate) async fn execute(ctx: &Context) -> Result<(), String> {
    let raw = ctx.get_value("request").unwrap_or_default();
    let request: ToolExecuteRequest =
        serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    if request.tool_name != NAME {
        // Not ours: the next listener owns it. Never claim the whole chain.
        return ctx.next().await;
    }
    let response = match serde_json::from_str::<InstructionsInput>(&request.arguments_json) {
        Ok(input) => match text(input.cwd.map(PathBuf::from)) {
            Ok(content) => ToolExecuteResponse {
                content_json: serde_json::to_string(&vec![ContentBlock::Text(content)])
                    .map_err(|err| err.to_string())?,
                is_error: false,
            },
            Err(err) => ToolExecuteResponse {
                content_json: serde_json::to_string(&vec![ContentBlock::Text(err)])
                    .map_err(|err| err.to_string())?,
                is_error: true,
            },
        },
        Err(err) => ToolExecuteResponse {
            content_json: serde_json::to_string(&vec![ContentBlock::Text(format!(
                "invalid instructions arguments: {err}"
            ))])
            .map_err(|err| err.to_string())?,
            is_error: true,
        },
    };
    let bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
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
