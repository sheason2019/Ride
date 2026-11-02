//! The MCP driver: connects to one Model Context Protocol server, lists its
//! tools, and reports when the connection dies. The supervisor in `mod.rs`
//! owns when it starts, restarts and stops; this module only does one attempt.

use crate::config::{McpServer, McpTransport};
use crate::tools::{Tool, ToolEvent};
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream, StreamExt};
use http::{HeaderName, HeaderValue};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig,
    ContentBlock as McpBlock, Implementation, ProtocolVersion,
};
use rmcp::service::{ClientLifecycleMode, ClientServiceExt, Peer, RoleClient, RunningService};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use schemars::schema::Schema;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::error::Error;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::sleep;

use ride_ai::{ContentBlock, ImageSource};

type McpResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

/// The longest tool name the model APIs accept.
const MAX_NAME: usize = 64;

/// How often a connected session is checked for having died.
const LIVENESS: Duration = Duration::from_secs(1);

/// One discovered MCP tool, as a tool an agent can be offered.
#[derive(Clone)]
pub(crate) struct McpTool {
    pub(super) spec: Arc<McpToolSpec>,
}

pub(super) struct McpToolSpec {
    spec: ride_ai::Tool,
    tool: String,
    session: Arc<McpSession>,
}

struct McpSession {
    peer: Peer<RoleClient>,
    /// Dropped only with the last tool that may call it; the process and the
    /// connection close with it.
    _service: RunningService<RoleClient, ClientConfig>,
}

impl McpSession {
    fn is_closed(&self) -> bool {
        self._service.is_closed()
    }
}

impl Tool for McpTool {
    fn spec(&self) -> ride_ai::Tool {
        self.spec.spec.clone()
    }

    fn call(&self, input: Value) -> BoxStream<'_, ToolEvent> {
        let spec = self.spec.clone();
        stream::once(async move { ToolEvent::Done(spec.call(input).await) }).boxed()
    }
}

impl McpToolSpec {
    async fn call(&self, input: Value) -> ride_agent::Answer {
        let arguments = match input {
            Value::Object(arguments) => Some(arguments),
            Value::Null => None,
            other => {
                return Err(
                    format!("MCP tool `{}` takes a JSON object, not {other}", self.tool).into(),
                );
            }
        };
        let mut params = CallToolRequestParams::new(self.tool.clone());
        params.arguments = arguments;
        match self.session.peer.call_tool(params).await {
            Ok(result) => mcp_answer(result),
            Err(error) => Err(format!("MCP tool `{}`: {error}", self.tool).into()),
        }
    }
}

/// One connection attempt. The caller wraps it in a timeout; a failure here is
/// retried by the supervisor.
pub(super) async fn start(
    root: &Path,
    server_name: &str,
    server: &McpServer,
) -> Result<(Vec<Arc<McpToolSpec>>, BoxFuture<'static, ()>), String> {
    let (running, tools) = connect(root, server).await.map_err(|e| e.to_string())?;
    let session = Arc::new(McpSession {
        peer: running.peer().clone(),
        _service: running,
    });
    let mut used = HashSet::new();
    let mut specs = Vec::new();
    for tool in tools {
        let Some(input_schema) = schema_of(&tool.input_schema) else {
            eprintln!(
                "connector `{server_name}`: tool `{}` has a schema the model cannot take",
                tool.name
            );
            continue;
        };
        let name = advertised_name(server_name, &tool.name, &mut used);
        let description = tool
            .description
            .map(|description| format!("[MCP {server_name}] {description}"))
            .unwrap_or_else(|| format!("{} (MCP server `{server_name}`)", tool.name));
        specs.push(Arc::new(McpToolSpec {
            spec: ride_ai::Tool {
                name: name.into(),
                description: description.into(),
                input_schema,
            },
            tool: tool.name.to_string(),
            session: session.clone(),
        }));
    }
    let closed = {
        let session: Arc<McpSession> = session.clone();
        Box::pin(async move {
            while !session.is_closed() {
                sleep(LIVENESS).await;
            }
        }) as BoxFuture<'static, ()>
    };
    Ok((specs, closed))
}

