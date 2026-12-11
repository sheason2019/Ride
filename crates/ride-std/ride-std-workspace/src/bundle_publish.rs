//! The `bundle_publish` agent tool: hands a bundle to the kernel's
//! `kernel::bundle_publish` door and reports what landed.
//!
//! This tool can package and install code, and that is all it can do. The
//! request shape has no approval field and refuses unknown ones, and the
//! kernel installs with no approvals granted and none inherited from a
//! previous version of the same bundle. A bundle that declares dangerous
//! permissions therefore lands disabled and pending; only the user, in a
//! Ride shell, can approve it. There is deliberately no `bundle_enable` or
//! `bundle_approve` tool beside this one.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ride::kernel::ride_network_host::{self, Context};
use crate::ride::std_provider::types::{ContentBlock, ToolDisplayMeta, ToolDisplayStyle, ToolSpec};
use crate::ride::std_workspace::ext::{
    ToolCatalogResponse, ToolExecuteRequest, ToolExecuteResponse,
};

pub(crate) const TOOL_NAME: &str = "bundle_publish";
const PUBLISH_CHANNEL: &str = "kernel::bundle_publish";

const DESCRIPTION: &str = "Publish (install) a Ride code bundle into the running daemon with no restart. \
Two input forms: (1) `path` — a bundle directory on this machine holding bundle.json plus the ui/ and *.wasm files it names; \
(2) `bundle_json` together with `files` — an in-memory publish needing no host directory: bundle_json is the full bundle.json text and files maps relative paths to {\"text\": \"...\"} or {\"base64\": \"...\"}. \
Minimal zero-permission pure-UI example: bundle_json = {\"name\":\"my-bundle\",\"version\":\"0.1.0\",\"protocol\":\"0.1.0\",\"permissions\":{\"dangerous\":[]},\"modules\":[{\"name\":\"my-mod\",\"version\":\"0.1.0\",\"target\":\"kernel\",\"phase\":\"extension\",\"ui\":{\"mode\":\"esm\",\"entry\":\"ui/entry.js\",\"assets\":\"ui\",\"routes\":[{\"path\":\"/my\",\"title\":\"My\",\"placement\":\"sidebar\"}]}}]} and files = {\"ui/entry.js\":{\"text\":\"export function mount() {}\"}}. \
Publishing grants no permissions and cannot approve any: a bundle declaring dangerous permissions (host_fs/host_exec/host_env/host_net) is installed disabled and pending, and the user must approve it in Ride Settings → Bundles. A zero-danger bundle goes live immediately and appears in the shell without a restart.";

const SCHEMA: &str = r#"{
  "type": "object",
  "additionalProperties": false,
  "properties": {
    "path": {
      "type": "string",
      "description": "Bundle directory on the daemon host holding bundle.json, ui/ and any *.wasm it names. Use this form alone."
    },
    "bundle_json": {
      "type": "string",
      "description": "Full bundle.json text. Use together with `files`; never together with `path`."
    },
    "files": {
      "type": "object",
      "description": "Relative path to file content. Each value is exactly one of {\"text\": string} or {\"base64\": string}. `bundle.json` itself belongs in `bundle_json`, not here.",
      "additionalProperties": {
        "type": "object",
        "additionalProperties": false,
        "properties": {
          "text": { "type": "string" },
          "base64": { "type": "string" }
        }
      }
    }
  }
}"#;

/// The tool arguments an agent may pass. Unknown fields — `approve` above
/// all — are refused at parse time, so this shape cannot be talked into
/// granting a permission.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundlePublishInput {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub bundle_json: Option<String>,
    #[serde(default)]
    pub files: Option<BTreeMap<String, PublishFileInput>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishFileInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base64: Option<String>,
}

/// The kernel-door request: the same shape the tool accepted, minus
/// anything the validation above rejected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct PublishRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bundle_json: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<BTreeMap<String, PublishFileInput>>,
}

