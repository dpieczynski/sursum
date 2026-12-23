// SPDX-License-Identifier: GPL-3.0-or-later
//! Who may connect: pairing with the PIN, foreign pages and names, the desktop program's mode.

use std::time::Duration;

use futures_util::StreamExt;
use sursum_protocol::{ClientId, ClientMsg, CmdOutcome, Command, PROTOCOL_VERSION, Rev, Role, ServerMsg};
use sursum_server::platform::FixedPlatform;
use sursum_server::{Config, RunningServer};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;

use crate::harness::{
    Socket, command, connect, http_get, http_post, http_raw, http_raw_bytes, next_remote_state, receive,
    send, start,
};

/// A device as in the church: the PIN is stored and remotes must pair with it.
async fn start_with_pin(data_dir: &std::path::Path, pin: &str) -> RunningServer {
    {
        let database = sursum_server::db::Database::open(data_dir).unwrap();
        let pin = sursum_server::auth::PinHash::new(pin).unwrap();
        database.set_setting(sursum_server::auth::PIN_SETTING, &pin).unwrap();
    }
    let mut config = Config::with_data_dir(data_dir);
    config.listen = "127.0.0.1:0".parse().unwrap();
    sursum_server::start(config, &FixedPlatform(Some("boot-1".to_owned()))).await.unwrap()
}

#[tokio::test]
async fn foreign_origin_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut request = tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(
        format!("ws://{}/ws/remote", server.addr),
    )
    .unwrap();
    request.headers_mut().insert("origin", "http://evil.example".parse().unwrap());
    assert!(tokio_tungstenite::connect_async(request).await.is_err());
    server.stop().await.unwrap();
}

async fn pair_with(server: &RunningServer, pin: &str) -> String {
    post_pin(server, "/api/pair", pin).await
}

async fn post_pin(server: &RunningServer, path: &str, pin: &str) -> String {
    let body = serde_json::to_string(&sursum_protocol::PairRequest {
        pin: pin.into(),
        name: "Tablet".into(),
        church: "Tulce".into(),
    })
    .unwrap();
    http_raw(
        server,
        &format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    )
    .await
}

fn session_cookie(response: &str) -> String {
    response
        .lines()
        .find_map(|line| line.strip_prefix("set-cookie: "))
        .and_then(|value| value.split(';').next())
        .expect("a cookie is set")
        .to_owned()
}

