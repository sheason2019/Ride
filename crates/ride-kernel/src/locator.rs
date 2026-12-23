//! Zenoh locator normalization, loopback checks, and ephemeral port allocation.

use std::net::{SocketAddr, TcpListener};

use crate::foundation::DEFAULT_PORT;

const NETWORK_PREFIXES: &[&str] = &["tcp/", "tls/", "quic/", "ws/"];
const UNIX_PREFIX: &str = "unixsock-stream/";

pub fn local_locator(port: u16) -> String {
    format!("tcp/127.0.0.1:{port}")
}

pub fn socket_addr_to_locator(addr: SocketAddr) -> String {
    format!("tcp/{addr}")
}

pub fn normalize_locator(typed: &str) -> Result<String, String> {
    let trimmed = typed.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("The locator is empty.".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Err(
            "http:// and https:// URLs are not supported; use a Zenoh locator such as tcp/host:17433, tls/host:17433, or ws/host:17434"
                .into(),
        );
    }
    let candidate = if let Some(rest) = trimmed.strip_prefix(UNIX_PREFIX) {
        if rest.is_empty() {
            return Err("unixsock-stream/ locator is missing a socket path".into());
        }
        trimmed.to_string()
    } else if let Some((prefix, rest)) = split_prefix(trimmed, NETWORK_PREFIXES) {
        format!("{prefix}{}", ensure_port(rest))
    } else if trimmed.contains("://") || trimmed.contains('/') {
        return Err(format!(
            "unsupported locator scheme in `{trimmed}`; use tcp/, tls/, quic/, ws/, or unixsock-stream/"
        ));
    } else {
        format!("tcp/{}", ensure_port(trimmed))
    };
    candidate
        .parse::<zenoh::config::EndPoint>()
        .map_err(|err| format!("invalid Zenoh locator `{trimmed}`: {err}"))?;
    Ok(candidate)
}

/// Validates a daemon listen locator (`tcp/`, `ws/`, or `unixsock-stream/`).
/// TLS/QUIC are terminated by an external gateway rather than the daemon.
pub fn normalize_listen_locator(typed: &str) -> Result<String, String> {
    let loc = normalize_locator(typed)?;
    if loc.starts_with("tls/") || loc.starts_with("quic/") {
        return Err(format!(
            "daemon listen locator `{loc}` does not terminate TLS/QUIC; use tcp/, ws/, or unixsock-stream/ behind a TLS gateway"
        ));
    }
    Ok(loc)
}

/// Resolves an ephemeral `:0` port in a normalized listen locator into a free
/// port and returns `(resolved_locator, bound_port)`.
pub fn resolve_listen_locator(locator: &str) -> Result<(String, Option<u16>), String> {
    let Some((prefix, rest)) = split_prefix(locator, &["tcp/", "ws/"]) else {
        return Ok((locator.to_string(), None));
    };
    let split_at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, suffix) = rest.split_at(split_at);
    let Ok(addr) = authority.parse::<SocketAddr>() else {
        return Ok((
            locator.to_string(),
            authority.rsplit_once(':').and_then(|(_, p)| p.parse().ok()),
        ));
    };
    if addr.port() != 0 {
        return Ok((locator.to_string(), Some(addr.port())));
    }
    let bound = allocate_bind_addr(addr).map_err(|err| format!("bind {addr}: {err}"))?;
    Ok((format!("{prefix}{bound}{suffix}"), Some(bound.port())))
}

pub fn locator_is_loopback(locator: &str) -> bool {
    let trimmed = locator.trim();
    if trimmed.starts_with(UNIX_PREFIX) {
        return true;
    }
    let Some((_, rest)) = split_prefix(trimmed, NETWORK_PREFIXES) else {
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

fn split_prefix<'a>(raw: &'a str, prefixes: &[&'static str]) -> Option<(&'static str, &'a str)> {
    prefixes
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
