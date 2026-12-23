// SPDX-License-Identifier: GPL-3.0-or-later
//! The parish logo and its cover.

use std::time::Duration;

use sursum_protocol::{CmdOutcome, Command, Overlay, Rev, Role};
use sursum_server::platform::FixedPlatform;
use sursum_server::{Config, RunningServer};

use crate::harness::{
    command, connect, http_post_bytes, http_raw, next_remote_state, next_screen_state, screen_state_with,
    start, synthetic_png, upload_picture,
};

#[tokio::test]
async fn asking_for_the_logo_cover_without_a_logo_covers_the_screen_with_black() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    // Say a second remote removed the logo just before this one's LOGO press arrived.
    let show = Command::SetOverlay { overlay: Overlay::Logo };
    assert!(matches!(command(&mut remote, 1, Rev(u32::MAX), show).await, CmdOutcome::Applied { .. }));
    let state = screen_state_with(&mut screen, |state| state.overlay != Overlay::None).await;
    assert_eq!(state.overlay, Overlay::Black);
    let logo = upload_picture(&server, b"synthetic logo after the press").await;
    let set = Command::SetLogo { asset_id: Some(logo) };
    assert!(matches!(command(&mut remote, 2, Rev(0), set).await, CmdOutcome::Applied { .. }));
    let state = screen_state_with(&mut screen, |state| state.logo.is_some()).await;
    assert_eq!(state.overlay, Overlay::Black);
    server.stop().await.unwrap();
}

#[tokio::test]
async fn the_parish_logo_is_stored_and_reaches_the_screen_after_a_restart() {
    use sursum_protocol::{AssetId, ErrorCode};
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let png = &synthetic_png(b"synthetic logo");
    let id: AssetId = serde_json::from_str(&http_post_bytes(&server, "/api/assets", png).await).unwrap();
    let mut remote = connect(&server, Role::Remote, "admin").await;
    let unknown = Command::SetLogo { asset_id: Some(AssetId(format!("{}.png", "1".repeat(64)))) };
    assert_eq!(
        command(&mut remote, 1, Rev(0), unknown).await,
        CmdOutcome::Rejected { code: ErrorCode::NotFound }
    );
    let set = Command::SetLogo { asset_id: Some(id.clone()) };
    assert!(matches!(command(&mut remote, 2, Rev(0), set).await, CmdOutcome::Applied { .. }));
    drop(remote);
    server.stop().await.unwrap();

    let server = start(dir.path(), "boot-2").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    let state = next_screen_state(&mut screen).await;
    assert_eq!(state.logo, Some(id));
    server.stop().await.unwrap();
}

#[tokio::test]
async fn removing_the_logo_turns_its_cover_black_and_undo_brings_back_only_that_logo() {
    use sursum_protocol::ErrorCode;
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::with_data_dir(dir.path());
    config.listen = "127.0.0.1:0".parse().unwrap();
    config.access = sursum_server::auth::AccessMode::Local;
    config.fresh_upload = Duration::ZERO;
    let server = sursum_server::start(config, &FixedPlatform(Some("boot-1".to_owned()))).await.unwrap();
    let first = upload_picture(&server, b"synthetic logo to remove").await;
    let mut remote = connect(&server, Role::Remote, "admin").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    let set = Command::SetLogo { asset_id: Some(first.clone()) };
    assert!(matches!(command(&mut remote, 1, Rev(0), set).await, CmdOutcome::Applied { .. }));
    let show = Command::SetOverlay { overlay: Overlay::Logo };
    assert!(matches!(command(&mut remote, 2, Rev(u32::MAX), show).await, CmdOutcome::Applied { .. }));
    screen_state_with(&mut screen, |state| state.overlay == Overlay::Logo && state.logo.is_some()).await;

    // Removed while it is on screen: the screen goes black, never to an empty logo cover a
    // later upload would fill without anyone pressing LOGO.
    let remove = Command::SetLogo { asset_id: None };
    assert!(matches!(command(&mut remote, 3, Rev(0), remove).await, CmdOutcome::Applied { .. }));
    let state = screen_state_with(&mut screen, |state| state.logo.is_none()).await;
    assert_eq!(state.overlay, Overlay::Black);
    let mut remote_state = next_remote_state(&mut remote).await;
    while remote_state.program.logo.is_some() {
        remote_state = next_remote_state(&mut remote).await;
    }
    assert_eq!(remote_state.program.overlay, Overlay::Black);

    // While undo can bring it back, the clean-up of unused pictures keeps it, however old (this
    // server counts no upload as fresh).
    assert_eq!(clean_up_pictures(&server).await.pictures, 0);
    assert!(sursum_server::assets::exists(dir.path(), &first));
    let undo = Command::UndoRemoveLogo;
    assert!(matches!(command(&mut remote, 4, Rev(0), undo).await, CmdOutcome::Applied { .. }));
    let state = screen_state_with(&mut screen, |state| state.logo.is_some()).await;
    assert_eq!((state.logo, state.overlay), (Some(first.clone()), Overlay::Black), "back, but not on screen");

    // The black cover is stored: a restart in the same boot does not bring the logo back on screen.
    drop((remote, screen));
    server.stop().await.unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "admin").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    let state = next_screen_state(&mut screen).await;
    assert_eq!((state.logo, state.overlay), (Some(first.clone()), Overlay::Black), "after a restart");

    // A logo set after the removal is never replaced by undo, and the old one may go.
    let remove = Command::SetLogo { asset_id: None };
    assert!(matches!(command(&mut remote, 5, Rev(0), remove).await, CmdOutcome::Applied { .. }));
    let second = upload_picture(&server, b"synthetic logo set after the removal").await;
    let set = Command::SetLogo { asset_id: Some(second.clone()) };
    assert!(matches!(command(&mut remote, 6, Rev(0), set).await, CmdOutcome::Applied { .. }));
    let refused = command(&mut remote, 7, Rev(0), Command::UndoRemoveLogo).await;
    assert_eq!(refused, CmdOutcome::Rejected { code: ErrorCode::NotFound });
    assert_eq!(clean_up_pictures(&server).await.pictures, 1);
    assert!(!sursum_server::assets::exists(dir.path(), &first));

    // A removed picture whose file is gone meanwhile cannot come back.
    let remove = Command::SetLogo { asset_id: None };
    assert!(matches!(command(&mut remote, 8, Rev(0), remove).await, CmdOutcome::Applied { .. }));
    let (path, _) = sursum_server::assets::locate(dir.path(), second.as_str()).unwrap();
    std::fs::remove_file(path).unwrap();
    let refused = command(&mut remote, 9, Rev(0), Command::UndoRemoveLogo).await;
    assert_eq!(refused, CmdOutcome::Rejected { code: ErrorCode::NotFound });
    drop((remote, screen));
    server.stop().await.unwrap();

    let server = start(dir.path(), "boot-1").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    let state = next_screen_state(&mut screen).await;
    assert_eq!((state.logo, state.overlay), (None, Overlay::Black), "stored, not only in memory");
    server.stop().await.unwrap();
}

/// Runs "Usuń nieużywane obrazy" for real.
async fn clean_up_pictures(server: &RunningServer) -> sursum_protocol::PictureCleanup {
    use sursum_protocol::PictureCleanupRequest;
    let body = serde_json::to_string(&PictureCleanupRequest { dry_run: false }).unwrap();
    let response = http_raw(
        server,
        &format!(
            "POST /api/assets/cleanup HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    )
    .await;
    let (_, cleaned) = response.split_once("\r\n\r\n").unwrap();
    serde_json::from_str(cleaned).unwrap_or_else(|_| panic!("{response}"))
}
