// SPDX-License-Identifier: GPL-3.0-or-later
//! The JSON wire format, pinned with snapshots. A screen may run old code until it reloads after
//! a server update, so any change here must be deliberate: review the snapshot diff and bump
//! `PROTOCOL_VERSION` if old clients would misread the new format.

use sursum_protocol::*;

fn sample_deck() -> Deck {
    Deck {
        deck_id: DeckId::from("0123456789abcdef"),
        fit_group: "0123456789abcdef".to_owned(),
        item_id: ItemId::from("item-1"),
        title: "Kiedy ranne wstają zorze".to_owned(),
        slides: vec![
            Slide {
                key: SlideKey::from("v1#0@0"),
                part: SlidePart::Section {
                    section: SectionName {
                        kind: SectionKind::Verse,
                        number: Some(1),
                        suffix: None,
                        label: None,
                    },
                    piece: 0,
                },
                body: SlideBody::Lyrics { lines: vec!["Kiedy ranne wstają zorze,".to_owned()] },
            },
            Slide {
                key: SlideKey::from("o1#1@0"),
                part: SlidePart::Section {
                    section: SectionName {
                        kind: SectionKind::Other,
                        number: Some(1),
                        suffix: None,
                        label: Some("Alleluja".to_owned()),
                    },
                    piece: 1,
                },
                body: SlideBody::Lyrics { lines: vec!["Alleluja".to_owned()] },
            },
            Slide {
                key: SlideKey::from("t#0"),
                part: SlidePart::Page { number: 1 },
                body: SlideBody::Text { title: None, lines: vec!["Ogłoszenie".to_owned()] },
            },
            Slide {
                key: SlideKey::from("img#0"),
                part: SlidePart::Picture,
                body: SlideBody::Image { asset_id: AssetId::from("0f0f.png") },
            },
            Slide {
                key: SlideKey::from("blank#0"),
                part: SlidePart::Pause,
                body: SlideBody::Text { title: None, lines: vec![] },
            },
        ],
    }
}

fn sample_screen() -> ScreenState {
    ScreenState {
        rev: Rev(7),
        live: Some(LiveSlide { deck: sample_deck(), slide_index: 0, gap: false }),
        upcoming: None,
        overlay: Overlay::Black,
        transition_ms: 250,
        layout: ScreenLayout {
            content: Rect::new(600, 48, 1272, 984),
            masks: vec![Rect::new(0, 0, 600, 1080)],
        },
        calibration: None,
        logo: Some(AssetId::from("0f0f.png")),
    }
}

fn sample_profile() -> ScreenProfile {
    ScreenProfile {
        safe_area: Insets::uniform(48),
        exclusions: vec![ExclusionZone {
            name: "Strefa 1".into(),
            rect: Rect::new(0, 0, 600, 1080),
            mask: MaskMode::Black,
        }],
    }
}

