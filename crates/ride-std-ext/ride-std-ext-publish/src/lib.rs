//! The `bundle_publish` agent tool: hands a module package to the kernel's
//! `kernel::bundle_publish` door and reports what landed.
//!
//! Publishing grants no permissions and cannot approve any: `BundlePublishInput`
//! refuses unknown fields (`approve` above all), and re-publishing never inherits
//! earlier approvals.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use wit_bindgen::rt::async_support::spawn_local;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-ext-publish/publish-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

use exports::ride::kernel::module_guest::Guest;
use ride::kernel::bus::{self, CallOptions, Context, ModuleContext};
use ride::kernel::sys::NodeRole;
use ride::std_agent::ext::{ToolCatalogResponse, ToolExecuteRequest, ToolExecuteResponse};
use ride::std_provider::types::{ContentBlock, ToolDisplayMeta, ToolDisplayStyle, ToolSpec};

const TOOL_NAME: &str = "bundle_publish";
const PUBLISH_CHANNEL: &str = "host/kernel#bundle/publish";

const DESCRIPTION: &str = "Publish (install) a Ride module package into the running daemon with no restart. \
Two input forms: (1) `path` — a module directory on this machine holding module.json plus the ui/ and *.wasm files it names; \
(2) `module_json` together with `files` — an in-memory publish needing no host directory: module_json is the full module.json text and files maps relative paths to {\"text\": \"...\"} or {\"base64\": \"...\"}. \
Minimal zero-permission pure-UI example: module_json = {\"id\":\"local/my-mod\",\"version\":\"0.1.0\",\"protocol\":\"0.4.0\",\"assets\":\"ui\",\"permissions\":{\"dangerous\":[]}} and files = {\"ui/entry.js\":{\"text\":\"export function mount() {}\"},\"ui/manifest.json\":{\"text\":\"{\\\"mode\\\":\\\"esm\\\",\\\"entry\\\":\\\"ui/entry.js\\\",\\\"assets\\\":\\\"ui\\\",\\\"routes\\\":[{\\\"path\\\":\\\"/my\\\",\\\"title\\\":\\\"My\\\",\\\"placement\\\":\\\"sidebar\\\"}]}\"}}. \
Publishing grants no permissions and cannot approve any: a module declaring dangerous permissions (host_fs/host_exec/host_env/host_net) is installed disabled and pending, and the user must approve it in Ride Settings → Bundles. A zero-danger module goes live immediately and appears in the shell without a restart.";

