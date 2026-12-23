// SPDX-License-Identifier: GPL-3.0-or-later
//! The churches this device knows, the one it serves, and which sets that makes it show
//! (ADR 0025).

use anyhow::Context as _;
use sursum_core::model::ServiceSet;
use sursum_protocol::ErrorCode;

use super::{AppState, stored};
use crate::db::Database;

impl AppState {
    /// The church this device serves gets a name; the sets made before are moved to it in the
    /// same transaction.
    pub(super) fn name_church(&mut self, name: &str) -> Result<(), ErrorCode> {
        let named = self.database.in_transaction(|database| {
            let church = database.name_church(name)?;
            if let Some(church) = &church {
                adopt_sets(database, church, None)?;
            }
            Ok(church)
        });
        stored(named, "the church's name")?.ok_or(ErrorCode::Unsupported)?;
        self.reload_churches();
        self.reload_sets();
        Ok(())
    }

    /// This device serves another church it knows. A device with a screen takes the sets it
    /// showed along (in the same transaction); the desktop program prepares sets for any church,
    /// so choosing one only changes which sets it lists and whose new sets are.
    pub(super) fn use_church(&mut self, church_id: &sursum_protocol::ChurchId) -> Result<(), ErrorCode> {
        let left = self.church.clone();
        let takes_sets_along = self.installation == sursum_protocol::Installation::Screen;
        let used = self.database.in_transaction(|database| {
            let known = database.use_church(church_id)?;
            if known && takes_sets_along {
                adopt_sets(database, church_id, left.as_ref())?;
            }
            Ok(known)
        });
        if !stored(used, "this device's church")? {
            return Err(ErrorCode::NotFound);
        }
        self.reload_churches();
        self.reload_sets();
        Ok(())
    }

    /// Re-reads the churches and which one this device serves.
    pub(super) fn reload_churches(&mut self) {
        match (self.database.churches(), self.database.this_church()) {
            (Ok(churches), Ok(church)) => {
                self.churches = churches;
                self.church = church;
            }
            (Err(error), _) | (_, Err(error)) => tracing::error!(?error, "could not read the churches"),
        }
    }
}

/// How a church is listed in the remote.
pub(super) fn church_view(church: &crate::db::Church) -> sursum_protocol::ChurchView {
    sursum_protocol::ChurchView { church_id: church.id.clone(), name: church.name.clone() }
}

/// True if this device shows `set`: its church's sets and those made before a church was named
/// (ADR 0025). The desktop program shows the sets of the church chosen in its Zestaw view, or
/// every set until one is chosen.
pub(super) fn shown_here(
    installation: sursum_protocol::Installation,
    church: Option<&sursum_protocol::ChurchId>,
    set: &ServiceSet,
) -> bool {
    let nothing_chosen = installation == sursum_protocol::Installation::Library && church.is_none();
    nothing_chosen || set.church.is_none() || set.church.as_ref() == church
}

/// After the device's church changed: sets made before it was named, or for the church it left,
/// become `church`'s sets (a version each). Runs inside the transaction that changed the church.
fn adopt_sets(
    database: &mut Database,
    church: &sursum_protocol::ChurchId,
    left: Option<&sursum_protocol::ChurchId>,
) -> anyhow::Result<()> {
    for mut set in database.load_sets()? {
        if set.church.is_none() || set.church.as_ref() == left {
            set.church = Some(church.clone());
            database.save_set(&set).with_context(|| format!("moving set {} to this church", set.id))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::actor::test_device::{active_set, applied, learn_church, load, started_as};
    use sursum_protocol::Command;

    #[test]
    fn after_choosing_another_church_and_back_the_active_set_is_the_one_a_start_picks() {
        let installation = sursum_protocol::Installation::Library;
        let (dir, mut state) = started_as(installation);
        applied(&mut state, &Command::NameChurch { name: "Tulce".into() });
        let tulce = state.church.clone().unwrap();
        let gowarzewo = learn_church(&mut state, "Gowarzewo");
        applied(&mut state, &Command::NewSet { name: "Środa".into(), date: None });
        let chosen = active_set(&state);
        applied(&mut state, &Command::NewSet { name: "Piątek".into(), date: None });
        applied(&mut state, &Command::ActivateSet { set_id: chosen.clone() });

        // Gowarzewo has no sets yet: nothing is active there, and nothing is stored about it.
        applied(&mut state, &Command::UseChurch { church_id: gowarzewo });
        assert_eq!(state.sets.active_id(), None);
        state.import(&sursum_formats::opensong::LibraryImport::default());
        applied(&mut state, &Command::UseChurch { church_id: tulce });
        assert_eq!(state.sets.active_id(), Some(&chosen));
        drop(state);
        assert_eq!(load(dir.path(), installation).sets.active_id(), Some(&chosen));
    }
}
