//! Host and Origin checks in front of every route.
//!
//! A server on `127.0.0.1` is reachable by any web page the user opens: the page cannot
//! read a bearer token it does not have, but a DNS-rebinding page (`evil.example`
//! resolving to `127.0.0.1`) talks to the server as a same-origin client, and a
//! cross-site page can still poke unauthenticated routes. So:
//!
//! - **Host**: `localhost`, `127.0.0.1` and `[::1]` (any port) are always answered (this
//!   machine, and the gateway tunnel, which arrives on loopback). On a loopback bind only
//!   those and `OM_ALLOWED_HOSTS` are; elsewhere `OM_ALLOWED_HOSTS`, when set, is the list.
//!   Anything else gets `421 Misdirected Request`.
//! - **Origin**: a request that carries one must come from the server's own origin, the
//!   configured CORS origin, or the desktop shell (`tauri://localhost`,
//!   `http(s)://tauri.localhost`); anything else gets `403`. Clients that send no Origin
//!   (CLI, the desktop shell's Rust side, curl) are not affected.

use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::net::SocketAddr;
use std::sync::Arc;

/// Origins of the Tauri desktop shell on its platforms.
const DESKTOP_ORIGINS: [&str; 3] = [
    "tauri://localhost",
    "http://tauri.localhost",
    "https://tauri.localhost",
];

/// What the guard lets through.
#[derive(Debug, Clone)]
pub struct HostPolicy {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    loopback_only: bool,
    hosts: Vec<String>,
    origins: Vec<String>,
}

impl HostPolicy {
    /// The policy for a server bound to `bind`. `extra_hosts` are host names (no port)
    /// answered besides loopback ones; `cors_origin` is the configured CORS origin.
    pub fn for_bind(bind: SocketAddr, extra_hosts: &[String], cors_origin: Option<&str>) -> Self {
        let mut origins: Vec<String> = DESKTOP_ORIGINS.iter().map(|s| s.to_string()).collect();
        if let Some(o) = cors_origin {
            origins.push(o.trim().trim_end_matches('/').to_ascii_lowercase());
        }
        Self {
            inner: Arc::new(Inner {
                loopback_only: bind.ip().is_loopback(),
                hosts: extra_hosts
                    .iter()
                    .map(|h| canonical_host(h))
                    .filter(|h| !h.is_empty())
                    .collect(),
                origins,
            }),
        }
    }

    fn host_ok(&self, host: &str) -> bool {
        let name = canonical_host(host);
        let parsed_ip = parse_host_ip(&name);
        // Loopback names are always answered: clients on this machine, and the gateway
        // tunnel, which reaches the server on its loopback listener.
        if name == "localhost"
            || parsed_ip.is_some_and(|ip| ip.is_loopback())
            || self.inner.hosts.iter().any(|h| h == &name)
        {
            return true;
        }
        // On non-loopback binds without explicit OM_ALLOWED_HOSTS, answer literal IP
        // addresses (e.g. LAN/Tailscale IPs) but reject arbitrary DNS hostnames so
        // DNS-rebinding pages (`evil.example`) cannot synthesize a same-origin `Host`.
        !self.inner.loopback_only && self.inner.hosts.is_empty() && parsed_ip.is_some()
    }

    fn origin_ok(&self, origin: &str, host: &str) -> bool {
        let origin = origin.trim().trim_end_matches('/').to_ascii_lowercase();
        if self.inner.origins.contains(&origin) {
            return true;
        }
        // Same origin: the page was served by this server.
        let Ok(url) = reqwest::Url::parse(&origin) else {
            return false;
        };
        let Ok(own) = reqwest::Url::parse(&format!("{}://{}", url.scheme(), host.trim())) else {
            return false;
        };
        url.host_str() == own.host_str()
            && url.port_or_known_default() == own.port_or_known_default()
    }

    /// Checks one request's headers; `Err` is the status and message to answer with.
    pub fn check(&self, headers: &HeaderMap) -> Result<(), (StatusCode, &'static str)> {
        self.check_request(headers, None)
    }

