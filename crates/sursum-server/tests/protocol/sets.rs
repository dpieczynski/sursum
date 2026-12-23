// SPDX-License-Identifier: GPL-3.0-or-later
//! Editing sets: items, dates, copies, names and deletion.

use sursum_protocol::{CmdOutcome, Command, Rev, Role};
use tokio::net::TcpStream;

use crate::harness::{
    command, connect, http_post_bytes, http_post_bytes_with_status, http_raw, last_remote_state,
    next_remote_state, next_screen_state, start, synthetic_png,
};

#[tokio::test]
async fn set_edits_persist_never_change_the_screen_and_removal_can_be_undone() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    let third_item = next_remote_state(&mut remote).await.active_set.unwrap().items[2].item_id.clone();
    let mut screen = connect(&server, Role::Screen, "screen").await;
    next_screen_state(&mut screen).await;
    command(&mut remote, 1, Rev(u32::MAX), Command::GoToItemNumber { number: 2 }).await;
    let shown = next_screen_state(&mut screen).await.live.unwrap();

    // Remove the live item, move another, add an announcement: the screen does not change.
    let live_item = shown.deck.item_id.clone();
    for (seq, cmd) in [
        Command::RemoveItem { item_id: live_item.clone() },
        Command::MoveItem { item_id: third_item, to_index: 0 },
        Command::AddText { title: "Ogłoszenia".into(), text: "Strona pierwsza\n\nStrona druga".into() },
    ]
    .into_iter()
    .enumerate()
    {
        assert!(matches!(
            command(&mut remote, seq as u32 + 2, Rev(0), cmd).await,
            CmdOutcome::Applied { .. }
        ));
        let state = next_screen_state(&mut screen).await;
        assert_eq!(state.live.as_ref().unwrap().deck, shown.deck, "a set edit changed the screen");
    }
    // Undo puts the removed item back.
    assert!(matches!(command(&mut remote, 9, Rev(0), Command::UndoRemove).await, CmdOutcome::Applied { .. }));
    drop(remote);
    server.stop().await.unwrap();

    // Everything survives a restart.
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    let state = next_remote_state(&mut remote).await;
    let set = state.active_set.unwrap();
    let titles: Vec<&str> = set.items.iter().map(|item| item.title.as_str()).collect();
    // Undo restores the item at its former index (1).
    let expected = ["Ogłoszenia", "Pieśń przykładowa z refrenem", "Kiedy ranne wstają zorze", "Ogłoszenia"];
    assert_eq!(titles, expected);
    assert_eq!(state.program.live.unwrap().deck.item_id, live_item);

    // A new set becomes active; switching back works.
    command(&mut remote, 1, Rev(0), Command::NewSet { name: "Nowy".into(), date: None }).await;
    let state = next_remote_state(&mut remote).await;
    assert_eq!(state.sets.len(), 2);
    assert_eq!(state.active_set.as_ref().unwrap().name, "Nowy");
    assert_eq!(state.sets[0].name, "Nowy", "newest first");
    let first = state.sets[1].set_id.clone();
    command(&mut remote, 2, Rev(0), Command::ActivateSet { set_id: first }).await;
    assert_eq!(next_remote_state(&mut remote).await.active_set.unwrap().items.len(), 4);
    server.stop().await.unwrap();
}

