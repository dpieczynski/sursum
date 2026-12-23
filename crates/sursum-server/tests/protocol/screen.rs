// SPDX-License-Identifier: GPL-3.0-or-later
//! The screen's connection and its calibration.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use sursum_protocol::{ClientId, ClientMsg, CmdOutcome, Command, PROTOCOL_VERSION, Rev, Role, ServerMsg};
use sursum_server::Config;
use sursum_server::platform::FixedPlatform;
use tokio::net::TcpStream;
use tokio_tungstenite::MaybeTlsStream;
use tokio_tungstenite::tungstenite::Message;

use crate::harness::{
    command, connect, http_get_with_status, next_remote_state, next_screen_state, send, start,
};

#[tokio::test]
async fn screen_cannot_send_commands() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    let outcome = command(&mut screen, 7, Rev(0), Command::Next).await;
    assert!(matches!(outcome, CmdOutcome::Rejected { .. }));
    server.stop().await.unwrap();
}

#[tokio::test]
async fn healthz_answers() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    stream.write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200"));
    assert!(response.ends_with("ok"));
    // A system on trial is healthy only with its screen connected (and the state answering).
    // finish-trial reads only the status line, so that is what must say it.
    let (status, why) = http_get_with_status(&server, "/healthz/trial").await;
    assert_eq!((status, why.as_str()), (503, "no screen connected"));
    let mut screen = connect(&server, Role::Screen, "kiosk").await;
    next_screen_state(&mut screen).await;
    let (status, body) = http_get_with_status(&server, "/healthz/trial").await;
    assert_eq!((status, body.as_str()), (200, "ok"));
    drop(screen);
    server.stop().await.unwrap();
}

#[tokio::test]
async fn an_oversized_message_closes_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    next_screen_state(&mut screen).await;
    let huge = format!("{{\"type\":\"ping\",\"pad\":\"{}\"}}", "x".repeat(64 * 1024));
    let _ = screen.send(Message::Text(huge.into())).await;
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match screen.next().await {
                None | Some(Err(_) | Ok(Message::Close(_))) => return,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "the server closes a screen that sends a 64 KiB message");
    server.stop().await.unwrap();
}

#[tokio::test]
async fn calibration_ends_when_the_calibrating_remote_goes_away() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut calibrating = connect(&server, Role::Remote, "calibrating").await;
    let mut other = connect(&server, Role::Remote, "other").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    next_screen_state(&mut screen).await;

    command(&mut calibrating, 1, Rev(u32::MAX), Command::Calibrate { on: true }).await;
    assert!(next_screen_state(&mut screen).await.calibration.is_some());
    // Another remote leaving changes nothing; the calibrating one leaving (a reload, a closed
    // browser, a flat battery) takes the test card off the church screen.
    drop(other.close(None).await);
    drop(calibrating);
    let state = tokio::time::timeout(std::time::Duration::from_secs(5), next_screen_state(&mut screen))
        .await
        .expect("the screen hears about it");
    assert_eq!(state.calibration, None);
    server.stop().await.unwrap();
}

#[tokio::test]
async fn calibration_changes_the_layout_at_once_and_survives_a_restart() {
    use sursum_protocol::{ErrorCode, ExclusionZone, Insets, MaskMode, Rect, ScreenProfile};
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "admin").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    next_screen_state(&mut screen).await;

    let outcome = command(&mut remote, 1, Rev(u32::MAX), Command::Calibrate { on: true }).await;
    assert!(matches!(outcome, CmdOutcome::Applied { .. }), "{outcome:?}");
    assert!(next_screen_state(&mut screen).await.calibration.is_some());

    let zone = ScreenProfile {
        safe_area: Insets::uniform(48),
        exclusions: vec![ExclusionZone {
            name: "Strefa 1".into(),
            rect: Rect::new(0, 0, 600, 1080),
            mask: MaskMode::Black,
        }],
    };
    command(&mut remote, 2, Rev(u32::MAX), Command::SetScreenProfile { profile: zone.clone() }).await;
    let state = next_screen_state(&mut screen).await;
    assert!(state.layout.content.x >= 600, "text moves right of the zone: {:?}", state.layout);
    assert_eq!(state.layout.masks, [Rect::new(0, 0, 600, 1080)]);
    assert_eq!(state.calibration.as_ref(), Some(&zone), "the pattern follows the new profile");

    // A zone typed wider than the stage is cut at its edge, not stored as typed.
    let mut too_wide = zone.clone();
    too_wide.exclusions[0].rect = Rect::new(1700, 0, 900, 1080);
    command(&mut remote, 4, Rev(u32::MAX), Command::SetScreenProfile { profile: too_wide }).await;
    let state = next_screen_state(&mut screen).await;
    let stored = state.calibration.as_ref().map(|profile| profile.exclusions[0].rect);
    assert_eq!(stored, Some(Rect::new(1700, 0, 220, 1080)), "{:?}", state.calibration);
    command(&mut remote, 5, Rev(u32::MAX), Command::SetScreenProfile { profile: zone.clone() }).await;
    next_screen_state(&mut screen).await;

    let covering = ScreenProfile {
        safe_area: Insets::uniform(0),
        exclusions: vec![ExclusionZone { name: "all".into(), rect: Rect::SCENE, mask: MaskMode::Black }],
    };
    let outcome =
        command(&mut remote, 3, Rev(u32::MAX), Command::SetScreenProfile { profile: covering }).await;
    assert_eq!(outcome, CmdOutcome::Rejected { code: ErrorCode::InvalidProfile });
    drop((remote, screen));
    server.stop().await.unwrap();

    let server = start(dir.path(), "boot-1").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    let state = next_screen_state(&mut screen).await;
    assert_eq!(state.layout.masks, [Rect::new(0, 0, 600, 1080)], "the profile was stored");
    assert!(state.calibration.is_none(), "calibration never survives a restart");
    server.stop().await.unwrap();
}

