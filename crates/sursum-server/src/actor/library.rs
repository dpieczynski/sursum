// SPDX-License-Identifier: GPL-3.0-or-later
//! Whole libraries: importing, merging, and which pictures are still in use.

use sursum_core::model::ServiceSet;

use super::churches::shown_here;
use super::sets::ACTIVE_SET_KEY;
use super::{AppState, stored};

impl AppState {
    /// Pictures that must stay: the logo, every picture in any version of any set in the
    /// database (other churches' and those in review too), what can still be undone (a removed
    /// logo too), and what is on screen (a frozen copy may outlive its item).
    pub(super) fn pictures_in_use(
        &self,
    ) -> anyhow::Result<std::collections::HashSet<sursum_protocol::AssetId>> {
        let live = self.program.live.iter().flat_map(|live| &live.deck.slides);
        let on_screen = live.filter_map(|slide| match &slide.body {
            sursum_protocol::SlideBody::Image { asset_id, .. } => Some(asset_id),
            _ => None,
        });
        let mut in_use = self.database.pictures_in_sets()?;
        let logos = self.logo.iter().chain(&self.removed_logo);
        in_use.extend(logos.chain(self.sets.pictures()).chain(on_screen).cloned());
        Ok(in_use)
    }

    /// Merges a library file after backing up the database, then reloads the library.
    pub(super) fn merge(
        &mut self,
        incoming: &crate::library::Incoming,
        dry_run: bool,
    ) -> Option<sursum_protocol::MergeReport> {
        if !dry_run && let Err(error) = self.database.backup(&self.data_dir, "before-merge") {
            tracing::error!(?error, "could not back up before merging");
        }
        let (installation, church) = (self.installation, self.church.clone());
        let ours = move |set: &ServiceSet| shown_here(installation, church.as_ref(), set);
        let report = crate::library::merge(&mut self.database, incoming, dry_run, &ours);
        if let Err(error) = &report {
            tracing::error!(?error, "merging failed");
        }
        if !dry_run {
            self.reload_library();
            self.reload_churches();
            self.reload_sets();
        }
        report.ok()
    }

    /// Imports songs after backing up the database, then reloads the library and the index.
    pub(super) fn import(
        &mut self,
        library: &sursum_formats::opensong::LibraryImport,
    ) -> sursum_protocol::ImportReport {
        if let Err(error) = self.database.backup(&self.data_dir, "before-import") {
            tracing::error!(?error, "could not back up before importing");
        }
        let report = match crate::import::store(&mut self.database, library, self.church.as_ref()) {
            Ok((report, sets)) => {
                for set in sets {
                    self.sets.upsert(set);
                }
                // A start without a stored choice would pick the newest set instead. Only with new
                // sets: the stored choice may be another church's.
                if !library.sets.is_empty() {
                    let active = self.database.set_setting(ACTIVE_SET_KEY, &self.sets.active_id());
                    let _ = stored(active, "the active set");
                }
                report
            }
            Err(error) => {
                tracing::error!(?error, "could not store the import");
                let problem = sursum_protocol::ImportProblem {
                    file: String::new(),
                    line: None,
                    code: sursum_protocol::ImportProblemCode::StorageFailed,
                };
                sursum_protocol::ImportReport { problems: vec![problem], ..Default::default() }
            }
        };
        self.reload_library();
        report
    }
}

#[cfg(test)]
mod tests {
    use crate::actor::test_device::{active_set, applied, load, started};
    use sursum_protocol::Command;

    #[test]
    fn the_set_active_after_an_import_is_still_active_after_a_restart() {
        let mut library = sursum_formats::opensong::LibraryImport::default();
        for name in ["Niedziela", "Środa"] {
            let set = format!("<set name=\"{name}\"><slide_groups/></set>");
            sursum_formats::opensong::add_set_file(&mut library, name, set.as_bytes());
        }
        // With the demo set still active, and with no set left.
        for delete_demo in [false, true] {
            let (dir, mut state) = started();
            if delete_demo {
                let demo = active_set(&state);
                applied(&mut state, &Command::DeleteSet { set_id: demo });
            }
            assert_eq!(state.import(&library).sets, 2);
            let active = active_set(&state);
            drop(state);
            let restarted = load(dir.path(), sursum_protocol::Installation::Screen);
            assert_eq!(restarted.sets.active_id(), Some(&active), "demo set deleted: {delete_demo}");
        }
    }
}
