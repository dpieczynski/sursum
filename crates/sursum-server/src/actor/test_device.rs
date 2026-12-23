// SPDX-License-Identifier: GPL-3.0-or-later
//! A started device for the actor's unit tests.

use sursum_core::model::ServiceSet;
use sursum_core::program::Program;
use sursum_protocol::{ClientId, CmdOutcome, Command, ItemId, RemoteState, ScreenState, SetId};

use super::AppState;
use super::sets::stored_active_set;
use crate::config::Config;
use crate::db::Database;
use crate::platform::FixedPlatform;

/// A freshly started device with a screen (demo songs and the demo set, which is active)
/// with its data folder.
pub(super) fn started() -> (tempfile::TempDir, AppState) {
    started_as(sursum_protocol::Installation::Screen)
}

pub(super) fn started_as(installation: sursum_protocol::Installation) -> (tempfile::TempDir, AppState) {
    let dir = tempfile::tempdir().unwrap();
    let state = load(dir.path(), installation);
    (dir, state)
}

/// The state as a start in `data_dir` restores it.
pub(super) fn load(data_dir: &std::path::Path, installation: sursum_protocol::Installation) -> AppState {
    let config = Config { installation, ..Config::with_data_dir(data_dir) };
    let platform = FixedPlatform(Some("boot-1".to_owned()));
    AppState::load(&config, Database::open(data_dir).unwrap(), &platform).unwrap()
}

/// Makes the device know another church, as a library file from its devices would.
pub(super) fn learn_church(state: &mut AppState, name: &str) -> sursum_protocol::ChurchId {
    let elsewhere = Database::in_memory().unwrap();
    let church = elsewhere.name_church(name).unwrap().unwrap();
    let heads = elsewhere.church_heads(&church).unwrap();
    let known = state.database.church_heads(&church).unwrap();
    state.database.store_church_heads(&church, &known, &heads).unwrap();
    state.reload_churches();
    church
}

pub(super) fn apply(state: &mut AppState, command: &Command) -> CmdOutcome {
    let rev = state.rev;
    state.handle_command(&ClientId::from("organist"), rev, command).0
}

pub(super) fn applied(state: &mut AppState, command: &Command) {
    let outcome = apply(state, command);
    assert!(matches!(outcome, CmdOutcome::Applied { .. }), "{command:?}: {outcome:?}");
}

pub(super) fn active_set(state: &AppState) -> SetId {
    state.sets.active_id().cloned().unwrap()
}

/// The id of the active set's item at 1-based `number`.
pub(super) fn item_number(state: &AppState, number: usize) -> ItemId {
    state.sets.active().unwrap().items[number - 1].id.clone()
}

/// Everything a remote, the screen, the program and the next start would see.
#[derive(Debug, PartialEq)]
pub(super) struct Everything {
    remote: RemoteState,
    screen: ScreenState,
    program: Program,
    stored_sets: Vec<ServiceSet>,
    stored_active: Option<SetId>,
    stored_churches: Vec<crate::db::Church>,
    stored_church: Option<sursum_protocol::ChurchId>,
}

pub(super) fn everything(state: &AppState) -> Everything {
    Everything {
        remote: state.remote_state(),
        screen: state.screen_state(),
        program: state.program.clone(),
        stored_sets: state.database.load_sets().unwrap(),
        stored_active: stored_active_set(&state.database).unwrap(),
        stored_churches: state.database.churches().unwrap(),
        stored_church: state.database.this_church().unwrap(),
    }
}