#[tokio::test]
async fn uploaded_pictures_and_pauses_become_set_items_and_reach_the_screen() {
    use sursum_protocol::{AssetId, ErrorCode, SlideBody};
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let png = &synthetic_png(b"synthetic picture bytes");
    let id: AssetId = serde_json::from_str(&http_post_bytes(&server, "/api/assets", png).await).unwrap();
    let (status, why) = http_post_bytes_with_status(&server, "/api/assets", b"GIF89a").await;
    assert_eq!(status, 415, "{why}");
    assert!(why.contains("not a PNG"), "{why}");
    // A small JPEG whose header claims 30000×30000 pixels is refused before it is decoded.
    let mut bomb = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(16, 16).write_to(&mut bomb, image::ImageFormat::Jpeg).unwrap();
    let mut bomb = bomb.into_inner();
    let frame = bomb.windows(2).position(|marker| marker == [0xff, 0xc0]).unwrap();
    bomb[frame + 5..frame + 9].copy_from_slice(&[0x75, 0x30, 0x75, 0x30]);
    let (status, why) = http_post_bytes_with_status(&server, "/api/assets", &bomb).await;
    assert_eq!(status, 413, "{why}");
    assert!(why.contains("megapixels"), "{why}");

    let mut remote = connect(&server, Role::Remote, "organist").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    next_screen_state(&mut screen).await;
    let add = Command::AddImage { title: "Plakat".into(), asset_id: id.clone() };
    assert!(matches!(command(&mut remote, 1, Rev(u32::MAX), add).await, CmdOutcome::Applied { .. }));
    let missing =
        Command::AddImage { title: "x".into(), asset_id: AssetId(format!("{}.png", "0".repeat(64))) };
    let outcome = command(&mut remote, 2, Rev(u32::MAX), missing).await;
    assert_eq!(outcome, CmdOutcome::Rejected { code: ErrorCode::NotFound });
    command(&mut remote, 3, Rev(u32::MAX), Command::AddBlank { title: String::new() }).await;
    let state = next_remote_state(&mut remote).await;
    let items = &state.active_set.as_ref().unwrap().items;
    let titles: Vec<&str> = items.iter().rev().take(2).map(|item| item.title.as_str()).collect();
    assert_eq!(titles, ["Przerwa", "Plakat"]);

    let number = u32::try_from(items.len() - 1).unwrap();
    command(&mut remote, 4, Rev(u32::MAX), Command::GoToItemNumber { number }).await;
    let live = loop {
        if let Some(live) = next_screen_state(&mut screen).await.live {
            break live;
        }
    };
    assert!(matches!(&live.deck.slides[0].body, SlideBody::Image { asset_id, .. } if asset_id == &id));

    let served = {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        let request =
            format!("GET /assets/{} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n", id.as_str());
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).await.unwrap();
        assert!(bytes.ends_with(png), "the stored bytes come back");
        String::from_utf8_lossy(&bytes).into_owned()
    };
    assert!(served.contains("content-type: image/png") && served.contains("immutable"), "{served}");
    assert!(
        http_raw(
            &server,
            "GET /assets/..%2Fsursum.db HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
        )
        .await
        .starts_with("HTTP/1.1 404")
    );
    server.stop().await.unwrap();
}

#[tokio::test]
async fn sets_have_dates_can_be_copied_and_belong_to_the_church_named_later() {
    use sursum_protocol::ErrorCode;
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    let mut observer = connect(&server, Role::Remote, "observer").await;
    let first = next_remote_state(&mut observer).await;
    let demo = first.active_set.unwrap();
    assert!(first.church.is_none(), "not named yet");

    let wrong = Command::NewSet { name: "Zła data".into(), date: Some("22.11.2026".into()) };
    assert_eq!(
        command(&mut remote, 1, Rev(0), wrong).await,
        CmdOutcome::Rejected { code: ErrorCode::InvalidDate }
    );
    let dated = Command::NewSet { name: "Niedziela".into(), date: Some("2026-11-22T10:00".into()) };
    assert!(matches!(command(&mut remote, 2, Rev(0), dated).await, CmdOutcome::Applied { .. }));
    let copy = Command::CopySet {
        set_id: demo.set_id.clone(),
        name: "Następna niedziela".into(),
        date: Some("2026-11-29".into()),
        church: None,
    };
    assert!(matches!(command(&mut remote, 3, Rev(0), copy).await, CmdOutcome::Applied { .. }));
    let state = last_remote_state(&mut observer).await;
    let copied = state.active_set.unwrap();
    assert_eq!(copied.name, "Następna niedziela", "the copy becomes active");
    assert_eq!(copied.items.len(), demo.items.len());
    assert!(copied.items.iter().zip(&demo.items).all(|(a, b)| a.item_id != b.item_id && a.title == b.title));
    let names: Vec<String> = state.sets.into_iter().map(|set| set.name).collect();
    assert_eq!(names, ["Msza (przykład)", "Następna niedziela", "Niedziela"], "drafts first, then by date");

    // Naming the church makes the sets made so far this church's sets; they stay shown.
    let named = Command::NameChurch { name: "Tulce".into() };
    assert!(matches!(command(&mut remote, 4, Rev(0), named).await, CmdOutcome::Applied { .. }));
    let state = last_remote_state(&mut observer).await;
    assert_eq!(state.sets.len(), 3);
    assert_eq!(state.church.map(|church| church.name).as_deref(), Some("Tulce"));
    drop((remote, observer));
    server.stop().await.unwrap();
}

