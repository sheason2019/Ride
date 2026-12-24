//! Canonical HTTP(S) central URL normalization, loopback checks, and ephemeral port allocation.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};

use url::Url;

use crate::foundation::DEFAULT_PORT;

pub fn local_locator(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

pub fn socket_addr_to_locator(addr: SocketAddr) -> String {
    format!("http://{addr}")
}

/// Converts a bound `SocketAddr` into a peer-dialable HTTP URL, turning
/// wildcard addresses (`0.0.0.0` / `::`) into loopback.
pub fn connectable_http_url(addr: SocketAddr) -> String {
    let ip = match addr.ip() {
        IpAddr::V4(v4) if v4.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(v6) if v6.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        other => other,
    };
    format!("http://{}", SocketAddr::new(ip, addr.port()))
}

/// Normalizes a user-supplied central address into a canonical `http://` or
/// `https://` base URL without a trailing slash.
///
/// Bare hosts/IPs without a scheme default to `http://<host>:17433` when no
/// port is specified. Explicit `http://` and `https://` URLs preserve their
/// scheme and standard default port when omitted.
pub fn normalize_locator(typed: &str) -> Result<String, String> {
    let trimmed = typed.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("The central URL is empty.".into());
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
            "unsupported central URL scheme in `{trimmed}`; use http:// or https://"
        ));
    } else if trimmed.contains('/') {
        return Err(format!(
            "invalid central URL `{trimmed}`; include http:// or https:// when specifying a path"
        ));
    } else {
        format!("http://{}", ensure_default_port(trimmed))
    };

    let parsed =
        Url::parse(&candidate).map_err(|err| format!("invalid central URL `{trimmed}`: {err}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "unsupported central URL scheme in `{trimmed}`; use http:// or https://"
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!(
            "central URL `{trimmed}` must not embed credentials"
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(format!(
            "central URL `{trimmed}` must not contain a query string or fragment"
        ));
    }
    if parsed.host_str().filter(|h| !h.is_empty()).is_none() {
        return Err(format!("central URL `{trimmed}` is missing a host"));
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

/// Derives the central's `/zenoh` WebSocket URL (`ws://.../zenoh` or `wss://.../zenoh`)
/// from a normalized HTTP(S) base URL.
pub fn zenoh_ws_url(base_http_url: &str) -> Result<String, String> {
    let normalized = normalize_locator(base_http_url)?;
    let ws = if let Some(rest) = normalized.strip_prefix("https://") {
        format!("wss://{rest}/zenoh")
    } else if let Some(rest) = normalized.strip_prefix("http://") {
        format!("ws://{rest}/zenoh")
    } else {
        return Err(format!("invalid central HTTP URL `{base_http_url}`"));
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

/// Default stateless wildcard-IP DNS suffix used when turning raw remote IP
/// central URLs into per-module subdomain origins (`<storage_key>.<ip>.sslip.io`).
/// Chosen over `nip.io` for better Mainland China network reachability.
pub const DEFAULT_IP_DNS_DOMAIN: &str = "sslip.io";

/// Whether `label` is a valid single RFC 1123 lowercase DNS label (`[a-z0-9-]`,
/// 1..=63 bytes, not starting or ending with `-`).
pub fn is_valid_dns_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Derives the isolated per-module HTTP(S) origin URL for `storage_key` from
/// the central's base URL:
/// - Loopback (`127.0.0.1` / `localhost` / `[::1]`) -> `http://<storage_key>.localhost[:port]`
/// - IPv4 (`192.168.1.10`) -> `<scheme>://<storage_key>.192-168-1-10.sslip.io[:port]`
/// - IPv6 (`2001:db8::1`) -> `<scheme>://<storage_key>.2001-db8-0-0-0-0-0-1.sslip.io[:port]`
/// - Domain (`ride.example.com`) -> `<scheme>://<storage_key>.ride.example.com[:port]`
pub fn module_origin_url(central_url: &str, storage_key: &str) -> Option<String> {
    if !is_valid_dns_label(storage_key) {
        return None;
    }
    let ip_suffix = DEFAULT_IP_DNS_DOMAIN;
    let normalized = normalize_locator(central_url).ok()?;
    let parsed = Url::parse(&normalized).ok()?;
    let scheme = parsed.scheme();
    let host = parsed.host_str()?.trim_matches(['[', ']']);
    let host_lower = host.to_ascii_lowercase();
    let parent = if matches!(host_lower.as_str(), "127.0.0.1" | "localhost" | "::1") {
        "localhost".to_string()
    } else if let Ok(ip) = host_lower.parse::<IpAddr>() {
        match ip {
            IpAddr::V4(v4) => {
                let [a, b, c, d] = v4.octets();
                format!("{a}-{b}-{c}-{d}.{ip_suffix}")
            }
            IpAddr::V6(v6) => {
                let segs = v6
                    .segments()
                    .iter()
                    .map(|s| format!("{s:x}"))
                    .collect::<Vec<_>>()
                    .join("-");
                format!("{segs}.{ip_suffix}")
            }
        }
    } else {
        host_lower
    };
    let port_part = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    Some(format!("{scheme}://{storage_key}.{parent}{port_part}"))
}

/// Extracts the target module `storage_key` from an HTTP `Host` header when the
/// request targets a per-module subdomain:
/// - `Ok(Some(storage_key))`: request targets a module origin subdomain
/// - `Ok(None)`: request targets the kernel apex (`localhost`, raw IP, apex domain)
/// - `Err(reason)`: malformed `Host` header (caller must fail closed with `400 Bad Request`)
pub fn extract_module_subdomain(host_header: &str) -> Result<Option<String>, &'static str> {
    let host = strip_host_port(host_header)
        .ok_or("malformed Host header")?
        .to_ascii_lowercase();
    if host.is_empty() {
        return Err("empty Host header");
    }
    if host.parse::<IpAddr>().is_ok() {
        return Ok(None);
    }
    // Strip at most one RFC 1034/9110 trailing FQDN root dot so `<sk>.localhost.`
    // routes to the module origin instead of falling through to the kernel apex.
    let dns = host.strip_suffix('.').unwrap_or(&host);
    if !is_valid_hostname(dns) {
        return Err("invalid hostname in Host header");
    }
    if dns == "localhost" {
        return Ok(None);
    }
    let Some((first, rest)) = dns.split_once('.') else {
        return Ok(None);
    };
    if rest == "localhost" {
        return Ok(Some(first.to_string()));
    }
    if rest.ends_with(".localhost") {
        return Err("nested localhost subdomain is not supported");
    }
    if is_storage_key_label(first) || is_ip_wildcard_parent(rest) {
        Ok(Some(first.to_string()))
    } else {
        Ok(None)
    }
}

fn strip_host_port(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return None;
    }
    if let Some(after_open) = trimmed.strip_prefix('[') {
        let (addr, rest) = after_open.split_once(']')?;
        if !rest.is_empty() {
            let port = rest.strip_prefix(':')?;
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
        }
        return addr.parse::<Ipv6Addr>().is_ok().then_some(addr);
    }
    match trimmed.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => {
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some(host)
        }
        Some(_) => None,
        None => Some(trimmed),
    }
}

fn is_valid_hostname(host: &str) -> bool {
    !host.is_empty() && host.split('.').all(is_valid_dns_label)
}

fn is_storage_key_label(label: &str) -> bool {
    let Some((prefix, digest)) = label.rsplit_once("--") else {
        return false;
    };
    !prefix.is_empty()
        && digest.len() == 12
        && digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_ip_wildcard_parent(parent: &str) -> bool {
    let Some(encoded_ip) = parent
        .strip_suffix(".sslip.io")
        .or_else(|| parent.strip_suffix(".nip.io"))
    else {
        return false;
    };
    if encoded_ip.is_empty() {
        return false;
    }
    // Dashed IPv4 (`192-168-1-10`), dotted IPv4 (`192.168.1.10`), or dashed IPv6.
    encoded_ip.parse::<Ipv4Addr>().is_ok()
        || encoded_ip.replace('-', ".").parse::<Ipv4Addr>().is_ok()
        || encoded_ip.replace('-', ":").parse::<Ipv6Addr>().is_ok()
}

pub fn local_url(port: u16) -> String {
    local_locator(port)
}

pub fn central_url(typed: &str) -> Result<String, String> {
    normalize_locator(typed)
}

pub fn is_loopback(typed: &str) -> bool {
    locator_is_loopback(typed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_origin_url_maps_loopback_ip_and_custom_domain() {
        let sk = "ride-std-chat--0123456789ab";
        assert_eq!(
            module_origin_url("http://127.0.0.1:17433", sk).as_deref(),
            Some("http://ride-std-chat--0123456789ab.localhost:17433")
        );
        assert_eq!(
            module_origin_url("http://localhost:17433", sk).as_deref(),
            Some("http://ride-std-chat--0123456789ab.localhost:17433")
        );
        assert_eq!(
            module_origin_url("http://[::1]:17433", sk).as_deref(),
            Some("http://ride-std-chat--0123456789ab.localhost:17433")
        );
        assert_eq!(
            module_origin_url("http://192.168.1.10:17433", sk).as_deref(),
            Some("http://ride-std-chat--0123456789ab.192-168-1-10.sslip.io:17433")
        );
        assert_eq!(
            module_origin_url("http://[2001:db8::1]:17433", sk).as_deref(),
            Some("http://ride-std-chat--0123456789ab.2001-db8-0-0-0-0-0-1.sslip.io:17433")
        );
        assert_eq!(
            module_origin_url("https://ride.example.com", sk).as_deref(),
            Some("https://ride-std-chat--0123456789ab.ride.example.com")
        );
        assert_eq!(
            module_origin_url("https://ride.example.com:8443", sk).as_deref(),
            Some("https://ride-std-chat--0123456789ab.ride.example.com:8443")
        );
        assert_eq!(module_origin_url("http://127.0.0.1:17433", "bad_key"), None);
    }

    #[test]
    fn extract_module_subdomain_separates_modules_from_kernel_apex() {
        let sk = "chat--0123456789ab";
        for (host, expected) in [
            ("chat--0123456789ab.localhost:17433", Ok(Some(sk))),
            ("CHAT--0123456789AB.LOCALHOST:17433", Ok(Some(sk))),
            ("chat--0123456789ab.localhost.:17433", Ok(Some(sk))),
            (
                "chat--0123456789ab.192-168-1-10.sslip.io:17433",
                Ok(Some(sk)),
            ),
            (
                "chat--0123456789ab.192-168-1-10.sslip.io.:17433",
                Ok(Some(sk)),
            ),
            ("chat--0123456789ab.192-168-1-10.nip.io:17433", Ok(Some(sk))),
            (
                "chat--0123456789ab.192.168.1.10.sslip.io:17433",
                Ok(Some(sk)),
            ),
            ("chat--0123456789ab.ride.example.com", Ok(Some(sk))),
            ("chat--0123456789ab.my-cn-dns.cn:8443", Ok(Some(sk))),
            ("unknown.localhost:17433", Ok(Some("unknown"))),
            ("unknown.localhost.:17433", Ok(Some("unknown"))),
            ("unknown.192-168-1-10.sslip.io:17433", Ok(Some("unknown"))),
            // Valid kernel apex hosts must return Ok(None)
            ("127.0.0.1:17433", Ok(None)),
            ("[::1]:17433", Ok(None)),
            ("localhost:17433", Ok(None)),
            ("localhost.:17433", Ok(None)),
            ("192.168.1.10:17433", Ok(None)),
            ("192-168-1-10.sslip.io:17433", Ok(None)),
            ("ride.example.com", Ok(None)),
            ("ride.example.com:8443", Ok(None)),
            // Malformed Host headers must fail closed with Err(())
            ("", Err(())),
            ("bad host:17433", Err(())),
            ("chat--0123456789ab.localhost:abc", Err(())),
            ("foo..bar:17433", Err(())),
            ("chat--0123456789ab.localhost..:17433", Err(())),
            ("a.b.localhost:17433", Err(())),
            (":17433", Err(())),
            ("[::1]:abc", Err(())),
            ("[not-ipv6]:17433", Err(())),
        ] {
            let actual = extract_module_subdomain(host);
            assert_eq!(
                actual.as_ref().map(|opt| opt.as_deref()).map_err(|_| ()),
                expected,
                "host=`{host}`"
            );
        }
    }
}
