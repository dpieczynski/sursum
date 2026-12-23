// SPDX-License-Identifier: GPL-3.0-or-later
//! Libraries travelling between devices: imports, merges, reviews and churches.

use sursum_protocol::{CmdOutcome, Command, Rev, Role};
use sursum_server::platform::FixedPlatform;
use sursum_server::{Config, RunningServer};
use tokio::net::TcpStream;

use crate::harness::{
    Socket, command, connect, http_get, http_post, http_post_bytes, last_remote_state, next_remote_state,
    remote_state_where, start, synthetic_png,
};

#[tokio::test]
async fn zip_upload_imports_songs_and_sets_into_the_running_library() {
    use std::io::Write as _;
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/opensong/Songs");
    let mut buffer = std::io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(&mut buffer);
    for name in ["Synthetic Basic", "Synthetic CP1250", "Synthetic Broken"] {
        writer.start_file(format!("Songs/{name}"), zip::write::SimpleFileOptions::default()).unwrap();
        writer.write_all(&std::fs::read(fixtures.join(name)).unwrap()).unwrap();
    }
    writer.start_file("Sets/Synthetic Sunday", zip::write::SimpleFileOptions::default()).unwrap();
    writer.write_all(&std::fs::read(fixtures.join("../Sets/Synthetic Sunday")).unwrap()).unwrap();
    writer.finish().unwrap();

    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "organist").await;
    next_remote_state(&mut remote).await;
    let report: sursum_protocol::ImportReport = serde_json::from_str(
        &http_post_bytes(&server, "/api/import/opensong?songbook=Test", buffer.get_ref()).await,
    )
    .unwrap();
    assert_eq!((report.inserted, report.failed, report.sets), (2, 1, 1), "{report:?}");
    // Waits for the snapshot after the import, not one that was already on the way.
    let state = remote_state_where(&mut remote, |state| state.sets.len() > 1).await;
    assert!(
        state.sets.iter().any(|set| set.name == "Syntetyczna niedziela" && set.items == 3),
        "{:?}",
        state.sets
    );
    let found: Vec<sursum_protocol::SongSummary> =
        serde_json::from_str(&http_get(&server, "/api/songs?q=windows%201250").await).unwrap();
    assert_eq!(found[0].title, "Syntetyczna pieśń w kodowaniu Windows-1250");
    assert!(dir.path().join("backups").read_dir().unwrap().count() >= 2, "startup and pre-import backups");
    server.stop().await.unwrap();
}

async fn http_get_bytes(server: &RunningServer, path: &str) -> Vec<u8> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let body_at = response.windows(4).position(|window| window == b"\r\n\r\n").unwrap() + 4;
    response.split_off(body_at)
}

#[tokio::test]
async fn library_file_moves_new_songs_to_another_device_after_a_dry_run() {
    use sursum_protocol::{MergeReport, SaveOutcome, SongDraft};
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let tulce = start(dir_a.path(), "boot-1").await;
    let gowarzewo = start(dir_b.path(), "boot-1").await;
    let draft = SongDraft {
        title: "Syntetyczna pieśń do scalenia".into(),
        lyrics: "[V1]\n Tylko w Tulcach".into(),
        ..SongDraft::default()
    };
    let saved: SaveOutcome = serde_json::from_str(
        &http_post(&tulce, "/api/songs/save", &serde_json::to_string(&draft).unwrap()).await,
    )
    .unwrap();
    assert!(matches!(saved, SaveOutcome::Saved { .. }), "{saved:?}");

    let bundle = http_get_bytes(&tulce, "/api/library/export").await;
    assert!(bundle.starts_with(b"PK"), "a ZIP file");

    let preview: MergeReport =
        serde_json::from_str(&http_post_bytes(&gowarzewo, "/api/library/merge?dry_run=true", &bundle).await)
            .unwrap();
    assert_eq!(preview.added, 1, "{preview:?}");
    assert!(preview.conflicts.is_empty(), "{preview:?}");
    let search = "/api/songs?q=do%20scalenia";
    let found: Vec<sursum_protocol::SongSummary> =
        serde_json::from_str(&http_get(&gowarzewo, search).await).unwrap();
    assert!(found.is_empty(), "a dry run writes nothing");

    let merged: MergeReport =
        serde_json::from_str(&http_post_bytes(&gowarzewo, "/api/library/merge", &bundle).await).unwrap();
    assert_eq!(merged, preview);
    let found: Vec<sursum_protocol::SongSummary> =
        serde_json::from_str(&http_get(&gowarzewo, search).await).unwrap();
    assert_eq!(found[0].title, "Syntetyczna pieśń do scalenia");

    let again: MergeReport =
        serde_json::from_str(&http_post_bytes(&gowarzewo, "/api/library/merge", &bundle).await).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "merging twice changes nothing: {again:?}");
    let rejected = http_post_bytes(&gowarzewo, "/api/library/merge", b"not a zip").await;
    assert!(serde_json::from_str::<MergeReport>(&rejected).is_err());
    tulce.stop().await.unwrap();
    gowarzewo.stop().await.unwrap();
}

