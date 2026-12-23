// SPDX-License-Identifier: GPL-3.0-or-later
//! Who may ask: paired browsers, pages of this device's own names, and the local network only.

use std::net::IpAddr;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::{App, Connection};

/// Refuses requests from unpaired browsers once a PIN is set.
pub(super) async fn require_pairing(State(app): State<App>, request: Request, next: Next) -> Response {
    if app.access.allows(request.headers()) {
        next.run(request).await
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

/// The header the remote sends with file uploads. Pages on other sites cannot add a custom header
/// without a CORS preflight, which this server never grants, so they cannot post files here even
/// while no PIN is set (raw bodies would otherwise pass as "simple" cross-site requests).
pub const UPLOAD_HEADER: &str = "x-sursum-upload";

pub(super) async fn require_upload_header(request: Request, next: Next) -> Response {
    if request.headers().contains_key(UPLOAD_HEADER) {
        next.run(request).await
    } else {
        StatusCode::FORBIDDEN.into_response()
    }
}

/// Answers only to host names this device can have: IP addresses, `localhost`, `*.local` (mDNS)
/// and configured names. A page on the internet that re-points its own name to the device (DNS
/// rebinding) arrives with its own name in `Host` and is refused, and so is a `Host` that is not
/// plain ASCII (no host name this device answers to has other bytes). A request without `Host`
/// (HTTP/1.0) cannot come from a browser page and passes.
pub(super) async fn known_host(State(app): State<App>, request: Request, next: Next) -> Response {
    let host = request.headers().get(header::HOST);
    let allowed =
        host.is_none_or(|host| host.to_str().is_ok_and(|host| host_allowed(host, &app.allowed_hosts)));
    if allowed {
        next.run(request).await
    } else {
        tracing::warn!(?host, "refused a request for an unknown host name");
        StatusCode::MISDIRECTED_REQUEST.into_response()
    }
}

fn host_allowed(host: &str, allowed: &[String]) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or_default(),
        None => host.rsplit_once(':').map_or(host, |(name, port)| {
            if port.bytes().all(|byte| byte.is_ascii_digit()) { name } else { host }
        }),
    };
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    name.parse::<IpAddr>().is_ok()
        || name == "localhost"
        || name.ends_with(".local")
        || allowed.iter().any(|allowed| allowed.eq_ignore_ascii_case(&name))
}

/// Rejects clients outside loopback and private networks (unless configured otherwise).
pub(super) async fn local_network_only(
    State(app): State<App>,
    ConnectInfo(Connection { peer, .. }): ConnectInfo<Connection>,
    request: Request,
    next: Next,
) -> Response {
    if app.allow_public_clients || is_local(peer.ip()) {
        next.run(request).await
    } else {
        tracing::warn!(%peer, "refused a client from outside the local network");
        StatusCode::FORBIDDEN.into_response()
    }
}

/// True for loopback, private (RFC 1918 / ULA) and link-local addresses.
fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_local(IpAddr::V4(v4)),
            None => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_addresses_are_recognized() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.0.5",
            "172.16.0.1",
            "169.254.1.1",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:192.168.1.2",
        ] {
            assert!(is_local(ip.parse().unwrap()), "{ip} should be local");
        }
        for ip in ["8.8.8.8", "2001:4860:4860::8888", "::ffff:8.8.8.8"] {
            assert!(!is_local(ip.parse().unwrap()), "{ip} should not be local");
        }
    }

    #[test]
    fn only_names_of_this_device_are_answered() {
        let allowed = vec!["sursum.parafia.lan".to_owned()];
        for host in [
            "192.168.1.50",
            "192.168.1.50:8080",
            "[fd00::5]:8080",
            "localhost:8080",
            "sursum.local",
            "SURSUM.LOCAL.",
            "sursum.parafia.lan:80",
        ] {
            assert!(host_allowed(host, &allowed), "{host} should be allowed");
        }
        for host in
            ["evil.example.com", "evil.example.com:8080", "192.168.1.50.evil.com", "localhost.evil.com"]
        {
            assert!(!host_allowed(host, &allowed), "{host} should be refused");
        }
    }
}
