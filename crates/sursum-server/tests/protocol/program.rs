// SPDX-License-Identifier: GPL-3.0-or-later
//! The program: navigation, and its position over restarts and reboots.

use sursum_protocol::{CmdOutcome, Command, Overlay, Rev, Role};

use crate::harness::{
    command, connect, last_remote_state, next_remote_state, next_screen_state, screen_state_with, start,
    upload_picture,
};

#[tokio::test]
async fn screen_receives_snapshot_and_follows_remote_commands() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    let initial = next_screen_state(&mut screen).await;
    assert!(initial.live.is_none());

    let mut remote = connect(&server, Role::Remote, "organist").await;
    let outcome = command(&mut remote, 1, initial.rev, Command::Next).await;
    assert!(matches!(outcome, CmdOutcome::Applied { .. }));

    let state = next_screen_state(&mut screen).await;
    let live = state.live.expect("a slide is live");
    assert_eq!(live.slide_index, 0);
    assert_eq!(live.deck.title, "Kiedy ranne wstają zorze");
    server.stop().await.unwrap();
}

#[tokio::test]
async fn simultaneous_next_from_two_remotes_advances_once() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut organist = connect(&server, Role::Remote, "organist").await;
    let mut sacristan = connect(&server, Role::Remote, "sacristan").await;
    let seen = Rev(1);
    assert!(matches!(command(&mut organist, 1, seen, Command::Next).await, CmdOutcome::Applied { .. }));
    // The sacristan pressed "next" based on the same revision: stale, nothing happens.
    assert!(matches!(command(&mut sacristan, 1, seen, Command::Next).await, CmdOutcome::Stale { .. }));
    server.stop().await.unwrap();
}

#[tokio::test]
async fn restart_in_the_same_boot_restores_everything() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    for seq in 0..2 {
        command(&mut remote, seq, Rev(u32::MAX), Command::Next).await;
    }
    command(&mut remote, 3, Rev(u32::MAX), Command::SetOverlay { overlay: Overlay::Black }).await;
    drop(remote);
    server.stop().await.unwrap();

    let server = start(dir.path(), "boot-1").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    let state = next_screen_state(&mut screen).await;
    assert_eq!(state.live.unwrap().slide_index, 1);
    assert_eq!(state.overlay, Overlay::Black);
    server.stop().await.unwrap();
}

/// Switching the active set while a slide of the old set stays live (ADR 0005) must not lose
/// the position: the live item is found in the set that holds it.
#[tokio::test]
async fn the_position_survives_a_restart_after_the_set_was_switched() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    command(&mut remote, 1, Rev(u32::MAX), Command::GoToItemNumber { number: 1 }).await;
    let new_set = Command::NewSet { name: "Następna".into(), date: None };
    assert!(matches!(command(&mut remote, 2, Rev(0), new_set).await, CmdOutcome::Applied { .. }));
    // A program change after the switch stores the position again.
    command(&mut remote, 3, Rev(u32::MAX), Command::Next).await;
    drop(remote);
    server.stop().await.unwrap();

    let server = start(dir.path(), "boot-1").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    let live = next_screen_state(&mut screen).await.live.expect("the position came back");
    assert!(live.deck.item_id.as_str().ends_with("-item-1") && live.slide_index == 1, "{live:?}");
    drop(screen);
    server.stop().await.unwrap();
}

#[tokio::test]
async fn reboot_restores_the_position_under_the_logo() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let logo = upload_picture(&server, b"synthetic logo for the reboot").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    let set = Command::SetLogo { asset_id: Some(logo) };
    assert!(matches!(command(&mut remote, 1, Rev(0), set).await, CmdOutcome::Applied { .. }));
    command(&mut remote, 2, Rev(u32::MAX), Command::GoToItemNumber { number: 2 }).await;
    drop(remote);
    server.stop().await.unwrap();

    let server = start(dir.path(), "boot-2").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    let state = next_screen_state(&mut screen).await;
    assert_eq!(state.overlay, Overlay::Logo);
    assert_eq!(state.live.unwrap().deck.title, "Pieśń przykładowa z refrenem");
    server.stop().await.unwrap();
}

#[tokio::test]
async fn reboot_without_a_logo_restores_the_position_under_black() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    command(&mut remote, 1, Rev(u32::MAX), Command::GoToItemNumber { number: 2 }).await;
    drop(remote);
    server.stop().await.unwrap();

    let server = start(dir.path(), "boot-2").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    let state = next_screen_state(&mut screen).await;
    assert_eq!(state.overlay, Overlay::Black);
    assert_eq!(state.live.unwrap().deck.title, "Pieśń przykładowa z refrenem");
    // A logo uploaded now does not appear on screen until someone asks for it.
    let logo = upload_picture(&server, b"synthetic logo after the reboot").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    let set = Command::SetLogo { asset_id: Some(logo) };
    assert!(matches!(command(&mut remote, 1, Rev(0), set).await, CmdOutcome::Applied { .. }));
    let state = screen_state_with(&mut screen, |state| state.logo.is_some()).await;
    assert_eq!(state.overlay, Overlay::Black);
    drop((remote, screen));
    server.stop().await.unwrap();

    // A restart later in the same boot is not taken for another reboot: still black.
    let server = start(dir.path(), "boot-2").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    let state = next_screen_state(&mut screen).await;
    assert!(state.logo.is_some());
    assert_eq!(state.overlay, Overlay::Black);
    assert_eq!(state.live.unwrap().deck.title, "Pieśń przykładowa z refrenem");
    server.stop().await.unwrap();
}