#[tokio::test]
async fn pictures_of_sets_travel_in_the_library_file() {
    use sursum_protocol::{AssetId, MergeReport};
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let tulce = start(dir_a.path(), "boot-1").await;
    let gowarzewo = start(dir_b.path(), "boot-1").await;
    let png = &synthetic_png(b"synthetic poster");
    let id: AssetId = serde_json::from_str(&http_post_bytes(&tulce, "/api/assets", png).await).unwrap();
    let mut remote = connect(&tulce, Role::Remote, "organist").await;
    let add = Command::AddImage { title: "Plakat".into(), asset_id: id.clone() };
    assert!(matches!(command(&mut remote, 1, Rev(u32::MAX), add).await, CmdOutcome::Applied { .. }));

    let bundle = http_get_bytes(&tulce, "/api/library/export").await;
    let path = format!("/assets/{}", id.as_str());
    let preview: MergeReport =
        serde_json::from_str(&http_post_bytes(&gowarzewo, "/api/library/merge?dry_run=true", &bundle).await)
            .unwrap();
    assert_eq!(preview.pictures_added, 1, "{preview:?}");
    assert!(preview.sets_added >= 1, "{preview:?}");
    assert_ne!(http_get_bytes(&gowarzewo, &path).await, *png, "a dry run stores no picture");

    let merged: MergeReport =
        serde_json::from_str(&http_post_bytes(&gowarzewo, "/api/library/merge", &bundle).await).unwrap();
    assert_eq!(merged, preview);
    assert_eq!(http_get_bytes(&gowarzewo, &path).await, *png);
    let again: MergeReport =
        serde_json::from_str(&http_post_bytes(&gowarzewo, "/api/library/merge", &bundle).await).unwrap();
    assert_eq!((again.pictures_added, again.sets_added), (0, 0), "{again:?}");
    tulce.stop().await.unwrap();
    gowarzewo.stop().await.unwrap();
}

/// Saves `lyrics` over the version a song shows now, like the editor (load the draft, change it,
/// save on the loaded version).
async fn edit_song(server: &RunningServer, song_id: &sursum_protocol::SongId, lyrics: &str) {
    use sursum_protocol::{SaveOutcome, SongDraft};
    let path = format!("/api/songs/{}/draft", song_id.as_str());
    let mut draft: SongDraft = serde_json::from_str(&http_get(server, &path).await).unwrap();
    draft.lyrics = lyrics.to_owned();
    let saved: SaveOutcome = serde_json::from_str(
        &http_post(server, "/api/songs/save", &serde_json::to_string(&draft).unwrap()).await,
    )
    .unwrap();
    assert!(matches!(saved, SaveOutcome::Saved { .. }), "{saved:?}");
}