fn sample_client_messages() -> Vec<ClientMsg> {
    vec![
        ClientMsg::Hello {
            protocol: PROTOCOL_VERSION,
            role: Role::Remote,
            client_id: ClientId::from("c1"),
            build_id: "b".into(),
        },
        ClientMsg::Cmd { seq: 3, base_rev: Rev(7), cmd: Command::Next },
        ClientMsg::Cmd {
            seq: 4,
            base_rev: Rev(7),
            cmd: Command::GoTo { item_id: ItemId::from("item-2"), slide_index: 1 },
        },
        ClientMsg::Cmd { seq: 5, base_rev: Rev(7), cmd: Command::SetOverlay { overlay: Overlay::Logo } },
        ClientMsg::Cmd {
            seq: 6,
            base_rev: Rev(7),
            cmd: Command::SetScreenProfile { profile: sample_profile() },
        },
        ClientMsg::Cmd { seq: 7, base_rev: Rev(7), cmd: Command::Calibrate { on: true } },
        ClientMsg::Cmd {
            seq: 8,
            base_rev: Rev(7),
            cmd: Command::RenameSet { set_id: SetId::from("set"), name: "Niedziela".into() },
        },
        ClientMsg::Cmd { seq: 9, base_rev: Rev(7), cmd: Command::DeleteSet { set_id: SetId::from("old") } },
        ClientMsg::Cmd { seq: 10, base_rev: Rev(7), cmd: Command::UndoDeleteSet },
        ClientMsg::Cmd { seq: 16, base_rev: Rev(7), cmd: Command::UndoRemoveLogo },
        ClientMsg::Cmd {
            seq: 10,
            base_rev: Rev(7),
            cmd: Command::SetEndOfItem { mode: EndOfItem::Continue },
        },
        ClientMsg::Cmd { seq: 11, base_rev: Rev(7), cmd: Command::NameChurch { name: "Tulce".into() } },
        ClientMsg::Cmd {
            seq: 13,
            base_rev: Rev(7),
            cmd: Command::CopySet {
                set_id: SetId::from("set"),
                name: "Niedziela".into(),
                date: Some("2026-11-29".into()),
                church: None,
            },
        },
        ClientMsg::Cmd {
            seq: 15,
            base_rev: Rev(7),
            cmd: Command::KeepSetVersion {
                set_id: SetId::from("set"),
                version: "ab".repeat(32),
                add: vec![ItemId::from("item-2")],
            },
        },
        ClientMsg::Cmd {
            seq: 14,
            base_rev: Rev(7),
            cmd: Command::DateSet { set_id: SetId::from("set"), date: Some("2026-11-22T10:00".into()) },
        },
        ClientMsg::Cmd {
            seq: 12,
            base_rev: Rev(7),
            cmd: Command::UseChurch { church_id: ChurchId::from("church-0123456789abcdef") },
        },
        ClientMsg::Ping,
    ]
}

#[test]
fn client_messages() {
    insta::assert_json_snapshot!(sample_client_messages());
}

#[test]
fn server_messages() {
    let messages = vec![
        ServerMsg::Welcome { protocol: PROTOCOL_VERSION, build_id: "b".into() },
        ServerMsg::Screen { state: sample_screen() },
        ServerMsg::Remote { state: sample_remote_state() },
        ServerMsg::CmdResult { seq: 2, outcome: CmdOutcome::Applied { rev: Rev(8) } },
        ServerMsg::CmdResult { seq: 3, outcome: CmdOutcome::Stale { rev: Rev(8) } },
        ServerMsg::CmdResult { seq: 4, outcome: CmdOutcome::Rejected { code: ErrorCode::NotFound } },
        ServerMsg::Pong,
    ];
    insta::assert_json_snapshot!(messages);
}

fn sample_remote_state() -> RemoteState {
    RemoteState {
        rev: Rev(7),
        program: sample_screen(),
        next: Some(LiveSlide { deck: sample_deck(), slide_index: 0, gap: true }),
        active_set: Some(SetView {
            set_id: SetId::from("set"),
            name: "Msza".into(),
            items: vec![SetItemView {
                item_id: ItemId::from("item-1"),
                number: 1,
                title: "Pieśń".into(),
                kind: SetItemKind::Song,
                song_id: Some(SongId::from("song-1")),
                song_number: Some("123".into()),
            }],
            date: Some("2026-11-22T10:00".into()),
            review: true,
        }),
        sets: vec![SetSummary {
            set_id: SetId::from("set"),
            name: "Msza".into(),
            items: 1,
            date: Some("2026-11-22T10:00".into()),
            review: true,
        }],
        can_undo: false,
        display_power: DisplayPowerState::Unavailable { reason: "not_configured".into() },
        screen_profile: sample_profile(),
        screen_connected: true,
        next_step: NextStep::Gap,
        end_of_item: EndOfItem::Gap,
        songs_to_review: 2,
        church: Some(ChurchView {
            church_id: ChurchId::from("church-0123456789abcdef"),
            name: "Tulce".into(),
        }),
        churches: vec![
            ChurchView { church_id: ChurchId::from("church-fedcba9876543210"), name: "Gowarzewo".into() },
            ChurchView { church_id: ChurchId::from("church-0123456789abcdef"), name: "Tulce".into() },
        ],
    }
}

#[test]
fn remote_state() {
    insta::assert_json_snapshot!(sample_remote_state());
}

#[test]
fn messages_round_trip() {
    let message = ServerMsg::Screen { state: sample_screen() };
    let json = serde_json::to_string(&message).unwrap();
    assert_eq!(serde_json::from_str::<ServerMsg>(&json).unwrap(), message);
}