    /// Checks `Host` (and/or HTTP/2 `:authority`) and `Origin` headers.
    pub fn check_request(
        &self,
        headers: &HeaderMap,
        authority: Option<&str>,
    ) -> Result<(), (StatusCode, &'static str)> {
        let mut host_headers = headers.get_all(header::HOST).iter();
        let host_hdr = match (host_headers.next(), host_headers.next()) {
            (Some(_), Some(_)) => {
                return Err((StatusCode::BAD_REQUEST, "duplicate Host header"));
            }
            (Some(h), None) => Some(
                h.to_str()
                    .map_err(|_| (StatusCode::BAD_REQUEST, "invalid Host header"))?,
            ),
            (None, None) => None,
            (None, Some(_)) => unreachable!(),
        };
        let host = match (host_hdr, authority) {
            (Some(h), Some(a)) if !h.trim().eq_ignore_ascii_case(a.trim()) => {
                return Err((StatusCode::BAD_REQUEST, "Host and authority disagree"));
            }
            (Some(h), _) => h,
            (None, Some(a)) => a,
            (None, None) => return Err((StatusCode::BAD_REQUEST, "missing Host header")),
        };
        if !self.host_ok(host) {
            return Err((
                StatusCode::MISDIRECTED_REQUEST,
                "this server does not answer for that host name",
            ));
        }
        if let Some(origin) = headers.get(header::ORIGIN) {
            let ok = origin.to_str().is_ok_and(|o| self.origin_ok(o, host));
            if !ok {
                return Err((StatusCode::FORBIDDEN, "cross-origin request refused"));
            }
        }
        Ok(())
    }
}

/// The host name of a `Host` header value, lowercased, without its port.
fn host_name(host: &str) -> String {
    let host = host.trim().to_ascii_lowercase();
    if host.starts_with('[') {
        // [::1]:4939
        return match host.find(']') {
            Some(i) => host[..=i].to_string(),
            None => host,
        };
    }
    match host.rsplit_once(':') {
        Some((name, port)) if !name.contains(':') && port.chars().all(|c| c.is_ascii_digit()) => {
            name.to_string()
        }
        _ => host,
    }
}

/// Parses an IP address from a port-stripped host string (with or without IPv6 brackets).
fn parse_host_ip(host_no_port: &str) -> Option<std::net::IpAddr> {
    let unbracketed = host_no_port
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host_no_port);
    unbracketed.parse::<std::net::IpAddr>().ok()
}

/// Canonicalizes a host name (or `OM_ALLOWED_HOSTS` entry) by dropping any port,
/// lowercasing, and normalizing literal IPv4/IPv6 addresses (so `2001:0db8::1` and
/// `[2001:db8::1]:4939` compare equal).
fn canonical_host(raw: &str) -> String {
    let name = host_name(raw);
    match parse_host_ip(&name) {
        Some(std::net::IpAddr::V4(v4)) => v4.to_string(),
        Some(std::net::IpAddr::V6(v6)) => format!("[{v6}]"),
        None => name,
    }
}