#[derive(Debug, Clone, Deserialize)]
struct PublishReply {
    name: String,
    version: String,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    pending: Vec<String>,
    #[serde(default)]
    warnings: Vec<String>,
}

/// The one input rule: a directory, or an in-memory bundle — never both,
/// never neither, and every file exactly one content spelling.
fn to_request(input: &BundlePublishInput) -> Result<PublishRequest, String> {
    match (&input.path, &input.bundle_json, &input.files) {
        (Some(path), None, None) => {
            if path.trim().is_empty() {
                return Err("`path` must not be empty".into());
            }
            Ok(PublishRequest {
                path: Some(path.clone()),
                bundle_json: None,
                files: None,
            })
        }
        (None, Some(bundle_json), Some(files)) => {
            if bundle_json.trim().is_empty() {
                return Err("`bundle_json` must not be empty".into());
            }
            for (name, file) in files {
                match (&file.text, &file.base64) {
                    (Some(_), None) | (None, Some(_)) => {}
                    (Some(_), Some(_)) => {
                        return Err(format!(
                            "file `{name}` takes either `text` or `base64`, not both"
                        ));
                    }
                    (None, None) => {
                        return Err(format!("file `{name}` takes either `text` or `base64`"));
                    }
                }
            }
            Ok(PublishRequest {
                path: None,
                bundle_json: Some(bundle_json.clone()),
                files: Some(files.clone()),
            })
        }
        (Some(_), _, _) => Err(
            "bundle_publish takes either `path`, or `bundle_json` with `files` — not both".into(),
        ),
        _ => {
            Err("bundle_publish needs either `path`, or `bundle_json` together with `files`".into())
        }
    }
}

fn describe(reply: &PublishReply) -> String {
    let mut text = format!(
        "Published bundle `{}` v{}: enabled={}.",
        reply.name, reply.version, reply.enabled
    );
    if !reply.pending.is_empty() {
        text.push_str(&format!(
            " It is DISABLED and pending the user's approval for dangerous permissions ({}). \
             Tell the user to open Ride Settings → Bundles and approve it there; \
             publishing cannot grant approvals, and re-publishing the same name \
             does not inherit an earlier approval.",
            reply.pending.join(", ")
        ));
    }
    for warning in &reply.warnings {
        text.push_str(&format!(" Warning: {warning}"));
    }
    text
}

fn spec() -> ToolSpec {
    ToolSpec {
        name: TOOL_NAME.into(),
        description: DESCRIPTION.into(),
        input_schema_json: SCHEMA.into(),
        display: Some(ToolDisplayMeta {
            verb: Some("publish bundle".into()),
            style: ToolDisplayStyle::Code,
            tail_preview: false,
            summary_key: None,
            location_key: None,
        }),
    }
}

