//! Zenoh locator normalization, loopback checks, and ephemeral port allocation.

use std::net::{SocketAddr, TcpListener};

use crate::foundation::DEFAULT_PORT;

const NETWORK_PREFIXES: &[&str] = &["tcp/", "tls/", "quic/", "ws/"];
const UNIX_PREFIX: &str = "unixsock-stream/";

pub fn local_locator(port: u16) -> String {
    format!("tls/127.0.0.1:{port}")
}

pub fn socket_addr_to_locator(addr: SocketAddr) -> String {
    match addr {
        SocketAddr::V4(v4) => format!("tls/{}:{}", v4.ip(), v4.port()),
        SocketAddr::V6(v6) => format!("tls/[{}]:{}", v6.ip(), v6.port()),
    }
}

pub fn normalize_locator(typed: &str) -> Result<String, String> {
    let trimmed = typed.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("The locator is empty.".into());
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return Err(
            "http:// and https:// URLs are not supported; use a Zenoh locator such as tls/host:17433"
                .into(),
        );
    }
    let candidate = if let Some(rest) = trimmed.strip_prefix(UNIX_PREFIX) {
        if rest.is_empty() {
            return Err("unixsock-stream/ locator is missing a socket path".into());
        }
        trimmed.to_string()
    } else if let Some(rest) = trimmed.strip_prefix("tcp/") {
        format!("tls/{}", ensure_port(rest))
    } else if let Some((prefix, rest)) = split_network_prefix(trimmed) {
        format!("{prefix}{}", ensure_port(rest))
    } else if trimmed.contains("://") {
        return Err(format!(
            "unsupported locator scheme in `{trimmed}`; use tls/, quic/, ws/, or unixsock-stream/"
        ));
    } else {
        format!("tls/{}", ensure_port(trimmed))
    };
    candidate
        .parse::<zenoh::config::EndPoint>()
        .map_err(|err| format!("invalid Zenoh locator `{trimmed}`: {err}"))?;
    Ok(candidate)
}

pub fn locator_is_loopback(locator: &str) -> bool {
    let trimmed = locator.trim();
    if trimmed.starts_with(UNIX_PREFIX) {
        return true;
    }
    let Some((_, rest)) = split_network_prefix(trimmed) else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = extract_host(authority);
    matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1")
}

/// Resolves port `0` into an explicit free TCP port before calling `zenoh::open`
/// because `Session::info().locators()` calls `get_locators_noloopback()`,
/// which omits `127.0.0.1` listeners.
pub fn allocate_bind_addr(requested: SocketAddr) -> std::io::Result<SocketAddr> {
    if requested.port() != 0 {
        return Ok(requested);
    }
    let listener = TcpListener::bind(requested)?;
    listener.local_addr()
}

fn split_network_prefix(raw: &str) -> Option<(&'static str, &str)> {
    NETWORK_PREFIXES
        .iter()
        .find_map(|&prefix| raw.strip_prefix(prefix).map(|rest| (prefix, rest)))
}

fn ensure_port(rest: &str) -> String {
    let split_at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, suffix) = rest.split_at(split_at);
    if has_port(authority) {
        rest.to_string()
    } else if authority.contains(':') && !authority.starts_with('[') {
        format!("[{authority}]:{DEFAULT_PORT}{suffix}")
    } else {
        format!("{authority}:{DEFAULT_PORT}{suffix}")
    }
}

fn has_port(authority: &str) -> bool {
    if let Some(after_bracket) = authority.strip_prefix('[') {
        return after_bracket
            .split_once("]:")
            .is_some_and(|(_, port)| !port.is_empty());
    }
    authority
        .rsplit_once(':')
        .is_some_and(|(host, port)| !host.is_empty() && !host.contains(':') && !port.is_empty())
}

fn extract_host(authority: &str) -> &str {
    if let Some(end) = authority.find(']') {
        return &authority[..=end];
    }
    authority
        .rsplit_once(':')
        .map_or(authority, |(host, _)| host)
}

pub fn local_url(port: u16) -> String {
    local_locator(port)
}

pub fn daemon_url(typed: &str) -> Result<String, String> {
    normalize_locator(typed)
}

pub fn is_loopback(typed: &str) -> bool {
    normalize_locator(typed).map_or_else(
        |_| locator_is_loopback(typed),
        |loc| locator_is_loopback(&loc),
    )
}