#[tokio::test]
async fn a_song_changed_in_two_places_waits_for_review_until_one_version_is_kept() {
    use sursum_protocol::{KeepVersion, MergeReport, SaveOutcome, SongDraft, SongSummary, SongVersions};
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let tulce = start(dir_a.path(), "boot-1").await;
    let gowarzewo = start(dir_b.path(), "boot-1").await;
    let draft = SongDraft {
        title: "Pieśń wspólna".into(),
        number: Some("12".into()),
        lyrics: "[V1]\n Wspólna".into(),
        ..SongDraft::default()
    };
    let SaveOutcome::Saved { song_id, .. } = serde_json::from_str(
        &http_post(&tulce, "/api/songs/save", &serde_json::to_string(&draft).unwrap()).await,
    )
    .unwrap() else {
        panic!("not saved")
    };
    http_post_bytes(&gowarzewo, "/api/library/merge", &http_get_bytes(&tulce, "/api/library/export").await)
        .await;
    edit_song(&tulce, &song_id, "[V1]\n Z Tulec").await;
    edit_song(&tulce, &song_id, "[V1]\n Z Tulec, druga poprawka").await;
    edit_song(&gowarzewo, &song_id, "[V1]\n Z Gowarzewa").await;

    let file = http_get_bytes(&gowarzewo, "/api/library/export").await;
    let merged: MergeReport =
        serde_json::from_str(&http_post_bytes(&tulce, "/api/library/merge", &file).await).unwrap();
    assert_eq!(merged.conflicts, ["Pieśń wspólna"], "{merged:?}");
    let mut remote = connect(&tulce, Role::Remote, "organist").await;
    assert_eq!(next_remote_state(&mut remote).await.songs_to_review, 1);

    let listed: Vec<SongSummary> =
        serde_json::from_str(&http_get(&tulce, "/api/songs/review").await).unwrap();
    assert!(listed.len() == 1 && listed[0].review, "{listed:?}");
    let found: Vec<SongSummary> =
        serde_json::from_str(&http_get(&tulce, "/api/songs?q=wspolna").await).unwrap();
    assert!(found[0].review, "the search marks it too");

    let path = format!("/api/songs/{}/versions", song_id.as_str());
    let versions: SongVersions = serde_json::from_str(&http_get(&tulce, &path).await).unwrap();
    assert_eq!(versions.versions.len(), 2);
    assert!(versions.versions[0].shown && versions.versions[0].lyrics.contains("druga poprawka"));
    let other = versions.versions[1].clone();
    assert!(other.lyrics.contains("Gowarzewa"), "{other:?}");
    assert_eq!(other.number.as_deref(), Some("12"), "every field the editor saves is compared");

    // "Zostaw tę" on the other version: it becomes the text everywhere once the file travels.
    let keep = serde_json::to_string(&KeepVersion { version: other.version.clone() }).unwrap();
    let kept: SaveOutcome = serde_json::from_str(
        &http_post(&tulce, &format!("/api/songs/{}/keep", song_id.as_str()), &keep).await,
    )
    .unwrap();
    assert!(matches!(kept, SaveOutcome::Saved { .. }), "{kept:?}");
    let again: SaveOutcome = serde_json::from_str(
        &http_post(&tulce, &format!("/api/songs/{}/keep", song_id.as_str()), &keep).await,
    )
    .unwrap();
    assert_eq!(again, SaveOutcome::Conflict, "that version was just replaced");
    let listed: Vec<SongSummary> =
        serde_json::from_str(&http_get(&tulce, "/api/songs/review").await).unwrap();
    assert!(listed.is_empty());

    let file = http_get_bytes(&tulce, "/api/library/export").await;
    http_post_bytes(&gowarzewo, "/api/library/merge", &file).await;
    let path = format!("/api/songs/{}/draft", song_id.as_str());
    let shown: SongDraft = serde_json::from_str(&http_get(&gowarzewo, &path).await).unwrap();
    assert!(shown.lyrics.contains("Z Gowarzewa"), "{shown:?}");
    let listed: Vec<SongSummary> =
        serde_json::from_str(&http_get(&gowarzewo, "/api/songs/review").await).unwrap();
    assert!(listed.is_empty(), "the review ended in both churches");
    tulce.stop().await.unwrap();
    gowarzewo.stop().await.unwrap();
}