#[tokio::test]
async fn sets_can_be_renamed_and_deleted_but_not_while_on_screen() {
    use sursum_protocol::ErrorCode;
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    let mut observer = connect(&server, Role::Remote, "observer").await;
    let demo = next_remote_state(&mut observer).await.active_set.unwrap().set_id;
    command(&mut remote, 1, Rev(u32::MAX), Command::GoToItemNumber { number: 1 }).await;
    let rename = Command::RenameSet { set_id: demo.clone(), name: "Niedziela".into() };
    assert!(matches!(command(&mut remote, 2, Rev(0), rename).await, CmdOutcome::Applied { .. }));
    let outcome = command(&mut remote, 3, Rev(0), Command::DeleteSet { set_id: demo.clone() }).await;
    assert_eq!(outcome, CmdOutcome::Rejected { code: ErrorCode::SetOnScreen });
    command(&mut remote, 4, Rev(0), Command::NewSet { name: "Stary".into(), date: None }).await;
    let old = last_remote_state(&mut observer).await.active_set.unwrap().set_id;
    command(&mut remote, 5, Rev(0), Command::NewSet { name: "Następna".into(), date: None }).await;
    let outcome = command(&mut remote, 6, Rev(0), Command::DeleteSet { set_id: old.clone() }).await;
    assert!(matches!(outcome, CmdOutcome::Applied { .. }), "{outcome:?}");
    // One tap brings it back, in its place, and it is stored again.
    assert!(matches!(
        command(&mut remote, 60, Rev(0), Command::UndoDeleteSet).await,
        CmdOutcome::Applied { .. }
    ));
    let names: Vec<String> =
        last_remote_state(&mut observer).await.sets.into_iter().map(|set| set.name).collect();
    assert_eq!(names, ["Następna", "Stary", "Niedziela"]);
    let outcome = command(&mut remote, 61, Rev(0), Command::UndoDeleteSet).await;
    assert_eq!(outcome, CmdOutcome::Rejected { code: ErrorCode::NotFound }, "only once");
    drop((remote, observer));
    server.stop().await.unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    let mut observer = connect(&server, Role::Remote, "observer").await;
    let names: Vec<String> =
        next_remote_state(&mut observer).await.sets.into_iter().map(|set| set.name).collect();
    assert_eq!(names, ["Następna", "Stary", "Niedziela"], "the restored set is stored");
    let outcome = command(&mut remote, 62, Rev(0), Command::DeleteSet { set_id: old }).await;
    assert!(matches!(outcome, CmdOutcome::Applied { .. }), "{outcome:?}");
    let outcome = command(&mut remote, 7, Rev(0), Command::DeleteSet { set_id: "nope".into() }).await;
    assert_eq!(outcome, CmdOutcome::Rejected { code: ErrorCode::NotFound });
    let state = last_remote_state(&mut observer).await;
    let names: Vec<&str> = state.sets.iter().map(|set| set.name.as_str()).collect();
    assert_eq!(names, ["Następna", "Niedziela"], "newest first, the deleted one gone");
    drop((remote, observer));
    server.stop().await.unwrap();

    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    let state = next_remote_state(&mut remote).await;
    let names: Vec<&str> = state.sets.iter().map(|set| set.name.as_str()).collect();
    assert_eq!(names, ["Następna", "Niedziela"], "stored");
    server.stop().await.unwrap();
}