#[tokio::test]
async fn a_new_device_is_closed_until_the_first_remote_sets_the_pin() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::with_data_dir(dir.path());
    config.listen = "127.0.0.1:0".parse().unwrap();
    let server = sursum_server::start(config.clone(), &FixedPlatform(Some("boot-1".into()))).await.unwrap();
    let url = format!("ws://{}/ws/remote", server.addr);
    assert!(tokio_tungstenite::connect_async(&url).await.is_err(), "no PIN, yet closed");
    let session: sursum_protocol::SessionInfo =
        serde_json::from_str(&http_get(&server, "/api/session").await).unwrap();
    assert!(session.setup_needed && !session.paired && !session.pin_required);

    assert!(post_pin(&server, "/api/setup", "1234").await.starts_with("HTTP/1.1 400"), "too short");
    let nameless = serde_json::to_string(&sursum_protocol::PairRequest {
        pin: "246813".into(),
        name: "Tablet".into(),
        church: " ".into(),
    })
    .unwrap();
    let refused = http_post(&server, "/api/setup", &nameless).await;
    assert!(refused.contains("church_missing"), "a device needs its church: {refused}");
    let response = post_pin(&server, "/api/setup", "246813").await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let cookie = session_cookie(&response);
    let late = post_pin(&server, "/api/setup", "135792").await;
    assert!(late.starts_with("HTTP/1.1 409"), "the PIN cannot be set twice: {late}");

    // Whoever set the PIN is paired, to go on configuring the device.
    let mut request =
        tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(&url).unwrap();
    request.headers_mut().insert("cookie", cookie.parse().unwrap());
    assert!(tokio_tungstenite::connect_async(request).await.is_ok());
    let devices = http_raw(
        &server,
        &format!(
            "GET /api/devices HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(devices.starts_with("HTTP/1.1 200"), "everything right after setup: {devices}");
    let mut remote = connect_as(&server, &cookie, "installer").await;
    let state = next_remote_state(&mut remote).await;
    assert_eq!(state.church.map(|church| church.name).as_deref(), Some("Tulce"), "named with the PIN");
    server.stop().await.unwrap();

    // The PIN was stored: after a restart others must pair with it.
    let server = sursum_server::start(config, &FixedPlatform(Some("boot-1".into()))).await.unwrap();
    assert!(pair_with(&server, "135792").await.starts_with("HTTP/1.1 401"));
    assert!(pair_with(&server, "246813").await.starts_with("HTTP/1.1 200"));
    server.stop().await.unwrap();
}

/// The Android launcher's move to a new address (ADR 0028): the identity is public and stays the
/// same across restarts; the proof is only given for a pairing the server holds, bound to the
/// launcher's nonce and to the address the request reached.
#[tokio::test]
async fn the_server_proves_it_holds_a_pairing_for_the_address_it_was_reached_at() {
    use sursum_server::identity;
    let dir = tempfile::tempdir().unwrap();
    let server = start_with_pin(dir.path(), "246813").await;
    let identity: sursum_protocol::ServerIdentity =
        serde_json::from_str(&http_get(&server, "/api/identity").await).unwrap();
    let cookie = session_cookie(&pair_with(&server, "246813").await);
    let token = cookie.strip_prefix("sursum_device=").unwrap();
    let token_hash = sursum_server::auth::token_hash(token);
    let nonce = "0123456789abcdef0123456789abcdef";
    let ask = |key: String, nonce: &str| {
        serde_json::to_string(&sursum_protocol::PairingProofRequest { key, nonce: nonce.into() }).unwrap()
    };

    let answer =
        http_post(&server, "/api/identity/proof", &ask(identity::pairing_key(&token_hash), nonce)).await;
    let proof: sursum_protocol::PairingProof = serde_json::from_str(&answer).unwrap();
    assert_eq!(proof.server_id, identity.server_id);
    assert_eq!(proof.address, server.addr.to_string(), "the address the request reached");
    assert_eq!(proof.proof, identity::proof(&token_hash, &identity.server_id, &proof.address, nonce));

    let stranger = sursum_server::auth::token_hash("not paired here");
    let (unknown, _) =
        http_post_with_status(&server, "/api/identity/proof", &ask(identity::pairing_key(&stranger), nonce))
            .await;
    assert_eq!(unknown, 404, "no proof for a pairing this server does not hold");
    let (bad, _) = http_post_with_status(
        &server,
        "/api/identity/proof",
        &ask(identity::pairing_key(&token_hash), "abc"),
    )
    .await;
    assert_eq!(bad, 400, "a short nonce is refused");
    server.stop().await.unwrap();

    let server = start_with_pin(dir.path(), "246813").await;
    let again: sursum_protocol::ServerIdentity =
        serde_json::from_str(&http_get(&server, "/api/identity").await).unwrap();
    assert_eq!(again, identity, "the identity survives a restart");
    server.stop().await.unwrap();
}

/// On a server listening on every interface the proof names the address the request actually
/// reached, never `0.0.0.0`; a malformed key is refused and a revoked pairing has no proof.
#[tokio::test]
async fn the_proof_names_the_reached_address_and_ends_with_the_pairing() {
    use sursum_server::identity;
    let dir = tempfile::tempdir().unwrap();
    {
        let database = sursum_server::db::Database::open(dir.path()).unwrap();
        let pin = sursum_server::auth::PinHash::new("246813").unwrap();
        database.set_setting(sursum_server::auth::PIN_SETTING, &pin).unwrap();
    }
    let mut config = Config::with_data_dir(dir.path());
    config.listen = "0.0.0.0:0".parse().unwrap();
    let server = sursum_server::start(config, &FixedPlatform(Some("boot-1".to_owned()))).await.unwrap();
    let reached = std::net::SocketAddr::from(([127, 0, 0, 1], server.addr.port()));
    let send = |request: String| async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = TcpStream::connect(reached).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        let status: u16 = response.split(' ').nth(1).and_then(|code| code.parse().ok()).unwrap_or(0);
        (status, response)
    };
    let post = |path: &str, cookie: &str, body: &str| {
        format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    let pair_body = serde_json::to_string(&sursum_protocol::PairRequest {
        pin: "246813".into(),
        name: "Tablet".into(),
        church: String::new(),
    })
    .unwrap();
    let (_, paired) = send(post("/api/pair", "", &pair_body)).await;
    let cookie = session_cookie(&paired);
    let token_hash = sursum_server::auth::token_hash(cookie.strip_prefix("sursum_device=").unwrap());
    let nonce = "0123456789abcdef0123456789abcdef";
    let ask = |key: String| {
        serde_json::to_string(&sursum_protocol::PairingProofRequest { key, nonce: nonce.into() }).unwrap()
    };

    let (status, response) =
        send(post("/api/identity/proof", "", &ask(identity::pairing_key(&token_hash)))).await;
    assert_eq!(status, 200, "{response}");
    let proof: sursum_protocol::PairingProof =
        serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(proof.address, reached.to_string(), "the reached address, not 0.0.0.0");

    let (status, _) = send(post("/api/identity/proof", "", &ask("AB".repeat(32)))).await;
    assert_eq!(status, 400, "a key must be lowercase hex");

    let (_, listed) = send(format!(
        "GET /api/devices HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
    ))
    .await;
    let devices: Vec<sursum_protocol::DeviceView> =
        serde_json::from_str(listed.split_once("\r\n\r\n").unwrap().1).unwrap();
    let (status, _) = send(post(&format!("/api/devices/{}/revoke", devices[0].device_id), &cookie, "")).await;
    assert_eq!(status, 204);
    let (status, _) = send(post("/api/identity/proof", "", &ask(identity::pairing_key(&token_hash)))).await;
    assert_eq!(status, 404, "a revoked pairing cannot be moved");
    server.stop().await.unwrap();
}

async fn http_post_with_status(server: &RunningServer, path: &str, body: &str) -> (u16, String) {
    let response = http_raw(
        server,
        &format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    )
    .await;
    let status = response.split(' ').nth(1).and_then(|code| code.parse().ok()).unwrap_or(0);
    (status, response.split_once("\r\n\r\n").map(|(_, body)| body.to_owned()).unwrap_or_default())
}

#[tokio::test]
async fn with_a_pin_only_paired_remotes_may_control_and_the_screen_stays_open() {
    let dir = tempfile::tempdir().unwrap();
    let server = start_with_pin(dir.path(), "2468").await;
    let url = format!("ws://{}/ws/remote", server.addr);
    assert!(tokio_tungstenite::connect_async(&url).await.is_err(), "an unpaired remote must be refused");
    assert!(http_get(&server, "/api/songs?q=a").await.is_empty(), "the API is closed too");
    let session: sursum_protocol::SessionInfo =
        serde_json::from_str(&http_get(&server, "/api/session").await).unwrap();
    assert_eq!(
        session,
        sursum_protocol::SessionInfo {
            pin_required: true,
            paired: false,
            setup_needed: false,
            installation: sursum_protocol::Installation::Screen,
        }
    );

    assert!(pair_with(&server, "1111").await.starts_with("HTTP/1.1 401"));
    let response = pair_with(&server, "2468").await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let cookie = session_cookie(&response);
    assert!(response.to_lowercase().contains("httponly") && response.contains("SameSite=Strict"));

    let mut request =
        tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(&url).unwrap();
    request.headers_mut().insert("cookie", cookie.parse().unwrap());
    assert!(tokio_tungstenite::connect_async(request).await.is_ok(), "a paired remote connects");
    // The screen never needs pairing.
    let _screen = connect(&server, Role::Screen, "screen").await;
    server.stop().await.unwrap();
}

/// An HTTP request from a paired browser; returns the whole response.
async fn http_as(server: &RunningServer, cookie: &str, method: &str, path: &str, body: &str) -> String {
    http_raw(
        server,
        &format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    )
    .await
}

fn cookie_of(response: &str) -> String {
    response
        .lines()
        .find_map(|line| line.strip_prefix("set-cookie: "))
        .and_then(|value| value.split(';').next())
        .expect("a cookie is set")
        .to_owned()
}

/// A remote socket with a device cookie, after `Welcome`.
async fn connect_as(server: &RunningServer, cookie: &str, client: &str) -> Socket {
    let url = format!("ws://{}/ws/remote", server.addr);
    let mut request =
        tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(&url).unwrap();
    request.headers_mut().insert("cookie", cookie.parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let hello = ClientMsg::Hello {
        protocol: PROTOCOL_VERSION,
        role: Role::Remote,
        client_id: ClientId::from(client),
        build_id: "test".into(),
    };
    send(&mut socket, &hello).await;
    assert!(matches!(receive(&mut socket).await, ServerMsg::Welcome { .. }));
    socket
}

#[tokio::test]
async fn paired_remotes_may_change_the_setup_and_revoked_remotes_are_cut_off() {
    use sursum_protocol::DeviceView;
    let dir = tempfile::tempdir().unwrap();
    let server = start_with_pin(dir.path(), "2468").await;
    let organist = cookie_of(&pair_with(&server, "2468").await);
    let sacristan = cookie_of(&pair_with(&server, "2468").await);
    let mut organist_socket = connect_as(&server, &organist, "organist").await;
    let mut sacristan_socket = connect_as(&server, &sacristan, "sacristan").await;

    // A paired remote runs the service and changes the setup alike (ADR 0024).
    for (seq, cmd) in
        [(1, Command::Calibrate { on: true }), (2, Command::Next), (3, Command::Calibrate { on: false })]
    {
        let outcome = command(&mut organist_socket, seq, Rev(u32::MAX), cmd).await;
        assert!(matches!(outcome, CmdOutcome::Applied { .. }), "{outcome:?}");
    }
    assert!(http_as(&server, &sacristan, "GET", "/api/devices", "").await.starts_with("HTTP/1.1 200"));

    let listing = http_as(&server, &organist, "GET", "/api/devices", "").await;
    let devices: Vec<DeviceView> = serde_json::from_str(listing.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(devices.len(), 2);
    assert_eq!(devices.iter().filter(|device| device.this_device).count(), 1);
    let other = devices.iter().find(|device| !device.this_device).unwrap();

    // Revoking the other tablet closes its connection and closes the API for it.
    let path = format!("/api/devices/{}/revoke", other.device_id);
    assert!(http_as(&server, &organist, "POST", &path, "").await.starts_with("HTTP/1.1 204"));
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match sacristan_socket.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "the revoked remote's socket must close");
    assert!(http_as(&server, &sacristan, "GET", "/api/songs?q=a", "").await.starts_with("HTTP/1.1 401"));
    let outcome = command(&mut organist_socket, 4, Rev(u32::MAX), Command::Next).await;
    assert!(matches!(outcome, CmdOutcome::Applied { .. }), "the other remote keeps working: {outcome:?}");
    server.stop().await.unwrap();
}

#[tokio::test]
async fn foreign_pages_cannot_upload_and_foreign_host_names_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    // A plain cross-site POST (no custom header, no preflight possible) is refused even without a PIN.
    let body = b"\x89PNG\r\n\x1a\nx";
    let request = format!(
        "POST /api/assets HTTP/1.1\r\nHost: localhost\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut raw = request.into_bytes();
    raw.extend_from_slice(body);
    let response = http_raw(&server, &String::from_utf8_lossy(&raw)).await;
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    // DNS rebinding: an attacker's name pointing at the device.
    let rebound = http_raw(
        &server,
        "GET /api/library/export HTTP/1.1\r\nHost: evil.example.com\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(rebound.starts_with("HTTP/1.1 421"), "{rebound}");
    // A Host that is not plain ASCII is refused too, not taken for a missing one.
    let mut non_ascii = b"GET /api/library/export HTTP/1.1\r\nHost: evil\xe9.example.com\r\n".to_vec();
    non_ascii.extend_from_slice(b"Connection: close\r\n\r\n");
    let refused = http_raw_bytes(&server, &non_ascii).await;
    assert!(refused.starts_with("HTTP/1.1 421"), "{}", refused.lines().next().unwrap_or_default());
    // Without Host (HTTP/1.0) the request still passes.
    let old_client = http_raw(&server, "GET /healthz HTTP/1.0\r\n\r\n").await;
    assert!(old_client.starts_with("HTTP/1.0 200") || old_client.starts_with("HTTP/1.1 200"), "{old_client}");
    server.stop().await.unwrap();
}

/// The desktop program's mode (ADR 0020): admin without a PIN, only on loopback, and the remote
/// learns that there is no screen.
#[tokio::test]
async fn the_local_owner_mode_is_a_library_on_loopback_only() {
    use sursum_protocol::{Installation, SessionInfo};
    use sursum_server::auth::AccessMode;
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::with_data_dir(dir.path());
    config.listen = "0.0.0.0:0".parse().unwrap();
    config.access = AccessMode::Local;
    config.installation = Installation::Library;
    assert!(sursum_server::start(config.clone(), &FixedPlatform(None)).await.is_err());

    config.listen = "127.0.0.1:0".parse().unwrap();
    let server = sursum_server::start(config, &FixedPlatform(None)).await.unwrap();
    let session: SessionInfo = serde_json::from_str(&http_get(&server, "/api/session").await).unwrap();
    assert!(session.paired && !session.setup_needed && !session.pin_required);
    assert_eq!(session.installation, Installation::Library);
    server.stop().await.unwrap();
}
