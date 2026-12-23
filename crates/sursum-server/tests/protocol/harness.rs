// SPDX-License-Identifier: GPL-3.0-or-later
//! A server under test and its WebSocket and HTTP clients.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use sursum_protocol::{ClientId, ClientMsg, CmdOutcome, Command, PROTOCOL_VERSION, Rev, Role, ServerMsg};
use sursum_server::platform::FixedPlatform;
use sursum_server::{Config, RunningServer};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub async fn start(data_dir: &std::path::Path, boot_id: &str) -> RunningServer {
    let mut config = Config::with_data_dir(data_dir);
    config.listen = "127.0.0.1:0".parse().unwrap();
    config.access = sursum_server::auth::AccessMode::Local;
    sursum_server::start(config, &FixedPlatform(Some(boot_id.to_owned()))).await.unwrap()
}

pub async fn send(socket: &mut Socket, message: &ClientMsg) {
    socket.send(Message::Text(serde_json::to_string(message).unwrap().into())).await.unwrap();
}

pub async fn receive(socket: &mut Socket) -> ServerMsg {
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("timed out")
            .unwrap()
            .unwrap();
        if let Message::Text(text) = frame {
            return serde_json::from_str(text.as_str()).unwrap();
        }
    }
}

/// Connects, says hello, and returns the socket after `Welcome`.
pub async fn connect(server: &RunningServer, role: Role, client: &str) -> Socket {
    let path = match role {
        Role::Screen => "screen",
        Role::Remote => "remote",
    };
    let (mut socket, _) =
        tokio_tungstenite::connect_async(format!("ws://{}/ws/{path}", server.addr)).await.unwrap();
    let hello = ClientMsg::Hello {
        protocol: PROTOCOL_VERSION,
        role,
        client_id: ClientId::from(client),
        build_id: "test".into(),
    };
    send(&mut socket, &hello).await;
    assert!(matches!(receive(&mut socket).await, ServerMsg::Welcome { protocol: PROTOCOL_VERSION, .. }));
    socket
}

pub async fn command(socket: &mut Socket, seq: u32, base_rev: Rev, cmd: Command) -> CmdOutcome {
    send(socket, &ClientMsg::Cmd { seq, base_rev, cmd }).await;
    loop {
        if let ServerMsg::CmdResult { seq: got, outcome } = receive(socket).await {
            assert_eq!(got, seq);
            return outcome;
        }
    }
}

pub async fn next_screen_state(socket: &mut Socket) -> sursum_protocol::ScreenState {
    loop {
        if let ServerMsg::Screen { state } = receive(socket).await {
            return state;
        }
    }
}

/// The next screen snapshot that passes `wanted`.
pub async fn screen_state_with(
    socket: &mut Socket,
    wanted: impl Fn(&sursum_protocol::ScreenState) -> bool,
) -> sursum_protocol::ScreenState {
    loop {
        let state = next_screen_state(socket).await;
        if wanted(&state) {
            return state;
        }
    }
}

/// A small synthetic PNG the server can read (uploads are decoded): one grey pixel per byte of
/// `body`, so different bodies give different pictures.
pub fn synthetic_png(body: &[u8]) -> Vec<u8> {
    let width = u32::try_from(body.len()).unwrap();
    let picture = image::GrayImage::from_raw(width, 1, body.to_vec()).unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

/// Uploads a synthetic PNG (see [`synthetic_png`]) and returns its id.
pub async fn upload_picture(server: &RunningServer, body: &[u8]) -> sursum_protocol::AssetId {
    serde_json::from_str(&http_post_bytes(server, "/api/assets", &synthetic_png(body)).await).unwrap()
}

pub async fn http_get(server: &RunningServer, path: &str) -> String {
    http_get_with_status(server, path).await.1
}

pub async fn http_get_with_status(server: &RunningServer, path: &str) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    let status = response.split(' ').nth(1).and_then(|code| code.parse().ok()).unwrap_or(0);
    let body = response.split_once("\r\n\r\n").map(|(_, body)| body.to_owned()).unwrap_or_default();
    (status, body)
}

pub async fn next_remote_state(socket: &mut Socket) -> sursum_protocol::RemoteState {
    loop {
        if let ServerMsg::Remote { state } = receive(socket).await {
            return state;
        }
    }
}

/// The first remote state that satisfies `wanted`, skipping older ones. Snapshots that were
/// already on the way count as older: e.g. the display power task reports its state shortly
/// after the server starts, so under load that snapshot can arrive after a test's own action.
pub async fn remote_state_where(
    socket: &mut Socket,
    wanted: impl Fn(&sursum_protocol::RemoteState) -> bool,
) -> sursum_protocol::RemoteState {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let state = tokio::time::timeout_at(deadline, next_remote_state(socket))
            .await
            .expect("no remote state as wanted arrived");
        if wanted(&state) {
            return state;
        }
    }
}

/// The newest remote state that arrived (waits for at least one).
pub async fn last_remote_state(socket: &mut Socket) -> sursum_protocol::RemoteState {
    let mut state = next_remote_state(socket).await;
    while let Ok(next) = tokio::time::timeout(Duration::from_millis(200), next_remote_state(socket)).await {
        state = next;
    }
    state
}

pub async fn http_post(server: &RunningServer, path: &str, body: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response.split_once("\r\n\r\n").map(|(_, body)| body.to_owned()).unwrap_or_default()
}

pub async fn http_post_bytes(server: &RunningServer, path: &str, body: &[u8]) -> String {
    http_post_bytes_with_status(server, path, body).await.1
}

pub async fn http_post_bytes_with_status(server: &RunningServer, path: &str, body: &[u8]) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/zip\r\nX-Sursum-Upload: 1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    let status = response.split(' ').nth(1).and_then(|code| code.parse().ok()).unwrap_or(0);
    let body = response.split_once("\r\n\r\n").map(|(_, body)| body.to_owned()).unwrap_or_default();
    (status, body)
}

/// A raw HTTP request; returns the whole response (status line, headers, body).
pub async fn http_raw(server: &RunningServer, request: &str) -> String {
    http_raw_bytes(server, request.as_bytes()).await
}

/// Sends a request as raw bytes (to send header values that are not text); a body that is not
/// text comes back with replacement characters.
pub async fn http_raw_bytes(server: &RunningServer, request: &[u8]) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    String::from_utf8_lossy(&response).into_owned()
}