async fn connect(
    root: &Path,
    server: &McpServer,
) -> McpResult<(
    RunningService<RoleClient, ClientConfig>,
    Vec<rmcp::model::Tool>,
)> {
    install_crypto_provider();
    let client = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("Ride", env!("CARGO_PKG_VERSION")),
    );
    // Probe the stateless 2026-07-28 revision first, then the initialize
    // handshake most deployed servers still speak.
    let lifecycle = ClientLifecycleMode::Auto {
        preferred_versions: vec![ProtocolVersion::V_2026_07_28],
        legacy_version: Some(ProtocolVersion::V_2025_11_25),
    };
    let running: RunningService<RoleClient, ClientConfig> = match &server.transport {
        McpTransport::Stdio { command, args, env } => {
            let mut child = child_command(command, args);
            child.envs(env).current_dir(root);
            let transport = TokioChildProcess::new(child)?;
            client.serve_with_lifecycle(transport, lifecycle).await?
        }
        McpTransport::Http { url, headers } => {
            let mut config = StreamableHttpClientTransportConfig::with_uri(url.clone());
            config.custom_headers = parse_headers(headers)?;
            let transport = StreamableHttpClientTransport::from_config(config);
            client.serve_with_lifecycle(transport, lifecycle).await?
        }
    };
    let tools = running.peer().list_all_tools().await?;
    Ok((running, tools))
}

/// The crypto provider the process speaks TLS with. rmcp's HTTP transport
/// builds its client without one and panics when it finds none, so ring is
/// installed before the first connection; a provider that is already there is
/// left as it is.
fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// How a stdio server's command is started. On Windows most MCP servers are
/// started through `npx`, which is a `.cmd` shim CreateProcess cannot run
/// directly; the shell resolves it, and the server gets no console window.
fn child_command(command: &str, args: &[String]) -> tokio::process::Command {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let explicit_exe = std::path::Path::new(command)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
        let mut child = if explicit_exe {
            let mut child = tokio::process::Command::new(command);
            child.args(args);
            child
        } else {
            let mut child = tokio::process::Command::new("cmd");
            child.args(["/C", command]).args(args);
            child
        };
        child.creation_flags(CREATE_NO_WINDOW);
        child
    }
    #[cfg(not(windows))]
    {
        let mut child = tokio::process::Command::new(command);
        child.args(args);
        child
    }
}

fn parse_headers(
    headers: &BTreeMap<String, String>,
) -> McpResult<HashMap<HeaderName, HeaderValue>> {
    let mut parsed = HashMap::new();
    for (name, value) in headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|error| format!("header `{name}`: {error}"))?;
        let value =
            HeaderValue::from_str(value).map_err(|error| format!("header `{name}`: {error}"))?;
        parsed.insert(name, value);
    }
    Ok(parsed)
}

fn schema_of(schema: &Arc<Map<String, Value>>) -> Option<Schema> {
    serde_json::from_value(Value::Object(schema.as_ref().clone())).ok()
}

/// The name the model sees: provider-safe, prefixed with the server, and
/// unique among its own tools.
fn advertised_name(server: &str, tool: &str, used: &mut HashSet<String>) -> String {
    let base = format!("mcp_{}_{}", safe(server), safe(tool));
    let mut name = clipped(&base, &base);
    if used.contains(&name) {
        let salt = format!("{server}/{tool}");
        name = clipped(&format!("{base}_{}", fnv(&salt)), &salt);
    }
    while used.contains(&name) {
        name = clipped(&format!("{name}_1"), &name);
    }
    used.insert(name.clone());
    name
}

fn safe(part: &str) -> String {
    let cleaned: String = part
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "tool".to_string()
    } else {
        cleaned
    }
}

fn clipped(name: &str, salt: &str) -> String {
    if name.len() <= MAX_NAME {
        return name.to_string();
    }
    let suffix = format!("{:08x}", fnv(salt));
    let keep = MAX_NAME - suffix.len() - 1;
    let mut head = name.to_string();
    head.truncate(keep);
    format!("{head}_{suffix}")
}