/// Axum middleware applying a [`HostPolicy`].
pub async fn guard(State(policy): State<HostPolicy>, req: Request, next: Next) -> Response {
    let authority = req.uri().authority().map(|a| a.as_str());
    match policy.check_request(req.headers(), authority) {
        Ok(()) => next.run(req).await,
        Err((status, message)) => (status, message).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(host: &str, origin: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, host.parse().unwrap());
        if let Some(o) = origin {
            h.insert(header::ORIGIN, o.parse().unwrap());
        }
        h
    }

    #[test]
    fn loopback_answers_only_loopback_names() {
        let p = HostPolicy::for_bind("127.0.0.1:4939".parse().unwrap(), &[], None);
        for ok in [
            "127.0.0.1:4939",
            "localhost:4939",
            "LOCALHOST",
            "[::1]:4939",
        ] {
            assert!(p.check(&headers(ok, None)).is_ok(), "{ok}");
        }
        // DNS rebinding: a page on evil.example resolving to 127.0.0.1.
        assert_eq!(
            p.check(&headers("evil.example:4939", None)).unwrap_err().0,
            StatusCode::MISDIRECTED_REQUEST
        );
        assert_eq!(
            p.check(&HeaderMap::new()).unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
        let p = HostPolicy::for_bind(
            "127.0.0.1:4939".parse().unwrap(),
            &["om.internal".into()],
            None,
        );
        assert!(p.check(&headers("om.internal:4939", None)).is_ok());
    }

    #[test]
    fn other_binds_answer_literal_ips_unless_listed() {
        let p = HostPolicy::for_bind("0.0.0.0:4939".parse().unwrap(), &[], None);
        assert!(p.check(&headers("192.168.1.20:4939", None)).is_ok());
        // Arbitrary DNS names must be allowlisted via OM_ALLOWED_HOSTS to stop DNS rebinding.
        assert_eq!(
            p.check(&headers(
                "evil.example:4939",
                Some("http://evil.example:4939")
            ))
            .unwrap_err()
            .0,
            StatusCode::MISDIRECTED_REQUEST
        );
        let p = HostPolicy::for_bind(
            "0.0.0.0:4939".parse().unwrap(),
            &["om.example.com".into()],
            None,
        );
        assert!(p.check(&headers("om.example.com", None)).is_ok());
        assert!(p.check(&headers("192.168.1.20:4939", None)).is_err());
        // HTTP/2 `:authority` without `Host` is accepted; duplicate `Host` is rejected.
        assert!(
            p.check_request(&HeaderMap::new(), Some("om.example.com"))
                .is_ok()
        );
        let mut dup = headers("om.example.com", None);
        dup.append(header::HOST, "evil.example".parse().unwrap());
        assert_eq!(p.check(&dup).unwrap_err().0, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn origins_must_be_this_server_the_desktop_shell_or_the_cors_origin() {
        let p = HostPolicy::for_bind(
            "127.0.0.1:4939".parse().unwrap(),
            &[],
            Some("http://127.0.0.1:5173"),
        );
        let ok = [
            "http://127.0.0.1:4939",
            "tauri://localhost",
            "http://tauri.localhost",
            "http://127.0.0.1:5173",
        ];
        for o in ok {
            assert!(p.check(&headers("127.0.0.1:4939", Some(o))).is_ok(), "{o}");
        }
        for bad in ["https://evil.example", "null", "http://127.0.0.1:9999"] {
            assert_eq!(
                p.check(&headers("127.0.0.1:4939", Some(bad)))
                    .unwrap_err()
                    .0,
                StatusCode::FORBIDDEN,
                "{bad}"
            );
        }
    }

    #[test]
    fn host_names_drop_their_port() {
        assert_eq!(host_name("LocalHost:80"), "localhost");
        assert_eq!(host_name("[::1]:4939"), "[::1]");
        assert_eq!(host_name("::1"), "::1");
        assert_eq!(host_name("om.example.com"), "om.example.com");
    }

    #[test]
    fn ipv6_hosts_and_allowlists_are_canonicalized() {
        // Unspecified IPv6 bind accepts literal IPv6 hosts and same-origin IPv6 Origins.
        let p = HostPolicy::for_bind("[::]:4939".parse().unwrap(), &[], None);
        assert!(
            p.check(&headers(
                "[2001:db8::1]:4939",
                Some("http://[2001:db8::1]:4939")
            ))
            .is_ok()
        );
        assert!(p.check(&headers("[0:0:0:0:0:0:0:1]:4939", None)).is_ok());
        // Malformed unmatched bracket must not pass as a literal IP.
        assert_eq!(
            p.check(&headers("[2001:db8::1", None)).unwrap_err().0,
            StatusCode::MISDIRECTED_REQUEST
        );

        // OM_ALLOWED_HOSTS accepts both bare and bracketed IPv6, regardless of zero-compression.
        let p = HostPolicy::for_bind(
            "[::]:4939".parse().unwrap(),
            &["2001:0db8:0:0::1".into(), "[fd00::2]".into()],
            None,
        );
        assert!(p.check(&headers("[2001:db8::1]:4939", None)).is_ok());
        assert!(p.check(&headers("[fd00::2]:4939", None)).is_ok());
        assert_eq!(
            p.check(&headers("[2001:db8::9]:4939", None)).unwrap_err().0,
            StatusCode::MISDIRECTED_REQUEST
        );
    }
}