#[tokio::test]
async fn show_now_goes_to_a_song_already_in_the_set_or_inserts_it_after_the_live_item() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    let mut observer = connect(&server, Role::Remote, "observer").await;
    next_remote_state(&mut observer).await;
    let refrain = sursum_protocol::SongId::from("demo-synthetic-refrain");
    command(&mut remote, 1, Rev(u32::MAX), Command::GoToItemNumber { number: 1 }).await;
    command(&mut remote, 2, Rev(u32::MAX), Command::SetOverlay { overlay: Overlay::Black }).await;
    let outcome = command(&mut remote, 3, Rev(0), Command::ShowNow { song_id: refrain.clone() }).await;
    assert!(matches!(outcome, CmdOutcome::Applied { .. }), "{outcome:?}");
    let state = last_remote_state(&mut observer).await;
    let demo_items: Vec<sursum_protocol::ItemId> =
        state.active_set.as_ref().unwrap().items.iter().map(|item| item.item_id.clone()).collect();
    let live = state.program.live.as_ref().unwrap();
    assert_eq!(live.deck.item_id, demo_items[1], "the song in the set, no duplicate");
    assert_eq!(state.active_set.as_ref().unwrap().items.len(), 3);
    assert_eq!(state.program.overlay, Overlay::None, "showing a song lifts black");

    // Not in the set any more: inserted right after the live item.
    command(&mut remote, 4, Rev(u32::MAX), Command::GoToItemNumber { number: 1 }).await;
    let item_2 = demo_items[1].clone();
    command(&mut remote, 5, Rev(0), Command::RemoveItem { item_id: item_2 }).await;
    command(&mut remote, 6, Rev(0), Command::ShowNow { song_id: refrain.clone() }).await;
    let outcome = command(&mut remote, 7, Rev(0), Command::AddSong { song_id: refrain }).await;
    assert!(matches!(outcome, CmdOutcome::Applied { .. }), "{outcome:?}");
    let missing = Command::ShowNow { song_id: sursum_protocol::SongId::from("no-such-song") };
    assert!(matches!(command(&mut remote, 8, Rev(0), missing).await, CmdOutcome::Rejected { .. }));

    let state = last_remote_state(&mut observer).await;
    let items: Vec<&str> =
        state.active_set.as_ref().unwrap().items.iter().map(|item| item.item_id.as_str()).collect();
    assert_eq!(items.len(), 4);
    assert_eq!((items[0], items[2]), (demo_items[0].as_str(), demo_items[2].as_str()));
    assert!(items[1].starts_with("item-") && items[3].starts_with("item-"));
    let live = state.program.live.unwrap();
    assert_eq!((live.deck.item_id.as_str(), live.slide_index), (items[1], 0));
    let view = &state.active_set.as_ref().unwrap().items[1];
    assert_eq!(view.song_id.as_ref().map(|id| id.as_str()), Some("demo-synthetic-refrain"));
    server.stop().await.unwrap();
}

#[tokio::test]
async fn a_gap_follows_each_item_unless_turned_off_and_survives_a_restart() {
    use sursum_protocol::{EndOfItem, NextStep};
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    let mut observer = connect(&server, Role::Remote, "observer").await;
    command(&mut remote, 1, Rev(u32::MAX), Command::GoToItemNumber { number: 1 }).await;
    let state = last_remote_state(&mut observer).await;
    let slides = state.program.live.as_ref().unwrap().deck.slides.len() as u32;
    command(&mut remote, 2, Rev(u32::MAX), Command::GoToSlide { slide_index: slides - 1 }).await;
    let state = last_remote_state(&mut observer).await;
    assert_eq!(state.next_step, NextStep::Gap);
    assert!(state.next.as_ref().is_some_and(|next| next.gap), "the preview shows the gap");

    command(&mut remote, 3, Rev(u32::MAX), Command::Next).await;
    let state = last_remote_state(&mut observer).await;
    let live = state.program.live.as_ref().unwrap();
    assert!(live.gap && live.deck.item_id.as_str().ends_with("-item-1"), "{live:?}");
    assert_eq!(state.next_step, NextStep::Item);
    let steps = sursum_protocol::AvailableSteps { prev: true, prev_item: false, next_item: true };
    assert_eq!(state.steps, steps, "the remote's buttons, decided by the server");
    assert_eq!(state.program.overlay, Overlay::None, "the gap is content, not black");
    drop((remote, observer));
    server.stop().await.unwrap();

    // The gap comes back after a restart; the setting is stored.
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    let state = next_remote_state(&mut remote).await;
    assert!(state.program.live.as_ref().unwrap().gap);
    assert_eq!(state.end_of_item, EndOfItem::Gap);
    command(&mut remote, 1, Rev(u32::MAX), Command::SetEndOfItem { mode: EndOfItem::Continue }).await;
    command(&mut remote, 2, Rev(u32::MAX), Command::GoToItemNumber { number: 1 }).await;
    command(&mut remote, 3, Rev(u32::MAX), Command::GoToSlide { slide_index: slides - 1 }).await;
    let state = last_remote_state(&mut remote).await;
    assert_eq!((state.end_of_item, state.next_step), (EndOfItem::Continue, NextStep::Item));
    drop(remote);
    server.stop().await.unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    assert_eq!(next_remote_state(&mut remote).await.end_of_item, EndOfItem::Continue);
    server.stop().await.unwrap();
}
