//! `config.json["mcp"]` ownership: schema, strict validation, and
//! persistence backed by `host/kernel#config`.

use crate::http::split_http_url;
use crate::ride::kernel::bus::{self, RequestNode, RequestOptions};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;

const KERNEL_CONFIG_CHANNEL: &str = "host/kernel#config";
pub(crate) const SECTION: &str = "mcp";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
    },
}

impl McpTransport {
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Stdio { .. } => "stdio",
            Self::Http { .. } => "http",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerConfig {
    pub enabled: bool,
    pub transport: McpTransport,
    pub subscribers: Vec<String>,
    pub tips: Option<String>,
}

#[derive(Serialize)]
struct WireMcpServer<'a> {
    enabled: bool,
    #[serde(rename = "type")]
    transport_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    args: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    env: Option<&'a BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    headers: Option<&'a BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    subscribers: &'a Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tips: Option<&'a str>,
}

impl Serialize for McpServerConfig {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = match &self.transport {
            McpTransport::Stdio { command, args, env } => WireMcpServer {
                enabled: self.enabled,
                transport_type: "stdio",
                command: Some(command.as_str()),
                args: (!args.is_empty()).then_some(args.as_slice()),
                env: (!env.is_empty()).then_some(env),
                url: None,
                headers: None,
                subscribers: &self.subscribers,
                tips: self.tips.as_deref(),
            },
            McpTransport::Http { url, headers } => WireMcpServer {
                enabled: self.enabled,
                transport_type: "http",
                command: None,
                args: None,
                env: None,
                url: Some(url.as_str()),
                headers: (!headers.is_empty()).then_some(headers),
                subscribers: &self.subscribers,
                tips: self.tips.as_deref(),
            },
        };
        wire.serialize(serializer)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMcpServer {
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default, rename = "type")]
    transport_type: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Option<Vec<String>>,
    #[serde(default)]
    env: Option<BTreeMap<String, String>>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    subscribers: Vec<String>,
    #[serde(default)]
    tips: Option<String>,
}

fn yes() -> bool {
    true
}

impl TryFrom<RawMcpServer> for McpServerConfig {
    type Error = String;

    fn try_from(raw: RawMcpServer) -> Result<Self, Self::Error> {
        let has_stdio = raw.command.is_some() || raw.args.is_some() || raw.env.is_some();
        let has_http = raw.url.is_some() || raw.headers.is_some();
        let transport_kind = match raw.transport_type.as_deref().map(str::trim) {
            Some("stdio") => "stdio",
            Some("http") => "http",
            Some(other) => {
                return Err(format!(
                    "unsupported mcp transport type `{other}` (expected `stdio` or `http`)"
                ));
            }
            None => match (
                raw.command.is_some(),
                raw.url.is_some(),
                has_stdio,
                has_http,
            ) {
                (true, true, _, _) => {
                    return Err("mcp server cannot specify both `command` and `url`".into());
                }
                (true, false, _, false) => "stdio",
                (false, true, false, _) => "http",
                (_, _, true, true) => {
                    return Err("mcp server mixes stdio and http fields".into());
                }
                _ => {
                    return Err("mcp server needs either `command` (stdio) or `url` (http)".into());
                }
            },
        };
        let transport = match transport_kind {
            "stdio" => {
                if has_http {
                    return Err("stdio mcp server must not specify `url` or `headers`".into());
                }
                let command = raw
                    .command
                    .ok_or_else(|| "stdio mcp server needs a `command`".to_string())?;
                McpTransport::Stdio {
                    command,
                    args: raw.args.unwrap_or_default(),
                    env: raw.env.unwrap_or_default(),
                }
            }
            _ => {
                if has_stdio {
                    return Err(
                        "http mcp server must not specify `command`, `args`, or `env`".into(),
                    );
                }
                let url = raw
                    .url
                    .ok_or_else(|| "http mcp server needs a `url`".to_string())?;
                McpTransport::Http {
                    url,
                    headers: raw.headers.unwrap_or_default(),
                }
            }
        };
        let tips = raw.tips.filter(|t| !t.trim().is_empty());
        let cfg = Self {
            enabled: raw.enabled,
            transport,
            subscribers: raw.subscribers,
            tips,
        };
        validate_entry("<server>", &cfg)?;
        Ok(cfg)
    }
}

impl<'de> Deserialize<'de> for McpServerConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawMcpServer::deserialize(deserializer)?;
        Self::try_from(raw).map_err(serde::de::Error::custom)
    }
}

pub(crate) fn validate_entry(name: &str, server: &McpServerConfig) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("mcp server needs a non-empty name".into());
    }
    match &server.transport {
        McpTransport::Stdio { command, .. } => {
            if command.trim().is_empty() {
                return Err(format!("mcp server `{name}` needs a command"));
            }
        }
        McpTransport::Http { url, .. } => {
            split_http_url(url).map_err(|err| format!("mcp server `{name}` invalid url: {err}"))?;
        }
    }
    if server.subscribers.iter().any(|s| s.trim().is_empty()) {
        return Err(format!(
            "mcp server `{name}` contains an empty subscriber entry"
        ));
    }
    Ok(())
}