fn fnv(value: &str) -> u32 {
    let mut hash = 0x811c_9dc5u32;
    for byte in value.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// An MCP result as the broad content blocks Ride's models understand.
fn mcp_answer(result: CallToolResult) -> ride_agent::Answer {
    let failed = result.is_error.unwrap_or(false);
    let mut blocks = Vec::new();
    for content in result.content {
        match content {
            McpBlock::Text(text) => blocks.push(ContentBlock::Text { text: text.text }),
            McpBlock::Image(image) if image.mime_type.starts_with("image/") => {
                blocks.push(ContentBlock::Image {
                    source: ImageSource::Base64 {
                        media_type: image.mime_type,
                        data: image.data,
                    },
                });
            }
            McpBlock::Image(image) => blocks.push(ContentBlock::Text {
                text: format!(
                    "[image {} omitted: {} bytes]",
                    image.mime_type,
                    image.data.len()
                ),
            }),
            McpBlock::Audio(audio) => blocks.push(ContentBlock::Text {
                text: format!(
                    "[audio {} omitted: {} bytes]",
                    audio.mime_type,
                    audio.data.len()
                ),
            }),
            McpBlock::Resource(resource) => blocks.push(ContentBlock::Text {
                text: resource.get_text(),
            }),
            McpBlock::ResourceLink(resource) => blocks.push(ContentBlock::Text {
                text: format!("{} ({})", resource.name, resource.uri),
            }),
            _ => {}
        }
    }
    if blocks.is_empty()
        && let Some(structured) = result.structured_content
    {
        blocks.push(ContentBlock::Text {
            text: serde_json::to_string_pretty(&structured).unwrap_or_default(),
        });
    }
    if failed {
        let text = blocks
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        return Err(if text.is_empty() {
            "the MCP tool failed without a message".into()
        } else {
            text.into()
        });
    }
    Ok(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advertised_names_are_safe_and_unique() {
        let mut used = HashSet::new();
        let long = "a".repeat(100);
        let first = advertised_name("my server/with spaces", &long, &mut used);
        let second = advertised_name("my server/with spaces", &long, &mut used);

        assert!(first.starts_with("mcp_my_server_with_spaces_aaaa"));
        assert!(first.len() <= MAX_NAME);
        assert!(
            first
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        );
        assert_ne!(first, second);
        assert!(used.contains(&first) && used.contains(&second));
    }

    #[test]
    fn an_empty_name_still_has_a_tool_part() {
        let mut used = HashSet::new();
        assert_eq!(advertised_name("s", "", &mut used), "mcp_s_tool");
    }

    #[test]
    fn the_process_speaks_tls_with_a_provider() {
        install_crypto_provider();
        let provider =
            rustls::crypto::CryptoProvider::get_default().expect("a provider is installed");
        assert!(!provider.cipher_suites.is_empty());
    }

    #[test]
    fn mcp_content_becomes_ride_content() {
        let mut result = CallToolResult::default();
        result.content = vec![
            McpBlock::text("hello"),
            McpBlock::image("AAAA", "image/png"),
            McpBlock::image("BBBB", "application/octet-stream"),
        ];
        let answer = mcp_answer(result).unwrap();
        assert_eq!(answer.len(), 3);
        assert!(matches!(&answer[0], ContentBlock::Text { text } if text == "hello"));
        assert!(matches!(
            &answer[1],
            ContentBlock::Image { source: ImageSource::Base64 { media_type, data } }
                if media_type == "image/png" && data == "AAAA"
        ));
        assert!(
            matches!(&answer[2], ContentBlock::Text { text } if text.contains("application/octet-stream"))
        );
    }

    #[test]
    fn an_error_result_is_an_error_the_tool_returns() {
        let mut result = CallToolResult::default();
        result.content = vec![McpBlock::text("the server said no")];
        result.is_error = Some(true);
        let error = mcp_answer(result).unwrap_err();
        assert!(error.to_string().contains("the server said no"));
    }
}