/// Adds a pause titled `title` to the active set.
async fn add_pause(socket: &mut Socket, seq: u32, title: &str) {
    let outcome = command(socket, seq, Rev(u32::MAX), Command::AddBlank { title: title.into() }).await;
    assert!(matches!(outcome, CmdOutcome::Applied { .. }), "{outcome:?}");
}

fn titles(state: &sursum_protocol::RemoteState) -> Vec<String> {
    state.active_set.as_ref().unwrap().items.iter().map(|item| item.title.clone()).collect()
}

#[tokio::test]
async fn a_set_changed_in_two_places_is_reviewed_with_an_item_added_from_the_other_version() {
    use sursum_protocol::{MergeReport, SetVersions};
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let tulce = start(dir_a.path(), "boot-1").await;
    let gowarzewo = start(dir_b.path(), "boot-1").await;
    let mut organist = connect(&tulce, Role::Remote, "organist").await;
    let new = Command::NewSet { name: "Niedziela".into(), date: Some("2026-11-22".into()) };
    assert!(matches!(command(&mut organist, 1, Rev(u32::MAX), new).await, CmdOutcome::Applied { .. }));
    add_pause(&mut organist, 2, "Wejście").await;
    let set_id = last_remote_state(&mut organist).await.active_set.unwrap().set_id;
    http_post_bytes(&gowarzewo, "/api/library/merge", &http_get_bytes(&tulce, "/api/library/export").await)
        .await;

    // At home one change, in the church two: the church's version is shown.
    let mut home = connect(&gowarzewo, Role::Remote, "home").await;
    let activate = Command::ActivateSet { set_id: set_id.clone() };
    assert!(matches!(command(&mut home, 1, Rev(u32::MAX), activate).await, CmdOutcome::Applied { .. }));
    add_pause(&mut home, 2, "Z domu").await;
    add_pause(&mut organist, 3, "Z kościoła 1").await;
    add_pause(&mut organist, 4, "Z kościoła 2").await;
    let file = http_get_bytes(&gowarzewo, "/api/library/export").await;
    let merged: MergeReport =
        serde_json::from_str(&http_post_bytes(&tulce, "/api/library/merge", &file).await).unwrap();
    assert_eq!(merged.sets_to_review, ["Niedziela"], "{merged:?}");
    let state = last_remote_state(&mut organist).await;
    assert!(state.active_set.as_ref().unwrap().review);
    assert!(state.sets.iter().any(|set| set.set_id == set_id && set.review));
    assert_eq!(titles(&state), ["Wejście", "Z kościoła 1", "Z kościoła 2"]);

    let path = format!("/api/sets/{}/versions", set_id.as_str());
    let versions: SetVersions = serde_json::from_str(&http_get(&tulce, &path).await).unwrap();
    assert_eq!(versions.versions.len(), 2);
    let (shown, other) = (&versions.versions[0], &versions.versions[1]);
    assert!(shown.shown && !other.shown);
    let from_home = other.items.iter().find(|item| item.title == "Z domu").unwrap();
    assert!(from_home.missing_elsewhere);
    assert!(!other.items[0].missing_elsewhere, "both have the first item");

    // "Zostaw tę" on the shown version, with "Dodaj" on the item from home.
    let keep = Command::KeepSetVersion {
        set_id: set_id.clone(),
        version: shown.version.clone(),
        add: vec![from_home.item_id.clone()],
    };
    assert!(matches!(
        command(&mut organist, 5, Rev(u32::MAX), keep.clone()).await,
        CmdOutcome::Applied { .. }
    ));
    let state = last_remote_state(&mut organist).await;
    assert_eq!(titles(&state), ["Wejście", "Z domu", "Z kościoła 1", "Z kościoła 2"]);
    assert!(!state.active_set.as_ref().unwrap().review);
    let again = command(&mut organist, 6, Rev(u32::MAX), keep).await;
    assert_eq!(again, CmdOutcome::Rejected { code: sursum_protocol::ErrorCode::NotFound });

    // The reviewed set travels like any change; the review ends at home too.
    http_post_bytes(&gowarzewo, "/api/library/merge", &http_get_bytes(&tulce, "/api/library/export").await)
        .await;
    let state = last_remote_state(&mut home).await;
    assert_eq!(titles(&state), ["Wejście", "Z domu", "Z kościoła 1", "Z kościoła 2"]);
    assert!(!state.active_set.as_ref().unwrap().review);
    tulce.stop().await.unwrap();
    gowarzewo.stop().await.unwrap();
}

