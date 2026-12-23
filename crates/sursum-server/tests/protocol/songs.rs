// SPDX-License-Identifier: GPL-3.0-or-later
//! Searching, editing and deleting songs.

use sursum_protocol::{CmdOutcome, Command, Rev, Role};

use crate::harness::{command, connect, http_get, http_post, next_remote_state, next_screen_state, start};

#[tokio::test]
async fn search_ignores_diacritics_and_ranks_numbers_first() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let results: Vec<sursum_protocol::SongSummary> =
        serde_json::from_str(&http_get(&server, "/api/songs?q=wstaja%20zorze").await).unwrap();
    assert_eq!(results[0].title, "Kiedy ranne wstają zorze");
    let by_number: Vec<sursum_protocol::SongSummary> =
        serde_json::from_str(&http_get(&server, "/api/songs?q=1").await).unwrap();
    assert_eq!(by_number[0].number.as_deref(), Some("1"));
    server.stop().await.unwrap();
}

#[tokio::test]
async fn editor_creates_edits_detects_conflicts_and_validates() {
    use sursum_protocol::{DraftPreview, SaveOutcome, SongDraft};
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let draft = SongDraft {
        title: "Pieśń z edytora".into(),
        number: Some("777".into()),
        presentation: "V1 C".into(),
        lyrics: "[V1]\n Pierwsza zwrotka\n[C]\n Refren".into(),
        ..SongDraft::default()
    };
    let preview: DraftPreview = serde_json::from_str(
        &http_post(&server, "/api/songs/preview", &serde_json::to_string(&draft).unwrap()).await,
    )
    .unwrap();
    assert_eq!(preview.deck.slides.len(), 2);

    let saved: SaveOutcome = serde_json::from_str(
        &http_post(&server, "/api/songs/save", &serde_json::to_string(&draft).unwrap()).await,
    )
    .unwrap();
    let SaveOutcome::Saved { song_id, version: first } = saved else { panic!("{saved:?}") };

    let found: Vec<sursum_protocol::SongSummary> =
        serde_json::from_str(&http_get(&server, "/api/songs?q=777").await).unwrap();
    assert_eq!(found[0].song_id, song_id);

    let mut edited: SongDraft =
        serde_json::from_str(&http_get(&server, &format!("/api/songs/{}/draft", song_id.as_str())).await)
            .unwrap();
    assert_eq!(edited.base_version.as_deref(), Some(first.as_str()));
    edited.lyrics.push_str("\n druga linia refrenu");
    let saved: SaveOutcome = serde_json::from_str(
        &http_post(&server, "/api/songs/save", &serde_json::to_string(&edited).unwrap()).await,
    )
    .unwrap();
    let SaveOutcome::Saved { song_id: same, version: second } = saved else { panic!("{saved:?}") };
    assert_eq!(same, song_id);
    assert_ne!(second, first);

    // A second editor still holding the first version must not overwrite the second.
    let stale: SaveOutcome = serde_json::from_str(
        &http_post(&server, "/api/songs/save", &serde_json::to_string(&edited).unwrap()).await,
    )
    .unwrap();
    assert_eq!(stale, SaveOutcome::Conflict);

    let empty = SongDraft { title: "Pusta".into(), ..SongDraft::default() };
    let invalid: SaveOutcome = serde_json::from_str(
        &http_post(&server, "/api/songs/save", &serde_json::to_string(&empty).unwrap()).await,
    )
    .unwrap();
    assert!(matches!(invalid, SaveOutcome::Invalid { .. }));
    server.stop().await.unwrap();
}

#[tokio::test]
async fn a_deleted_song_leaves_search_but_not_the_screen() {
    use sursum_protocol::SongSummary;
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "boot-1").await;
    let mut remote = connect(&server, Role::Remote, "admin").await;
    let mut screen = connect(&server, Role::Screen, "screen").await;
    next_screen_state(&mut screen).await;
    command(&mut remote, 1, Rev(u32::MAX), Command::GoToItemNumber { number: 1 }).await;
    let shown = next_screen_state(&mut screen).await.live.unwrap();

    let found: Vec<SongSummary> =
        serde_json::from_str(&http_get(&server, "/api/songs?q=zorze").await).unwrap();
    let song_id = found[0].song_id.clone();
    let outcome =
        command(&mut remote, 2, Rev(u32::MAX), Command::DeleteSong { song_id: song_id.clone() }).await;
    assert!(matches!(outcome, CmdOutcome::Applied { .. }), "{outcome:?}");
    let found: Vec<SongSummary> =
        serde_json::from_str(&http_get(&server, "/api/songs?q=zorze").await).unwrap();
    assert!(found.is_empty(), "gone from search");
    let again = command(&mut remote, 3, Rev(u32::MAX), Command::DeleteSong { song_id }).await;
    assert!(matches!(again, CmdOutcome::Rejected { .. }));
    // A fresh remote gets the current snapshot: the set item says its song is gone.
    let mut fresh = connect(&server, Role::Remote, "sacristan").await;
    let items = next_remote_state(&mut fresh).await.active_set.unwrap().items;
    assert_eq!(items[0].kind, sursum_protocol::SetItemKind::MissingSong);
    assert_eq!(items[1].kind, sursum_protocol::SetItemKind::Song);
    // The screen keeps the frozen deck that was live (ADR 0005).
    let state = next_screen_state(&mut screen).await;
    assert_eq!(state.live.unwrap().deck.deck_id, shown.deck.deck_id);
    server.stop().await.unwrap();
}