#[tokio::test]
async fn a_screen_that_stays_away_gets_its_kiosk_restarted_and_remotes_know() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("kiosk-restarted");
    let mut config = Config::with_data_dir(dir.path());
    config.listen = "127.0.0.1:0".parse().unwrap();
    config.access = sursum_server::auth::AccessMode::Local;
    config.screen_guard = Some(sursum_server::screen_guard::ScreenGuardConfig {
        restart_command: vec!["sh".into(), "-c".into(), format!("touch '{}'", marker.display())],
        grace_s: 1,
    });
    let server = sursum_server::start(config, &FixedPlatform(Some("boot-1".to_owned()))).await.unwrap();
    let mut remote = connect(&server, Role::Remote, "organist").await;
    let screen = connect(&server, Role::Screen, "screen").await;
    while !next_remote_state(&mut remote).await.screen_connected {}
    drop(screen);
    while next_remote_state(&mut remote).await.screen_connected {}
    assert!(!marker.exists(), "not before the grace period");
    tokio::time::sleep(Duration::from_millis(1800)).await;
    assert!(marker.exists(), "the kiosk restart command ran");
    server.stop().await.unwrap();
}

/// A screen whose page hangs with its socket open stops reading: once the socket's buffers are
/// full, the server's sends to it wait. The session must still end, so the screen guard sees the
/// kiosk gone, instead of waiting on that send forever while its idle deadline goes unchecked.
#[tokio::test]
async fn a_screen_that_stops_reading_counts_as_gone() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    // A small receive buffer, so the screen's side fills after a few snapshots.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(4096).unwrap();
    let stream = socket.connect(server.addr).await.unwrap();
    let url = format!("ws://{}/ws/screen", server.addr);
    let (mut screen, _) = tokio_tungstenite::client_async(url, MaybeTlsStream::Plain(stream)).await.unwrap();
    let hello = ClientMsg::Hello {
        protocol: PROTOCOL_VERSION,
        role: Role::Screen,
        client_id: ClientId::from("hung screen"),
        build_id: "test".into(),
    };
    send(&mut screen, &hello).await;
    while !next_remote_state(&mut remote).await.screen_connected {}

    // A long announcement on screen makes every screen snapshot large; black on and off sends
    // one after another. The screen reads none of them (nor sends anything) from here on.
    let text = "Ogłoszenie parafialne o porządku nabożeństw w przyszłym tygodniu\n".repeat(2_000);
    let added = command(&mut remote, 1, Rev(0), Command::AddText { title: "Ogłoszenia".into(), text }).await;
    assert!(matches!(added, CmdOutcome::Applied { .. }));
    let items = next_remote_state(&mut remote).await.active_set.expect("the demo set").items.len();
    let number = u32::try_from(items).unwrap();
    let shown = command(&mut remote, 2, Rev(0), Command::GoToItemNumber { number }).await;
    assert!(matches!(shown, CmdOutcome::Applied { .. }));
    // Every frame is watched while black goes on and off (a `command` would skip the snapshot
    // that reports the screen gone), and the wait ends at the first one that does. Well within
    // the 30 s idle limit counted from `Hello`: only the bounded send can end the session.
    let gone = tokio::time::timeout(Duration::from_secs(20), async {
        let mut toggles = 3..63;
        let mut waiting_for_result = false;
        loop {
            if !waiting_for_result && let Some(seq) = toggles.next() {
                send(&mut remote, &ClientMsg::Cmd { seq, base_rev: Rev(0), cmd: Command::ToggleBlack }).await;
                waiting_for_result = true;
            }
            let Some(Ok(frame)) = remote.next().await else { panic!("the remote's socket closed") };
            let Message::Text(text) = frame else { continue };
            match serde_json::from_str(text.as_str()) {
                Ok(ServerMsg::Remote { state }) if !state.screen_connected => return,
                Ok(ServerMsg::CmdResult { .. }) => waiting_for_result = false,
                _ => {}
            }
        }
    })
    .await;
    assert!(gone.is_ok(), "a screen that stopped reading still counts as connected");
    drop(screen);
    server.stop().await.unwrap();
}