#[tokio::test]
async fn the_desktop_program_prepares_a_set_for_the_church_chosen_and_it_reaches_that_church() {
    use sursum_protocol::Installation;
    let (dir_a, dir_b, dir_c) =
        (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let tulce = start(dir_a.path(), "boot-1").await;
    let gowarzewo = start(dir_b.path(), "boot-1").await;
    let mut config = Config::with_data_dir(dir_c.path());
    config.listen = "127.0.0.1:0".parse().unwrap();
    config.access = sursum_server::auth::AccessMode::Local;
    config.installation = Installation::Library;
    let home = sursum_server::start(config, &FixedPlatform(None)).await.unwrap();

    let mut tulce_remote = connect(&tulce, Role::Remote, "organist").await;
    let name = Command::NameChurch { name: "Tulce".into() };
    assert!(matches!(command(&mut tulce_remote, 1, Rev(u32::MAX), name).await, CmdOutcome::Applied { .. }));
    let mut gowarzewo_remote = connect(&gowarzewo, Role::Remote, "organist").await;
    let name = Command::NameChurch { name: "Gowarzewo".into() };
    assert!(matches!(
        command(&mut gowarzewo_remote, 1, Rev(u32::MAX), name).await,
        CmdOutcome::Applied { .. }
    ));
    for church in [&tulce, &gowarzewo] {
        http_post_bytes(&home, "/api/library/merge", &http_get_bytes(church, "/api/library/export").await)
            .await;
    }

    // At home: every set until a church is chosen, then that church's sets only.
    let mut desk = connect(&home, Role::Remote, "desk").await;
    let state = last_remote_state(&mut desk).await;
    assert!(state.church.is_none());
    assert_eq!(state.churches.len(), 2);
    let all = state.sets.len();
    let gowarzewo_id =
        state.churches.iter().find(|church| church.name == "Gowarzewo").unwrap().church_id.clone();
    let choose = Command::UseChurch { church_id: gowarzewo_id };
    assert!(matches!(command(&mut desk, 1, Rev(u32::MAX), choose).await, CmdOutcome::Applied { .. }));
    let state = last_remote_state(&mut desk).await;
    assert_eq!(state.church.as_ref().map(|church| church.name.as_str()), Some("Gowarzewo"));
    assert!(state.sets.len() < all, "Tulce's sets are not listed: {:?}", state.sets);
    let new = Command::NewSet { name: "Adwent".into(), date: Some("2026-11-29".into()) };
    assert!(matches!(command(&mut desk, 2, Rev(u32::MAX), new).await, CmdOutcome::Applied { .. }));

    // The file brings it to Gowarzewo, which shows it, and to Tulce, which keeps it hidden.
    let file = http_get_bytes(&home, "/api/library/export").await;
    for church in [&gowarzewo, &tulce] {
        http_post_bytes(church, "/api/library/merge", &file).await;
    }
    let names = |state: &sursum_protocol::RemoteState| -> Vec<String> {
        state.sets.iter().map(|set| set.name.clone()).collect()
    };
    assert!(names(&last_remote_state(&mut gowarzewo_remote).await).contains(&"Adwent".to_owned()));
    assert!(!names(&last_remote_state(&mut tulce_remote).await).contains(&"Adwent".to_owned()));
    for server in [tulce, gowarzewo, home] {
        server.stop().await.unwrap();
    }
}
