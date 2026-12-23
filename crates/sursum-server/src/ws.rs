// SPDX-License-Identifier: GPL-3.0-or-later
//! WebSocket sessions for the screen (read-only) and the remotes.
//!
//! A session waits for `Hello`, answers with `Welcome` and the full snapshot, then forwards
//! every new snapshot and (for remotes) executes commands. See `docs/protocol.md`.
//!
//! Pairing is checked for every command, not only at connection time: a device can be revoked
//! while its tablet stays connected. A revocation closes the session.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use axum::http::HeaderMap;
use futures_util::stream::{FuturesUnordered, SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use sursum_protocol::{ClientId, ClientMsg, CmdOutcome, Command, ErrorCode, PowerAction, Role, ServerMsg};
use tokio::sync::watch;

use crate::BUILD_ID;
use crate::actor::StateHandle;
use crate::auth::Access;

/// The access rules and the upgrade request's headers (with the device cookie).
pub struct Guard {
    pub access: Arc<Access>,
    pub headers: HeaderMap,
    /// Display power commands go to their own task, not to the state actor (ADR 0012).
    pub power: crate::display_power::PowerHandle,
    /// Counts connected screens (for the screen guard and the remotes).
    pub presence: crate::screen_guard::ScreenPresence,
    /// True for a screen on this machine (the kiosk); only those are counted.
    pub local_peer: bool,
    /// The protocol version this server speaks (`PROTOCOL_VERSION` outside browser tests).
    pub protocol: u16,
}

impl Guard {
    /// True while the device behind this session is still paired.
    fn allows(&self) -> bool {
        self.access.allows(&self.headers)
    }
}

/// A remote's right to send commands.
struct Control<'a> {
    state: &'a StateHandle,
    client_id: ClientId,
    guard: &'a Guard,
}

impl Control<'_> {
    /// Runs a command if this device may, else answers `Forbidden`.
    async fn run(&self, base_rev: sursum_protocol::Rev, cmd: Command) -> CmdOutcome {
        if !self.guard.allows() {
            return CmdOutcome::Rejected { code: ErrorCode::Forbidden };
        }
        self.state.command(self.client_id.clone(), base_rev, cmd).await
    }

    /// Switches the display and words the answer to command `seq`.
    async fn switch_display(&self, seq: u32, action: PowerAction) -> ServerMsg {
        let outcome = match self.guard.power.run(action).await {
            Ok(()) => CmdOutcome::Applied { rev: self.state.remote.borrow().rev },
            Err(error) => CmdOutcome::Rejected { code: error.code() },
        };
        ServerMsg::CmdResult { seq, outcome }
    }
}

