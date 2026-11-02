//! The card `/mcp` leaves at the end of the chat: the workspace's MCP
//! servers, as the daemon's config names them.

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_runtime::config::{McpConfig, McpTransport};

use crate::theme::{BG, MUTED_FG, SLASH_MUTED, TEXT_FG};

/// One MCP server as the card lists it: what the config calls it, whether
/// the workspace connects to it, and where that connection goes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct McpServerCard {
    pub name: String,
    pub enabled: bool,
    /// `stdio <command> [args…]` or `http <url>`.
    pub transport: String,
}

/// The MCP servers `/mcp` lists.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct McpCard {
    pub servers: Vec<McpServerCard>,
}

impl McpCard {
    pub fn of(mcp: &McpConfig) -> Self {
        let servers = mcp
            .servers
            .iter()
            .map(|(name, server)| McpServerCard {
                name: name.clone(),
                enabled: server.enabled,
                transport: match &server.transport {
                    McpTransport::Stdio { command, args, .. } => {
                        let line = std::iter::once(command.as_str())
                            .chain(args.iter().map(String::as_str))
                            .collect::<Vec<_>>()
                            .join(" ");
                        format!("stdio {line}")
                    }
                    McpTransport::Http { url, .. } => format!("http {url}"),
                },
            })
            .collect();
        Self { servers }
    }
}

pub fn lines(data: &McpCard) -> Vec<Line<'static>> {
    let muted = Style::new().fg(SLASH_MUTED).bg(BG);
    let dim = Style::new().fg(MUTED_FG).bg(BG);
    let body = Style::new().fg(TEXT_FG).bg(BG);

    let mut out = vec![Line::from(Span::styled("※ MCP servers:", muted))];
    if data.servers.is_empty() {
        out.push(Line::from(Span::styled(
            "  none — add mcp.servers to the workspace's config.json",
            dim,
        )));
        return out;
    }

    let name_w = data
        .servers
        .iter()
        .map(|server| server.name.chars().count())
        .max()
        .unwrap_or(0);
    for server in &data.servers {
        let state = if server.enabled { "on" } else { "off" };
        out.push(Line::from(vec![
            Span::styled(
                format!("  {:<name_w$}  ", server.name, name_w = name_w),
                body,
            ),
            Span::styled(format!("{state:>3}  "), dim),
            Span::styled(server.transport.clone(), body),
        ]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_runtime::config::McpServer;

    fn config() -> McpConfig {
        let json = r#"{
            "servers": {
                "fs": { "transport": "stdio", "command": "npx", "args": ["-y", "@mcp/fs"] },
                "remote": { "transport": "http", "url": "https://example.com/mcp", "enabled": false }
            }
        }"#;
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn a_server_is_listed_with_its_state_and_transport() {
        let card = McpCard::of(&config());
        let fs = card.servers.iter().find(|s| s.name == "fs").unwrap();
        assert!(fs.enabled);
        assert_eq!(fs.transport, "stdio npx -y @mcp/fs");
        let remote = card.servers.iter().find(|s| s.name == "remote").unwrap();
        assert!(!remote.enabled);
        assert_eq!(remote.transport, "http https://example.com/mcp");

        let text: Vec<String> = lines(&card)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert_eq!(text[0], "※ MCP servers:");
        assert!(text[1].contains("fs"), "{text:?}");
        assert!(
            text[2].contains("remote  off  http https://example.com/mcp"),
            "{text:?}"
        );
    }

    #[test]
    fn no_servers_is_said_friendly() {
        let empty = McpCard::of(&McpConfig::default());
        assert!(empty.servers.is_empty());
        let text: String = lines(&empty)
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect();
        assert!(text.contains("none"), "{text:?}");
    }

    #[test]
    fn every_configured_server_is_listed() {
        let mut mcp = McpConfig::default();
        mcp.servers.insert(
            "one".into(),
            McpServer {
                enabled: true,
                transport: McpTransport::Stdio {
                    command: "run".into(),
                    args: vec![],
                    env: Default::default(),
                },
            },
        );
        assert_eq!(McpCard::of(&mcp).servers.len(), 1);
    }
}