pub(crate) fn validate(servers: &BTreeMap<String, McpServerConfig>) -> Result<(), String> {
    for (name, server) in servers {
        validate_entry(name, server)?;
    }
    Ok(())
}

#[derive(Serialize)]
struct GetSectionReq<'a> {
    op: &'a str,
    section: &'a str,
}

#[derive(Serialize)]
struct SetSectionReq<'a> {
    op: &'a str,
    section: &'a str,
    value: &'a BTreeMap<String, McpServerConfig>,
}

fn local_opts() -> RequestOptions {
    RequestOptions {
        node: RequestNode::Local,
        allow_draining: false,
        target: None,
        timeout_ms: None,
        trace_id: None,
    }
}

pub(crate) async fn load() -> Result<BTreeMap<String, McpServerConfig>, String> {
    let payload = serde_json::to_vec(&GetSectionReq {
        op: "get",
        section: SECTION,
    })
    .map_err(|err| err.to_string())?;
    let raw = bus::request(KERNEL_CONFIG_CHANNEL.to_string(), payload, local_opts()).await?;
    let servers: Option<BTreeMap<String, McpServerConfig>> =
        serde_json::from_slice(&raw).map_err(|err| format!("invalid mcp config: {err}"))?;
    let servers = servers.unwrap_or_default();
    validate(&servers)?;
    Ok(servers)
}

pub(crate) async fn save(servers: &BTreeMap<String, McpServerConfig>) -> Result<(), String> {
    validate(servers)?;
    let payload = serde_json::to_vec(&SetSectionReq {
        op: "set",
        section: SECTION,
        value: servers,
    })
    .map_err(|err| err.to_string())?;
    let _ = bus::request(KERNEL_CONFIG_CHANNEL.to_string(), payload, local_opts()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn roundtrip_stdio_and_http_omits_empty_optional_fields() {
        let stdio = McpServerConfig {
            enabled: true,
            transport: McpTransport::Stdio {
                command: "npx".into(),
                args: Vec::new(),
                env: BTreeMap::new(),
            },
            subscribers: Vec::new(),
            tips: None,
        };
        let stdio_json = serde_json::to_value(&stdio).expect("serialize stdio");
        assert_eq!(
            stdio_json,
            json!({ "enabled": true, "type": "stdio", "command": "npx" })
        );
        assert_eq!(
            serde_json::from_value::<McpServerConfig>(stdio_json).expect("deserialize stdio"),
            stdio
        );

        let mut headers = BTreeMap::new();
        headers.insert("Authorization".into(), "Bearer tok".into());
        let http = McpServerConfig {
            enabled: false,
            transport: McpTransport::Http {
                url: "https://example.com/mcp".into(),
                headers,
            },
            subscribers: vec!["agent-1".into()],
            tips: Some("reply concisely".into()),
        };
        let http_json = serde_json::to_value(&http).expect("serialize http");
        assert_eq!(
            http_json,
            json!({
                "enabled": false,
                "type": "http",
                "url": "https://example.com/mcp",
                "headers": { "Authorization": "Bearer tok" },
                "subscribers": ["agent-1"],
                "tips": "reply concisely"
            })
        );
        assert_eq!(
            serde_json::from_value::<McpServerConfig>(http_json).expect("deserialize http"),
            http
        );
    }

    #[test]
    fn infers_transport_type_when_omitted_and_rejects_ambiguous_or_invalid_configs() {
        let inferred_stdio: McpServerConfig = serde_json::from_value(json!({
            "command": "node",
            "args": ["bridge.js"]
        }))
        .expect("inferred stdio");
        assert_eq!(inferred_stdio.transport.kind(), "stdio");
        assert!(inferred_stdio.enabled);

        let inferred_http: McpServerConfig = serde_json::from_value(json!({
            "url": "http://127.0.0.1:8080/mcp"
        }))
        .expect("inferred http");
        assert_eq!(inferred_http.transport.kind(), "http");

        for bad in [
            json!({ "type": "grpc", "url": "https://example.com/mcp" }),
            json!({ "command": "node", "url": "https://example.com/mcp" }),
            json!({ "type": "stdio", "command": "node", "headers": { "x": "1" } }),
            json!({ "type": "http", "url": "https://example.com", "args": [] }),
            json!({ "type": "stdio", "command": "   " }),
            json!({ "type": "http", "url": "ftp://example.com/mcp" }),
            json!({ "command": "node", "subscribers": [""] }),
            json!({}),
        ] {
            assert!(
                serde_json::from_value::<McpServerConfig>(bad.clone()).is_err(),
                "expected error for {bad}"
            );
        }
    }
}
