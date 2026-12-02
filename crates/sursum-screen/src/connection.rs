// SPDX-License-Identifier: GPL-3.0-or-later
//! The screen's WebSocket to the server on this machine, as the web screen's `sursum-client`
//! kept it (the server's screen guard counts on the same timing):
//! - connects to `/ws/screen`, introduces itself with `Hello` and passes on every snapshot;
//! - reconnects after a drop with exponential backoff (250 ms → 5 s, plus up to 250 ms jitter);
//! - sends `Ping` every 5 s and reconnects at once if nothing arrived for 15 s;
//! - gives up on a connection attempt that has not opened within 10 s and tries again.
//!
//! While disconnected the screen keeps showing what it showed.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use sursum_protocol::{ClientId, ClientMsg, PROTOCOL_VERSION, Role, ScreenState, ServerMsg};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_tungstenite::tungstenite::Message;

/// Build identifier compiled in; compared with the server's in `Welcome` (only logged: the
/// screen and the server come with the same system, ADR 0022).
pub const BUILD_ID: &str = match option_env!("SURSUM_BUILD_ID") {
    Some(id) => id,
    None => env!("CARGO_PKG_VERSION"),
};

const PING_INTERVAL: Duration = Duration::from_secs(5);
const SILENCE_LIMIT: Duration = Duration::from_secs(15);
const CONNECT_LIMIT: Duration = Duration::from_secs(10);
const BACKOFF_START_MS: u64 = 250;
/// With the jitter below, this bounds a screen's reconnect; the server's screen guard grace
/// (`LONGEST_RECONNECT` in `sursum-server/src/screen_guard.rs`) is sized from it.
const BACKOFF_MAX_MS: u64 = 5_000;
const JITTER_MS: u64 = 250;

/// What the server said that matters to the screen.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A new snapshot: draw it.
    Snapshot(Box<ScreenState>),
    /// The server speaks another protocol version and sends no snapshots: this screen cannot
    /// follow it, so it shows black rather than a slide that no longer is the program.
    Incompatible,
}

/// Exponential backoff without jitter: 250, 500, 1000, … capped at 5000 ms.
pub fn backoff(failed_attempts: u32) -> Duration {
    Duration::from_millis(BACKOFF_START_MS.saturating_mul(1 << failed_attempts.min(10)).min(BACKOFF_MAX_MS))
}

/// Follows the server at `address` (`host:port`) for ever, calling `on_event` for what it says.
pub async fn follow(address: String, mut on_event: impl FnMut(Event)) {
    let client_id = ClientId(format!("screen-{:08x}", random()));
    let mut failed_attempts = 0;
    loop {
        let delay = match session(&address, &client_id, &mut on_event).await {
            Ok(()) => {
                failed_attempts = 0;
                backoff(0)
            }
            Err(error) => {
                tracing::debug!(%error, "no connection to the server");
                failed_attempts += 1;
                backoff(failed_attempts - 1)
            }
        };
        let jitter = Duration::from_millis(u64::from(random()) % JITTER_MS);
        tokio::time::sleep(delay + jitter).await;
    }
}

/// Why a connection could not be made.
#[derive(Debug, thiserror::Error)]
enum ConnectError {
    #[error("the connection did not open within {CONNECT_LIMIT:?}")]
    Timeout,
    #[error(transparent)]
    WebSocket(#[from] tokio_tungstenite::tungstenite::Error),
}

/// One connection, from opening to its end. `Ok` once it had opened (the next attempt starts
/// from the shortest backoff, as in the web client).
async fn session(
    address: &str,
    client_id: &ClientId,
    on_event: &mut impl FnMut(Event),
) -> Result<(), ConnectError> {
    let url = format!("ws://{address}/ws/screen");
    let (mut socket, _) = tokio::time::timeout(CONNECT_LIMIT, tokio_tungstenite::connect_async(url))
        .await
        .map_err(|_| ConnectError::Timeout)??;
    tracing::info!(address, "connected to the server");
    let hello = ClientMsg::Hello {
        protocol: PROTOCOL_VERSION,
        role: Role::Screen,
        client_id: client_id.clone(),
        build_id: BUILD_ID.to_owned(),
    };
    if socket.send(text(&hello)).await.is_err() {
        return Ok(());
    }
    let mut heartbeat = tokio::time::interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut last_heard = Instant::now();
    loop {
        tokio::select! {
            message = socket.next() => {
                let Some(Ok(message)) = message else {
                    tracing::info!("the connection to the server closed");
                    return Ok(());
                };
                last_heard = Instant::now();
                let Message::Text(json) = message else { continue };
                match serde_json::from_str::<ServerMsg>(&json) {
                    Ok(ServerMsg::Screen { state }) => on_event(Event::Snapshot(Box::new(state))),
                    Ok(ServerMsg::Welcome { protocol, build_id }) => {
                        if protocol != PROTOCOL_VERSION {
                            tracing::error!(protocol, ours = PROTOCOL_VERSION, "the server speaks another protocol; showing black");
                            on_event(Event::Incompatible);
                        } else if build_id != BUILD_ID {
                            tracing::info!(%build_id, ours = BUILD_ID, "the server is another build of the same protocol");
                        }
                    }
                    Ok(_) => {}
                    Err(error) => tracing::warn!(%error, "ignoring a malformed server message"),
                }
            }
            _ = heartbeat.tick() => {
                // The link is dead without a close: start over at once.
                if last_heard.elapsed() > SILENCE_LIMIT {
                    tracing::warn!("nothing from the server for {SILENCE_LIMIT:?}; reconnecting");
                    return Ok(());
                }
                if socket.send(text(&ClientMsg::Ping)).await.is_err() {
                    return Ok(());
                }
            }
        }
    }
}

fn text(message: &ClientMsg) -> Message {
    Message::text(serde_json::to_string(message).expect("protocol types always serialize"))
}

fn random() -> u32 {
    let mut bytes = [0_u8; 4];
    // Only jitter and an id in logs depend on it; without randomness both are merely the same
    // every time.
    let _ = getrandom::fill(&mut bytes);
    u32::from_le_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_and_caps_as_in_the_web_client() {
        let delays: Vec<u128> = (0..8).map(|attempts| backoff(attempts).as_millis()).collect();
        assert_eq!(delays, [250, 500, 1000, 2000, 4000, 5000, 5000, 5000]);
    }
}
