//! Canonical HTTP(S) daemon URL normalization, loopback checks, and ephemeral port allocation.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};

use url::Url;

use crate::foundation::DEFAULT_PORT;

pub fn local_locator(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

pub fn socket_addr_to_locator(addr: SocketAddr) -> String {
    format!("http://{addr}")
}

/// Converts a bound `SocketAddr` into a client-dialable HTTP URL, turning
/// wildcard addresses (`0.0.0.0` / `::`) into loopback.
pub fn connectable_http_url(addr: SocketAddr) -> String {
    let ip = match addr.ip() {
        IpAddr::V4(v4) if v4.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(v6) if v6.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        other => other,
    };
    format!("http://{}", SocketAddr::new(ip, addr.port()))
}

/// Normalizes a user-supplied daemon address into a canonical `http://` or
/// `https://` base URL without a trailing slash.
///
/// Bare hosts/IPs without a scheme default to `http://<host>:17433` when no
/// port is specified. Explicit `http://` and `https://` URLs preserve their
/// scheme and standard default port when omitted.
pub fn normalize_locator(typed: &str) -> Result<String, String> {
    let trimmed = typed.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("The daemon URL is empty.".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    for legacy in ["tcp/", "tls/", "quic/", "ws/", "wss/", "unixsock-stream/"] {
        if lower.starts_with(legacy) {
            return Err(format!(
                "legacy locator `{trimmed}` is not supported; use http:// or https:// (for example http://127.0.0.1:{DEFAULT_PORT} or https://ride.example.com)"
            ));
        }
    }
    let candidate = if lower.starts_with("http://") || lower.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.contains("://") {
        return Err(format!(
            "unsupported daemon URL scheme in `{trimmed}`; use http:// or https://"
        ));
    } else if trimmed.contains('/') {
        return Err(format!(
            "invalid daemon URL `{trimmed}`; include http:// or https:// when specifying a path"
        ));
    } else {
        format!("http://{}", ensure_default_port(trimmed))
    };

    let parsed =
        Url::parse(&candidate).map_err(|err| format!("invalid daemon URL `{trimmed}`: {err}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "unsupported daemon URL scheme in `{trimmed}`; use http:// or https://"
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!("daemon URL `{trimmed}` must not embed credentials"));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(format!(
            "daemon URL `{trimmed}` must not contain a query string or fragment"
        ));
    }
    if parsed.host_str().filter(|h| !h.is_empty()).is_none() {
        return Err(format!("daemon URL `{trimmed}` is missing a host"));
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

/// Derives the daemon's `/zenoh` WebSocket URL (`ws://.../zenoh` or `wss://.../zenoh`)
/// from a normalized HTTP(S) base URL.
pub fn zenoh_ws_url(base_http_url: &str) -> Result<String, String> {
    let normalized = normalize_locator(base_http_url)?;
    let ws = if let Some(rest) = normalized.strip_prefix("https://") {
        format!("wss://{rest}/zenoh")
    } else if let Some(rest) = normalized.strip_prefix("http://") {
        format!("ws://{rest}/zenoh")
    } else {
        return Err(format!("invalid daemon HTTP URL `{base_http_url}`"));
    };
    Ok(ws)
}

pub fn locator_is_loopback(locator: &str) -> bool {
    let Ok(normalized) = normalize_locator(locator) else {
        return false;
    };
    let Ok(parsed) = Url::parse(&normalized) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1" | "[::1]"
    )
}

/// Allocates a free local port when `requested.port() == 0`.
pub fn allocate_bind_addr(requested: SocketAddr) -> std::io::Result<SocketAddr> {
    if requested.port() != 0 {
        return Ok(requested);
    }
    let listener = TcpListener::bind(requested)?;
    listener.local_addr()
}

fn ensure_default_port(authority: &str) -> String {
    if has_port(authority) {
        authority.to_string()
    } else if authority.contains(':') && !authority.starts_with('[') {
        format!("[{authority}]:{DEFAULT_PORT}")
    } else {
        format!("{authority}:{DEFAULT_PORT}")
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

pub fn local_url(port: u16) -> String {
    local_locator(port)
}

pub fn daemon_url(typed: &str) -> Result<String, String> {
    normalize_locator(typed)
}

pub fn is_loopback(typed: &str) -> bool {
    locator_is_loopback(typed)
}