#[test]
fn merge_report() {
    let report = sursum_protocol::MergeReport {
        added: 2,
        updated: 1,
        unchanged: 40,
        kept_local: 1,
        deleted: 1,
        conflicts: vec!["Pieśń zmieniona w obu kościołach".into()],
        sets_added: 1,
        sets_updated: 2,
        sets_to_review: vec!["Niedziela, suma".into()],
        other_church_sets: 3,
        pictures_added: 1,
    };
    insta::assert_json_snapshot!(report);
}

/// An OpenSong import's report: problems are codes with data, worded by the remote (every
/// code once).
#[test]
fn import_report() {
    let problem = |file: &str, line, code| ImportProblem { file: file.into(), line, code };
    let report = ImportReport {
        inserted: 3,
        updated: 1,
        unchanged: 0,
        failed: 1,
        sets: 1,
        to_review: vec!["Pieśń poprawiona w sursum".into()],
        problems: vec![
            problem("Barka", Some(3), ImportProblemCode::DuplicateSection { section: "V1".into() }),
            problem("Barka", Some(5), ImportProblemCode::UnexpectedLineStart { character: '/' }),
            problem("Uszkodzona", None, ImportProblemCode::InvalidXml { detail: "unexpected end".into() }),
            problem("Sets/Niedziela", None, ImportProblemCode::SongNotFound { song: "Pieśń".into() }),
            problem(
                "Sets/Niedziela",
                None,
                ImportProblemCode::AmbiguousSong { song: "Barka".into(), count: 2, used: "Barka".into() },
            ),
            problem(
                "Sets/Niedziela",
                None,
                ImportProblemCode::UnsupportedGroup { group: "Obrazek".into(), group_type: "image".into() },
            ),
            problem("", None, ImportProblemCode::StorageFailed),
            problem("Barka", Some(1), ImportProblemCode::LinesBeforeFirstSection),
            problem("Barka", None, ImportProblemCode::UnknownSectionInOrder { section: "V9".into() }),
            problem("Stara", None, ImportProblemCode::AssumedWindows1250),
            problem("Stara", None, ImportProblemCode::InvalidBytes),
            problem("Stara", None, ImportProblemCode::RepeatedElement { element: "title".into() }),
            problem("Bez tytułu", None, ImportProblemCode::TitleFromFileName),
            problem("Pusta", None, ImportProblemCode::NoLyrics),
            problem("notatka.txt", None, ImportProblemCode::NotOpenSong),
            problem(
                "Zablokowana",
                None,
                ImportProblemCode::Unreadable { detail: "permission denied".into() },
            ),
            problem("Sets/Niedziela", None, ImportProblemCode::EmptyGroup { group: "Pusta".into() }),
            problem(
                "Sets/Niedziela",
                None,
                ImportProblemCode::UnknownSectionInSetOrder { song: "Barka".into(), section: "V9".into() },
            ),
        ],
    };
    insta::assert_json_snapshot!(report);
}