/// How long a client may take to send `Hello`.
pub(crate) const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// A client that sends nothing (not even `Ping`) for this long is considered gone.
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long one message may take to go out. A client that stops reading (a wedged page whose
/// socket stays open) fills its buffers and the send waits; without a bound it would wait forever,
/// the session would never end and the screen guard would never see the kiosk gone. Snapshots
/// are small, so a healthy client takes milliseconds even over Wi-Fi.
const SEND_TIMEOUT: Duration = Duration::from_secs(5);
/// The largest message a remote may send. Commands are small; the largest is a screen profile
/// or an announcement's text. Songs and files go through HTTP, not the socket.
pub const MAX_REMOTE_MESSAGE: usize = 256 * 1024;
/// The largest message a screen may send (it only says `Hello` and `Ping`).
pub const MAX_SCREEN_MESSAGE: usize = 4 * 1024;

/// Runs one session until the client disconnects.
pub async fn session(socket: WebSocket, state: StateHandle, endpoint: Role, guard: Guard) {
    let (mut sender, mut receiver) = socket.split();
    let hello = tokio::time::timeout(HELLO_TIMEOUT, next_message(&mut receiver)).await;
    let Ok(Some(ClientMsg::Hello { protocol, role, client_id, .. })) = hello else {
        return;
    };
    if role != endpoint {
        return;
    }
    // Only a browser-test build may speak another version than its own.
    let own = if cfg!(feature = "e2e-hooks") { guard.protocol } else { sursum_protocol::PROTOCOL_VERSION };
    let welcome = ServerMsg::Welcome { protocol: own, build_id: BUILD_ID.to_owned() };
    if send(&mut sender, &welcome).await.is_err() || protocol != own {
        // A client with another protocol version reloads itself at once after reading
        // `Welcome`: no snapshot follows, the socket closes here.
        return;
    }
    tracing::debug!(%client_id, ?role, "client connected");
    let result = match role {
        Role::Screen => {
            let _connected = guard.local_peer.then(|| guard.presence.connected());
            forward_loop(
                &mut sender,
                &mut receiver,
                state.screen.clone(),
                |state| ServerMsg::Screen { state },
                None,
            )
            .await
        }
        Role::Remote => {
            let remote = state.remote.clone();
            let control = Control { state: &state, client_id: client_id.clone(), guard: &guard };
            let result = forward_loop(
                &mut sender,
                &mut receiver,
                remote,
                |state| ServerMsg::Remote { state },
                Some(control),
            )
            .await;
            state.remote_gone(client_id.clone()).await;
            result
        }
    };
    tracing::debug!(%client_id, ?result, "client disconnected");
}

/// Sends the current snapshot, then forwards changes and handles client messages.
async fn forward_loop<T: Clone + Serialize>(
    sender: &mut SplitSink<WebSocket, Message>,
    receiver: &mut SplitStream<WebSocket>,
    mut snapshots: watch::Receiver<std::sync::Arc<T>>,
    wrap: impl Fn(T) -> ServerMsg,
    control: Option<Control<'_>>,
) -> Result<(), &'static str> {
    let first = snapshots.borrow_and_update().as_ref().clone();
    send(sender, &wrap(first)).await?;
    let mut revocations = control.as_ref().map(|control| control.guard.access.revocations());
    // A revocation between the upgrade and this subscription would otherwise go unnoticed.
    if control.as_ref().is_some_and(|control| !control.guard.allows()) {
        return Err("device revoked");
    }
    // Only what the client sends moves the deadline: a hung client (socket open, page dead)
    // must count as gone even while snapshots keep flowing to it, so the screen guard can act.
    let mut deadline = tokio::time::Instant::now() + IDLE_TIMEOUT;
    // The pending power command, at most one: a display may take seconds to answer, and the
    // session must not wait for it.
    let mut power = FuturesUnordered::new();
    loop {
        tokio::select! {
            Some(reply) = power.next() => send(sender, &reply).await?,
            Some(()) = revoked(&mut revocations) => {
                if control.as_ref().is_some_and(|control| !control.guard.allows()) {
                    return Err("device revoked");
                }
            }
            changed = snapshots.changed() => {
                changed.map_err(|_| "state actor stopped")?;
                let snapshot = snapshots.borrow_and_update().as_ref().clone();
                send(sender, &wrap(snapshot)).await?;
            }
            message = tokio::time::timeout_at(deadline, next_message(receiver)) => {
                let message = message.map_err(|_| "idle timeout")?.ok_or("closed")?;
                deadline = tokio::time::Instant::now() + IDLE_TIMEOUT;
                let reply = match (message, &control) {
                    (ClientMsg::Ping, _) => Some(ServerMsg::Pong),
                    (ClientMsg::Cmd { seq, cmd: Command::DisplayPower { action }, .. }, Some(control))
                        if control.guard.allows() =>
                    {
                        if power.is_empty() {
                            power.push(control.switch_display(seq, action));
                            None
                        } else {
                            let outcome = CmdOutcome::Rejected { code: ErrorCode::DisplayBusy };
                            Some(ServerMsg::CmdResult { seq, outcome })
                        }
                    }
                    (ClientMsg::Cmd { seq, base_rev, cmd }, Some(control)) => {
                        let outcome = control.run(base_rev, cmd).await;
                        Some(ServerMsg::CmdResult { seq, outcome })
                    }
                    // The screen is read-only.
                    (ClientMsg::Cmd { seq, .. }, None) => {
                        Some(ServerMsg::CmdResult { seq, outcome: CmdOutcome::Rejected { code: ErrorCode::Forbidden } })
                    }
                    (ClientMsg::Hello { .. }, _) => None,
                };
                if let Some(reply) = reply {
                    send(sender, &reply).await?;
                }
            }
        }
    }
}

