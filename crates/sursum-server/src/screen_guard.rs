// SPDX-License-Identifier: GPL-3.0-or-later
//! Watching the screen's connection (plan §11.3). The screen (`sursum-screen`, ADR 0032, in the
//! kiosk unit) keeps one WebSocket open; if it is gone for longer than a grace period (a screen
//! that hangs without exiting, a stopped kiosk unit), the server runs a configured command — on
//! the device, restarting the kiosk unit. A screen that crashes is restarted by systemd at once.
//! Remotes are told whether a screen is connected, so the operator knows the slide is really up
//! there.
//!
//! Only a screen on this machine counts (a loopback connection: the kiosk). A screen started on
//! some laptop against this server must not hide a hung kiosk.

use std::time::Duration;

use tokio::sync::watch;

use crate::actor::StateHandle;

/// `[screen_guard]` in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenGuardConfig {
    /// The command and its arguments, e.g. `["systemctl", "restart", "sursum-kiosk"]`.
    pub restart_command: Vec<String>,
    /// How long the screen may be away before the command runs (default [`DEFAULT_GRACE_S`]).
    #[serde(default = "default_grace_s")]
    pub grace_s: u64,
}

/// The default grace, in seconds: the smallest whole number above the longest reconnect of a
/// screen that is fine ([`LONGEST_RECONNECT`] plus the server's Hello timeout, 10.25 s), so a
/// kiosk that reconnects by itself is never restarted. Chosen when the screen was a browser
/// whose dead web process only the guard noticed (ADR 0027); with the native screen (ADR 0032)
/// a crash is systemd's, and the guard is left with a screen that hangs.
pub const DEFAULT_GRACE_S: u64 = 11;

/// The longest a screen waits before it tries to connect again: `sursum-screen`'s largest
/// backoff (5 s) plus its jitter (up to 250 ms, `connection.rs`). The server does not depend on
/// the screen's crate, so this mirrors it; change both together. (On the kiosk, with the server
/// up, the first try normally succeeds after 0.25–0.5 s; this bounds the worst case.)
const LONGEST_RECONNECT: Duration = Duration::from_millis(5_250);

// A shorter default would restart a kiosk that is merely reconnecting.
const _: () = assert!(
    Duration::from_secs(DEFAULT_GRACE_S).as_millis()
        > LONGEST_RECONNECT.as_millis() + crate::ws::HELLO_TIMEOUT.as_millis()
);

fn default_grace_s() -> u64 {
    DEFAULT_GRACE_S
}

/// After the server starts, the kiosk gets this long to connect for the first time (the screen
/// may start well after the server).
const STARTUP_GRACE: Duration = Duration::from_secs(60);

/// After running the command, wait this long before trying again (the kiosk needs time to start).
const RETRY: Duration = Duration::from_secs(30);

/// How many screens are connected; shared by all screen sessions.
#[derive(Clone)]
pub struct ScreenPresence {
    count: watch::Sender<usize>,
}

impl Default for ScreenPresence {
    fn default() -> Self {
        ScreenPresence { count: watch::Sender::new(0) }
    }
}

impl ScreenPresence {
    /// Counts a screen session until the returned value is dropped.
    pub fn connected(&self) -> Connected {
        self.count.send_modify(|count| *count += 1);
        Connected { presence: self.clone() }
    }

    fn subscribe(&self) -> watch::Receiver<usize> {
        self.count.subscribe()
    }

    /// True while a screen on this machine (the kiosk) is connected.
    pub fn any(&self) -> bool {
        *self.count.borrow() > 0
    }
}

/// One connected screen session; dropping it counts the screen as gone.
pub struct Connected {
    presence: ScreenPresence,
}

impl Drop for Connected {
    fn drop(&mut self) {
        self.presence.count.send_modify(|count| *count = count.saturating_sub(1));
    }
}

/// Reports presence changes to the state actor and, if configured, restarts the kiosk when the
/// screen stays away.
pub fn spawn(presence: &ScreenPresence, config: Option<ScreenGuardConfig>, state: StateHandle) {
    let mut count = presence.subscribe();
    tokio::spawn(async move {
        let mut was_connected = None;
        let mut ever_connected = false;
        loop {
            let connected = *count.borrow_and_update() > 0;
            ever_connected |= connected;
            if was_connected != Some(connected) {
                state.screen_connected(connected).await;
                was_connected = Some(connected);
            }
            if connected || config.is_none() {
                if count.changed().await.is_err() {
                    return;
                }
                continue;
            }
            let Some(config) = &config else { continue };
            let grace = Duration::from_secs(config.grace_s);
            let grace = if ever_connected { grace } else { grace.max(STARTUP_GRACE) };
            // Wait for the screen to come back within the grace period. A closed channel means
            // the server is shutting down: nothing to guard any more.
            match tokio::time::timeout(grace, count.wait_for(|count| *count > 0)).await {
                Ok(Ok(_)) => continue,
                Ok(Err(_)) => return,
                Err(_) => {}
            }
            restart_kiosk(&config.restart_command).await;
            if let Ok(Err(_)) = tokio::time::timeout(RETRY, count.wait_for(|count| *count > 0)).await {
                return;
            }
        }
    });
}

async fn restart_kiosk(command: &[String]) {
    let Some((program, arguments)) = command.split_first() else { return };
    tracing::warn!(?command, "the screen has been away too long; restarting the kiosk");
    let (program, arguments) = (program.clone(), arguments.to_vec());
    let status =
        tokio::task::spawn_blocking(move || std::process::Command::new(program).args(arguments).status())
            .await;
    match status {
        Ok(Ok(status)) if status.success() => {}
        Ok(Ok(status)) => tracing::error!(%status, "the kiosk restart command failed"),
        Ok(Err(error)) => tracing::error!(%error, "could not run the kiosk restart command"),
        Err(_) => tracing::error!("the kiosk restart task failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_grace_is_the_smallest_whole_second_above_a_reconnect() {
        let longest = LONGEST_RECONNECT + crate::ws::HELLO_TIMEOUT;
        let grace = Duration::from_secs(DEFAULT_GRACE_S);
        assert!(grace > longest && grace - longest <= Duration::from_secs(1), "{grace:?} for {longest:?}");
        assert!(STARTUP_GRACE > grace, "a browser that starts after the server gets longer");
    }
}