/// Pairing and first setup go over REST; old remotes must still read the session (new fields
/// default to false).
#[test]
fn pairing() {
    use sursum_protocol::{Installation, PairOutcome, SessionInfo};
    let session = SessionInfo {
        pin_required: false,
        paired: false,
        setup_needed: true,
        installation: Installation::Screen,
    };
    let paired = SessionInfo {
        pin_required: true,
        paired: true,
        setup_needed: false,
        installation: Installation::Screen,
    };
    let library = SessionInfo {
        pin_required: false,
        paired: true,
        setup_needed: false,
        installation: Installation::Library,
    };
    let outcomes = [
        PairOutcome::Paired,
        PairOutcome::WrongPin,
        PairOutcome::InvalidPin,
        PairOutcome::AlreadySet,
        PairOutcome::ChurchMissing,
        PairOutcome::Locked { retry_after_s: 30 },
    ];
    insta::assert_json_snapshot!((session, paired, library, outcomes));
    let old: SessionInfo = serde_json::from_str(r#"{"pin_required":true,"paired":false}"#).unwrap();
    assert!(!old.setup_needed && old.installation == Installation::Screen);
}

/// Updates go over REST. The remote that uploads an update reloads into the new build, so these
/// only have to stay readable within one release.
#[test]
fn update() {
    let status = UpdateStatus {
        build: "v0.1.0-34-g980afa5".into(),
        system: Some(SystemStatus {
            version: "v0.1.0-34-g980afa5".into(),
            on_trial: false,
            installing: false,
            target: None,
            last: Some(LastSystemUpdate::RolledBack {
                failed: "v0.1.0-40-g1a2b3c4".into(),
                database_restored: true,
            }),
            can_install: true,
        }),
    };
    let outcomes = [
        InstallOutcome::Installed { version: "v0.2.0".into() },
        InstallOutcome::Refused { reason: InstallRefusal::BadBundle },
    ];
    let committed = LastSystemUpdate::Committed { version: "v0.2.0".into() };
    insta::assert_json_snapshot!((status, committed, outcomes));
    let old: LastSystemUpdate = serde_json::from_str(r#"{"outcome":"rolled_back","failed":"v1"}"#).unwrap();
    assert_eq!(old, LastSystemUpdate::RolledBack { failed: "v1".into(), database_restored: false });
}

#[test]
fn backup() {
    let summary = BackupSummary {
        created_unix: 1_795_000_000,
        build: "0.2.0".into(),
        songs: 254,
        sets: 12,
        pictures: 3,
    };
    let outcomes = [
        RestoreOutcome::Restored { summary },
        RestoreOutcome::Refused { reason: RestoreRefusal::NewerVersion },
        RestoreOutcome::Refused { reason: RestoreRefusal::OlderVersion },
    ];
    insta::assert_json_snapshot!(outcomes);
}

#[test]
fn picture_cleanup() {
    insta::assert_json_snapshot!((
        PictureCleanupRequest { dry_run: true },
        PictureCleanup { pictures: 12, bytes: 36_700_160 }
    ));
}

/// The review of songs changed in two places (ADR 0025) goes over REST.
#[test]
fn song_review() {
    let summary = SongSummary {
        song_id: SongId::from("song-1"),
        title: "Pieśń".into(),
        number: Some("12".into()),
        first_line: "Pierwsza linia".into(),
        review: true,
    };
    let versions = SongVersions {
        song_id: SongId::from("song-1"),
        versions: vec![SongVersionView {
            version: "ab".repeat(32),
            shown: true,
            title: "Pieśń".into(),
            number: Some("12".into()),
            presentation: "V1 C V1".into(),
            lyrics: "[V1]\nPierwsza linia".into(),
        }],
    };
    insta::assert_json_snapshot!((summary, versions, KeepVersion { version: "cd".repeat(32) }));
    let old: SongSummary =
        serde_json::from_str(r#"{"song_id":"s","title":"t","number":null,"first_line":"f"}"#).unwrap();
    assert!(!old.review);
}

/// A set changed in two places, as the comparison screen gets it.
#[test]
fn set_review() {
    let versions = SetVersions {
        set_id: SetId::from("set"),
        versions: vec![SetVersionView {
            version: "ab".repeat(32),
            shown: true,
            name: "Niedziela".into(),
            date: Some("2026-11-22".into()),
            items: vec![SetVersionItem {
                item_id: ItemId::from("item-1"),
                title: "Pieśń".into(),
                kind: SetItemKind::Song,
                song_number: Some("12".into()),
                missing_elsewhere: true,
            }],
        }],
    };
    insta::assert_json_snapshot!(versions);
}

/// Commands that `client_messages` does not show in their envelope. Together the two lists hold
/// every `Command` variant (checked by `every_command_is_pinned`).
fn sample_commands() -> Vec<Command> {
    vec![
        Command::Prev,
        Command::NextItem,
        Command::PrevItem,
        Command::GoToItemNumber { number: 3 },
        Command::GoToSlide { slide_index: 2 },
        Command::ToggleBlack,
        Command::ShowNow { song_id: SongId::from("song-1") },
        Command::AddSong { song_id: SongId::from("song-1") },
        Command::AddText { title: "Ogłoszenia".into(), text: "Pierwsza strona\n\nDruga strona".into() },
        Command::AddImage { title: "Plakat".into(), asset_id: AssetId::from("0f0f.png") },
        Command::AddBlank { title: "Kazanie".into() },
        Command::RemoveItem { item_id: ItemId::from("item-2") },
        Command::MoveItem { item_id: ItemId::from("item-2"), to_index: 0 },
        Command::UndoRemove,
        Command::NewSet { name: "Niedziela".into(), date: Some("2026-11-29".into()) },
        Command::ActivateSet { set_id: SetId::from("set") },
        Command::DeleteSong { song_id: SongId::from("song-1") },
        Command::SetLogo { asset_id: Some(AssetId::from("0f0f.png")) },
        Command::SetLogo { asset_id: None },
        Command::DisplayPower { action: PowerAction::On },
        Command::DisplayPower { action: PowerAction::Standby },
    ]
}

#[test]
fn commands() {
    insta::assert_json_snapshot!(sample_commands());
}

/// The wire name of a command. The match has no wildcard, so a new variant does not compile
/// until it is named here, and `every_command_is_pinned` then asks for a sample of it.
fn command_name(cmd: &Command) -> &'static str {
    match cmd {
        Command::Next => "next",
        Command::Prev => "prev",
        Command::NextItem => "next_item",
        Command::PrevItem => "prev_item",
        Command::GoTo { .. } => "go_to",
        Command::GoToItemNumber { .. } => "go_to_item_number",
        Command::GoToSlide { .. } => "go_to_slide",
        Command::SetOverlay { .. } => "set_overlay",
        Command::ToggleBlack => "toggle_black",
        Command::ShowNow { .. } => "show_now",
        Command::AddSong { .. } => "add_song",
        Command::AddText { .. } => "add_text",
        Command::AddImage { .. } => "add_image",
        Command::AddBlank { .. } => "add_blank",
        Command::RemoveItem { .. } => "remove_item",
        Command::MoveItem { .. } => "move_item",
        Command::UndoRemove => "undo_remove",
        Command::NewSet { .. } => "new_set",
        Command::DateSet { .. } => "date_set",
        Command::CopySet { .. } => "copy_set",
        Command::ActivateSet { .. } => "activate_set",
        Command::RenameSet { .. } => "rename_set",
        Command::DeleteSet { .. } => "delete_set",
        Command::UndoDeleteSet => "undo_delete_set",
        Command::KeepSetVersion { .. } => "keep_set_version",
        Command::SetEndOfItem { .. } => "set_end_of_item",
        Command::SetScreenProfile { .. } => "set_screen_profile",
        Command::Calibrate { .. } => "calibrate",
        Command::DeleteSong { .. } => "delete_song",
        Command::NameChurch { .. } => "name_church",
        Command::UseChurch { .. } => "use_church",
        Command::SetLogo { .. } => "set_logo",
        Command::UndoRemoveLogo => "undo_remove_logo",
        Command::DisplayPower { .. } => "display_power",
    }
}

/// Number of arms in `command_name`; raise it together with a new arm.
const COMMAND_VARIANTS: usize = 34;

#[test]
fn every_command_is_pinned() {
    let in_envelopes = sample_client_messages().into_iter().filter_map(|message| match message {
        ClientMsg::Cmd { cmd, .. } => Some(cmd),
        _ => None,
    });
    let pinned: Vec<Command> = in_envelopes.chain(sample_commands()).collect();
    for cmd in &pinned {
        // The name in `command_name` is the one on the wire.
        let json = serde_json::to_value(cmd).unwrap();
        assert_eq!(json["cmd"], command_name(cmd), "{cmd:?}");
    }
    let names: std::collections::BTreeSet<&str> = pinned.iter().map(command_name).collect();
    assert_eq!(names.len(), COMMAND_VARIANTS, "a command has no sample: {names:?}");
}

/// Every value of the small enums the remote words or acts on: a renamed value would make an old
/// remote show the wrong text or none.
#[test]
fn codes() {
    use ErrorCode::*;
    let errors = [
        NotFound,
        NoActiveSet,
        Forbidden,
        Unsupported,
        InvalidProfile,
        DisplayUnreachable,
        DisplayBusy,
        DisplayAuthFailed,
        SetOnScreen,
        InvalidDate,
        StorageFailed,
    ];
    let overlays = [Overlay::None, Overlay::Black, Overlay::Logo];
    let next_steps = [NextStep::Slide, NextStep::Gap, NextStep::Item, NextStep::Start, NextStep::End];
    let power = [
        DisplayPowerState::Unknown,
        DisplayPowerState::On,
        DisplayPowerState::Standby,
        DisplayPowerState::WarmingUp,
        DisplayPowerState::CoolingDown,
    ];
    let sections = [
        SectionKind::Verse,
        SectionKind::Chorus,
        SectionKind::Bridge,
        SectionKind::PreChorus,
        SectionKind::Ending,
        SectionKind::Intro,
        SectionKind::Other,
    ];
    let item_kinds = [
        SetItemKind::Song,
        SetItemKind::Text,
        SetItemKind::Image,
        SetItemKind::Pause,
        SetItemKind::MissingSong,
    ];
    let masks = [MaskMode::Black, MaskMode::None];
    let install = [
        InstallRefusal::NoKey,
        InstallRefusal::NotSupervised,
        InstallRefusal::BadBundle,
        InstallRefusal::AlreadyCurrent,
        InstallRefusal::Failed,
        InstallRefusal::Busy,
    ];
    let restore = [
        RestoreRefusal::NotSupervised,
        RestoreRefusal::NotABackup,
        RestoreRefusal::NewerVersion,
        RestoreRefusal::OlderVersion,
        RestoreRefusal::TooLarge,
        RestoreRefusal::Failed,
    ];
    /// A struct, not a `json!` map: the map's key order depends on serde_json's features, which
    /// differ between a workspace build and this crate alone.
    #[derive(serde::Serialize)]
    struct Codes<'a> {
        errors: &'a [ErrorCode],
        overlays: &'a [Overlay],
        next_steps: &'a [NextStep],
        display_power: &'a [DisplayPowerState],
        sections: &'a [SectionKind],
        item_kinds: &'a [SetItemKind],
        masks: &'a [MaskMode],
        install_refusals: &'a [InstallRefusal],
        restore_refusals: &'a [RestoreRefusal],
    }
    insta::assert_json_snapshot!(Codes {
        errors: &errors,
        overlays: &overlays,
        next_steps: &next_steps,
        display_power: &power,
        sections: &sections,
        item_kinds: &item_kinds,
        masks: &masks,
        install_refusals: &install,
        restore_refusals: &restore,
    });
}

/// The song editor's REST payloads (`/api/songs/{id}/draft`, `/api/songs/preview`,
/// `/api/songs/save`).
#[test]
fn editor() {
    let draft = SongDraft {
        song_id: Some(SongId::from("song-1")),
        base_version: Some("ab".repeat(32)),
        title: "Kiedy ranne wstają zorze".into(),
        number: Some("12".into()),
        presentation: "V1 V2".into(),
        lyrics: "[V1]\n Kiedy ranne wstają zorze,\n---\n Tobie ziemia, Tobie morze".into(),
    };
    let warning = |line, code, detail: &str| MarkupWarning { line, code, detail: detail.into() };
    let preview = DraftPreview {
        deck: sample_deck(),
        warnings: vec![
            warning(Some(1), MarkupWarningCode::LinesBeforeFirstSection, ""),
            warning(Some(7), MarkupWarningCode::DuplicateSection, "V1"),
            warning(None, MarkupWarningCode::UnknownSectionInOrder, "V9"),
            warning(None, MarkupWarningCode::Other, "something else"),
        ],
    };
    let outcomes = [
        SaveOutcome::Saved { song_id: SongId::from("song-1"), version: "cd".repeat(32) },
        SaveOutcome::Conflict,
        SaveOutcome::Invalid { reason: "no title".into() },
    ];
    insta::assert_json_snapshot!((draft, preview, outcomes));
    let old: MarkupWarning = serde_json::from_str(r#"{"line":null,"code":"other"}"#).unwrap();
    assert_eq!(old.detail, "");
}

/// The device list and the pairing request.
#[test]
fn devices() {
    let devices = [DeviceView {
        device_id: "dev-0123456789abcdef".into(),
        name: "Tablet organisty".into(),
        paired_at: "2026-11-22 09:41:00".into(),
        this_device: true,
    }];
    let request =
        PairRequest { pin: "123456".into(), name: "Tablet organisty".into(), church: "Tulce".into() };
    insta::assert_json_snapshot!((devices, request));
    let pair: PairRequest = serde_json::from_str(r#"{"pin":"123456","name":"Laptop"}"#).unwrap();
    assert_eq!(pair.church, "");
}