/// Resolves when a device was revoked somewhere; never for sessions without a device (screen).
async fn revoked(revocations: &mut Option<tokio::sync::watch::Receiver<u64>>) -> Option<()> {
    match revocations {
        Some(receiver) => receiver.changed().await.ok(),
        None => std::future::pending().await,
    }
}

/// Reads the next protocol message, skipping pings/pongs and malformed frames.
/// Returns `None` when the connection closes.
async fn next_message(receiver: &mut SplitStream<WebSocket>) -> Option<ClientMsg> {
    while let Some(frame) = receiver.next().await {
        match frame.ok()? {
            Message::Text(text) => match serde_json::from_str(text.as_str()) {
                Ok(message) => return Some(message),
                Err(error) => tracing::warn!(%error, "ignoring a malformed client message"),
            },
            Message::Close(_) => return None,
            _ => {}
        }
    }
    None
}

/// Sends one message within [`SEND_TIMEOUT`]; a client that does not take it counts as gone.
async fn send(sender: &mut SplitSink<WebSocket, Message>, message: &ServerMsg) -> Result<(), &'static str> {
    let json = serde_json::to_string(message).expect("protocol types always serialize");
    match tokio::time::timeout(SEND_TIMEOUT, sender.send(Message::Text(json.into()))).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err("send failed"),
        Err(_) => Err("send timed out"),
    }
}

/// Cross-site WebSocket hijacking protection: browsers attach cookies to cross-origin WebSocket
/// upgrades, so the `Origin` must be this server (same host and port) or explicitly allowed.
/// Requests without `Origin` come from non-browser clients and are allowed; an `Origin` that is
/// not plain ASCII is no origin of this server and is refused, not taken for a missing one.
pub fn origin_allowed(headers: &HeaderMap, allowed: &[String]) -> bool {
    let Some(origin) = headers.get("origin") else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    if allowed.iter().any(|candidate| candidate == origin) {
        return true;
    }
    let host = headers.get("host").and_then(|value| value.to_str().ok());
    let origin_host = origin.split_once("://").map(|(_, rest)| rest);
    matches!((origin_host, host), (Some(origin_host), Some(host)) if origin_host.eq_ignore_ascii_case(host))
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(origin: Option<&str>, host: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("host", host.parse().unwrap());
        if let Some(origin) = origin {
            headers.insert("origin", origin.parse().unwrap());
        }
        headers
    }

    #[test]
    fn same_origin_is_allowed() {
        assert!(origin_allowed(&headers(Some("http://192.168.1.10:8080"), "192.168.1.10:8080"), &[]));
    }

    #[test]
    fn foreign_origin_is_refused_unless_listed() {
        let foreign = headers(Some("http://evil.example"), "192.168.1.10:8080");
        assert!(!origin_allowed(&foreign, &[]));
        assert!(origin_allowed(&foreign, &["http://evil.example".to_owned()]));
    }

    #[test]
    fn missing_origin_is_allowed() {
        assert!(origin_allowed(&headers(None, "localhost:8080"), &[]));
    }

    #[test]
    fn an_origin_that_is_not_ascii_is_refused() {
        let mut non_ascii = headers(None, "localhost:8080");
        non_ascii.insert("origin", HeaderValue::from_bytes(b"http://evil\xe9.example").unwrap());
        assert!(!origin_allowed(&non_ascii, &[]));
    }
}