const SCHEMA: &str = r#"{
  "type": "object",
  "additionalProperties": false,
  "properties": {
    "path": {
      "type": "string",
      "description": "Module directory on the daemon host holding module.json, ui/ and any *.wasm it names. Use this form alone."
    },
    "module_json": {
      "type": "string",
      "description": "Full module.json text. Use together with `files`; never together with `path`."
    },
    "files": {
      "type": "object",
      "description": "Relative path to file content. Each value is exactly one of {\"text\": string} or {\"base64\": string}. `module.json` itself belongs in `module_json`, not here.",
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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundlePublishInput {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub module_json: Option<String>,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct PublishRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    module_json: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<BTreeMap<String, PublishFileInput>>,
}

#[derive(Debug, Clone, Deserialize)]
struct PublishReply {
    id: String,
    version: String,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    pending: Vec<String>,
    #[serde(default)]
    warnings: Vec<String>,
}

fn to_request(input: &BundlePublishInput) -> Result<PublishRequest, String> {
    match (&input.path, &input.module_json, &input.files) {
        (Some(path), None, None) => {
            if path.trim().is_empty() {
                return Err("`path` must not be empty".into());
            }
            Ok(PublishRequest {
                path: Some(path.clone()),
                module_json: None,
                files: None,
            })
        }
        (None, Some(module_json), Some(files)) => {
            if module_json.trim().is_empty() {
                return Err("`module_json` must not be empty".into());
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
                module_json: Some(module_json.clone()),
                files: Some(files.clone()),
            })
        }
        (Some(_), _, _) => Err(
            "bundle_publish takes either `path`, or `module_json` with `files` — not both".into(),
        ),
        _ => {
            Err("bundle_publish needs either `path`, or `module_json` together with `files`".into())
        }
    }
}

fn describe(reply: &PublishReply) -> String {
    let mut text = format!(
        "Published module `{}` v{}: enabled={}.",
        reply.id, reply.version, reply.enabled
    );
    if !reply.pending.is_empty() {
        text.push_str(&format!(
            " It is DISABLED and pending the user's approval for dangerous permissions ({}). \
             Tell the user to open Ride Settings → Bundles and approve it there; \
             publishing cannot grant approvals, and re-publishing the same module \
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

async fn publish(arguments_json: &str) -> Result<String, String> {
    let input: BundlePublishInput = serde_json::from_str(arguments_json)
        .map_err(|err| format!("invalid bundle_publish arguments: {err}"))?;
    let request = to_request(&input)?;
    let frame = serde_json::to_vec(&request).map_err(|err| err.to_string())?;
    let ctx = Context::new();
    ctx.set_request(frame.as_slice());
    bus::call(
        PUBLISH_CHANNEL.to_string(),
        &ctx,
        CallOptions {
            allow_draining: false,
            optional: false,
            target: None,
            timeout_ms: None,
        },
    )
    .await
    .map_err(|err| format!("the kernel refused the publish: {err}"))?;
    let raw = ctx
        .response()
        .ok_or_else(|| "the kernel returned no publish report".to_string())?;
    let reply: PublishReply =
        serde_json::from_slice(&raw).map_err(|err| format!("unreadable publish report: {err}"))?;
    Ok(describe(&reply))
}

pub struct PublishComponent;

impl Guest for PublishComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Center {
            return Ok(());
        }
        let mut cat_sub = ctx
            .subscribe("ghcr.io/sheason2019/ride-api/agent#ext/tool-catalog".to_string())
            .await?;
        let mut exec_sub = ctx
            .subscribe("ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/@self".to_string())
            .await?;

        spawn_local(async move {
            while let Some(c) = cat_sub.next().await {
                let bytes = serde_json::to_vec(&ToolCatalogResponse {
                    specs: vec![spec()],
                })
                .unwrap_or_default();
                c.set_response(bytes.as_slice());
                c.finish();
            }
        });

        spawn_local(async move {
            while let Some(c) = exec_sub.next().await {
                spawn_local(async move {
                    let res = async {
                        let req: ToolExecuteRequest =
                            serde_json::from_slice(&c.request()).map_err(|e| e.to_string())?;
                        if req.tool_name != TOOL_NAME {
                            return Err(format!("unknown tool `{}`", req.tool_name));
                        }
                        let (text, is_error) = match publish(&req.arguments_json).await {
                            Ok(text) => (text, false),
                            Err(err) => (err, true),
                        };
                        let response = ToolExecuteResponse {
                            content_json: serde_json::to_string(&vec![ContentBlock::Text(text)])
                                .map_err(|e| e.to_string())?,
                            is_error,
                        };
                        let bytes = serde_json::to_vec(&response).map_err(|e| e.to_string())?;
                        c.set_response(bytes.as_slice());
                        Ok::<(), String>(())
                    }
                    .await;
                    match res {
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

export!(PublishComponent);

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
            r#"{"module_json":"{}","files":{"ui/entry.js":{"text":"x","approve":["host_fs"]}}}"#,
        ] {
            assert!(parse(raw).is_err(), "refused: {raw}");
        }
    }

    #[test]
    fn dir_and_files_are_the_only_two_forms() {
        let dir = parse(r#"{"path":"/tmp/bundle"}"#).expect("dir form");
        assert!(to_request(&dir).is_ok());
        let files = parse(r#"{"module_json":"{}","files":{"ui/entry.js":{"text":"export {}"}}}"#)
            .expect("files form");
        assert!(to_request(&files).is_ok());
        for raw in [
            r#"{"path":"/tmp/bundle","module_json":"{}","files":{}}"#,
            r#"{"module_json":"{}"}"#,
            r#"{"files":{}}"#,
            r#"{}"#,
            r#"{"path":"  "}"#,
            r#"{"module_json":"{}","files":{"a.js":{"text":"x","base64":"eA=="}}}"#,
            r#"{"module_json":"{}","files":{"a.js":{}}}"#,
        ] {
            let input = parse(raw).expect("parses");
            assert!(to_request(&input).is_err(), "refused: {raw}");
        }
    }

    #[test]
    fn a_pending_reply_tells_the_agent_to_send_the_user_to_approve() {
        let reply = PublishReply {
            id: "local/risky".into(),
            version: "0.1.0".into(),
            enabled: false,
            pending: vec!["host_fs".into()],
            warnings: Vec::new(),
        };
        let text = describe(&reply);
        assert!(text.contains("local/risky"), "{text}");
        assert!(text.contains("host_fs"), "{text}");
        assert!(text.contains("Settings"), "{text}");
        let live = PublishReply {
            pending: Vec::new(),
            enabled: true,
            ..PublishReply {
                id: "local/calm".into(),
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