pub(crate) async fn catalog(ctx: &Context) -> Result<(), String> {
    // The catalog request names the agent but not the tool, and this tool
    // is offered to every agent alike, so there is nothing to parse.
    ctx.next().await?;
    let mut response: ToolCatalogResponse = match ctx.get_value("response") {
        Some(raw) => serde_json::from_slice(&raw).map_err(|err| err.to_string())?,
        None => ToolCatalogResponse { specs: Vec::new() },
    };
    let spec = spec();
    if !response.specs.iter().any(|held| held.name == spec.name) {
        response.specs.push(spec);
    }
    let bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

pub(crate) async fn execute(ctx: &Context) -> Result<(), String> {
    let request: ToolExecuteRequest =
        serde_json::from_slice(&ctx.get_value("request").unwrap_or_default())
            .map_err(|err| err.to_string())?;
    if request.tool_name != TOOL_NAME {
        return ctx.next().await;
    }
    let (text, is_error) = match publish(&request.arguments_json).await {
        Ok(text) => (text, false),
        Err(err) => (err, true),
    };
    // `content_json` is a Vec<ContentBlock> on the wire, never a bare object.
    let response = ToolExecuteResponse {
        content_json: serde_json::to_string(&vec![ContentBlock::Text(text)])
            .map_err(|err| err.to_string())?,
        is_error,
    };
    let bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

async fn publish(arguments_json: &str) -> Result<String, String> {
    let input: BundlePublishInput = serde_json::from_str(arguments_json)
        .map_err(|err| format!("invalid bundle_publish arguments: {err}"))?;
    let request = to_request(&input)?;
    let frame = serde_json::to_vec(&request).map_err(|err| err.to_string())?;
    let ctx = Context::new();
    ctx.set_value("request", frame.as_slice());
    ride_network_host::emit(PUBLISH_CHANNEL.to_string(), &ctx)
        .await
        .map_err(|err| format!("the kernel refused the publish: {err}"))?;
    let raw = ctx
        .get_value("response")
        .ok_or_else(|| "the kernel returned no publish report".to_string())?;
    let reply: PublishReply =
        serde_json::from_slice(&raw).map_err(|err| format!("unreadable publish report: {err}"))?;
    Ok(describe(&reply))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &str) -> Result<BundlePublishInput, String> {
        serde_json::from_str(raw).map_err(|err| err.to_string())
    }

    #[test]
    fn an_approve_field_has_no_spelling_in_the_tool_arguments() {
        for raw in [
            r#"{"path":"/tmp/bundle","approve":["host_fs"]}"#,
            r#"{"path":"/tmp/bundle","enabled":true}"#,
            r#"{"bundle_json":"{}","files":{"ui/entry.js":{"text":"x","approve":["host_fs"]}}}"#,
        ] {
            assert!(parse(raw).is_err(), "refused: {raw}");
        }
    }

    #[test]
    fn dir_and_files_are_the_only_two_forms() {
        let dir = parse(r#"{"path":"/tmp/bundle"}"#).expect("dir form");
        assert!(to_request(&dir).is_ok());
        let files = parse(r#"{"bundle_json":"{}","files":{"ui/entry.js":{"text":"export {}"}}}"#)
            .expect("files form");
        assert!(to_request(&files).is_ok());
        for raw in [
            r#"{"path":"/tmp/bundle","bundle_json":"{}","files":{}}"#,
            r#"{"bundle_json":"{}"}"#,
            r#"{"files":{}}"#,
            r#"{}"#,
            r#"{"path":"  "}"#,
            r#"{"bundle_json":"{}","files":{"a.js":{"text":"x","base64":"eA=="}}}"#,
            r#"{"bundle_json":"{}","files":{"a.js":{}}}"#,
        ] {
            let input = parse(raw).expect("parses");
            assert!(to_request(&input).is_err(), "refused: {raw}");
        }
    }

    #[test]
    fn a_pending_reply_tells_the_agent_to_send_the_user_to_approve() {
        let reply = PublishReply {
            name: "risky".into(),
            version: "0.1.0".into(),
            enabled: false,
            pending: vec!["host_fs".into()],
            warnings: Vec::new(),
        };
        let text = describe(&reply);
        assert!(text.contains("risky"), "{text}");
        assert!(text.contains("host_fs"), "{text}");
        assert!(text.contains("Settings"), "{text}");
        let live = PublishReply {
            pending: Vec::new(),
            enabled: true,
            ..PublishReply {
                name: "calm".into(),
                version: "0.1.0".into(),
                enabled: true,
                pending: Vec::new(),
                warnings: Vec::new(),
            }
        };
        assert!(!describe(&live).contains("DISABLED"));
    }

    #[test]
    fn the_advertised_schema_grants_no_approval_path() {
        let schema: serde_json::Value = serde_json::from_str(SCHEMA).expect("schema parses");
        assert_eq!(schema["additionalProperties"], false);
        let properties = schema["properties"].as_object().expect("properties");
        assert!(!properties.contains_key("approve"));
        assert!(!properties.contains_key("enabled"));
        assert!(properties.contains_key("path"));
        assert!(properties.contains_key("files"));
    }
}
