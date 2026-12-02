// SPDX-License-Identifier: GPL-3.0-or-later
//! The `versions` table (ADR 0025): every saved version of every document (songs, sets, churches);
//! `head` marks the versions nothing replaces. The kinds of documents keep their own rules in
//! their own modules; this one only stores and reads heads.
//!
//! Only heads keep their ancestors (ADR 0025 amendment of 2026-12-02). A head must carry all of
//! them: files carry heads only, and the device that loads one decides from those lists alone
//! what the file replaces. A replaced version's list, though, is never needed again, because
//! every head that replaces it lists it and all of its ancestors too. Dropping it when the
//! version is replaced keeps a document's rows growing with the number of its saves rather
//! than with its square; the rules, the version ids and the files stay as they were.

use anyhow::Context as _;
use rusqlite::params;
use sursum_core::versions::{Body, Heads, Version, VersionId};

use super::Database;

/// What kind of document a row of the `versions` table belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Song,
    Church,
    Set,
}

impl Kind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Kind::Song => "song",
            Kind::Church => "church",
            Kind::Set => "set",
        }
    }
}

/// A body as stored: JSON with every object's keys in sorted order, so the same content gives
/// the same bytes (and the same version id) on every device and in every build.
pub(crate) fn canonical_json(value: &serde_json::Value) -> anyhow::Result<Vec<u8>> {
    Ok(serde_json::to_vec(&sorted(value.clone()))?)
}

/// The same JSON with every object's keys in sorted order. Done here rather than left to
/// `serde_json`, whose key order depends on a cargo feature (`preserve_order`) that another
/// crate in the build may switch on (the WebDriver tests' `thirtyfour` does): the server, the
/// desktop program and the tests must write the same bytes for the same song.
fn sorted(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut entries: Vec<(String, serde_json::Value)> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            serde_json::Value::Object(entries.into_iter().map(|(key, value)| (key, sorted(value))).collect())
        }
        serde_json::Value::Array(items) => serde_json::Value::Array(items.into_iter().map(sorted).collect()),
        other => other,
    }
}

impl Database {
    /// The heads of one document (empty if it is unknown).
    pub(crate) fn heads(&self, kind: Kind, id: &str) -> anyhow::Result<Heads> {
        let mut statement = self.connection.prepare_cached(
            "SELECT version_id, body, ancestors FROM versions WHERE kind = ?1 AND document_id = ?2 AND head = 1",
        )?;
        let rows = statement.query_map(params![kind.as_str(), id], stored_version)?;
        let versions = rows.map(|row| row?.verified()).collect::<anyhow::Result<Vec<_>>>()?;
        Ok(Heads::of(versions))
    }

    /// The heads of every document of a kind, deleted ones included, ordered by id.
    pub(crate) fn all_heads(&self, kind: Kind) -> anyhow::Result<Vec<(String, Heads)>> {
        let mut statement = self.connection.prepare_cached(
            "SELECT document_id, version_id, body, ancestors FROM versions
             WHERE kind = ?1 AND head = 1 ORDER BY document_id",
        )?;
        let rows = statement
            .query_map([kind.as_str()], |row| Ok((row.get::<_, String>(0)?, stored_version_at(row, 1)?)))?;
        let mut documents: Vec<(String, Vec<Version>)> = Vec::new();
        for row in rows {
            let (id, stored) = row?;
            let version = stored.verified()?;
            match documents.last_mut() {
                Some((last, versions)) if *last == id => versions.push(version),
                _ => documents.push((id, vec![version])),
            }
        }
        Ok(documents.into_iter().map(|(id, versions)| (id, Heads::of(versions))).collect())
    }

    /// Records that a document's heads went from `before` to `after`: new versions are added,
    /// replaced ones stay as history, without their ancestors.
    pub(crate) fn store_heads(
        &self,
        kind: Kind,
        id: &str,
        before: &Heads,
        after: &Heads,
    ) -> anyhow::Result<()> {
        store_heads(&self.connection, kind, id, before, after)
    }
}

/// Writes a change of heads in one savepoint: all of it, or nothing. A savepoint (not a
/// transaction) so it also works inside the one transaction of a merge or an import.
fn store_heads(
    connection: &rusqlite::Connection,
    kind: Kind,
    id: &str,
    before: &Heads,
    after: &Heads,
) -> anyhow::Result<()> {
    connection.execute_batch("SAVEPOINT store_heads")?;
    let written = write_heads(connection, kind, id, before, after);
    if written.is_err() {
        let _ = connection.execute_batch("ROLLBACK TO store_heads");
    }
    connection.execute_batch("RELEASE store_heads")?;
    written
}

fn write_heads(
    connection: &rusqlite::Connection,
    kind: Kind,
    id: &str,
    before: &Heads,
    after: &Heads,
) -> anyhow::Result<()> {
    let mut insert = connection.prepare_cached(
        "INSERT INTO versions (kind, document_id, version_id, body, ancestors, head)
         VALUES (?1, ?2, ?3, ?4, ?5, 1)
         ON CONFLICT (kind, document_id, version_id) DO UPDATE SET head = 1, ancestors = excluded.ancestors",
    )?;
    // A replaced version never becomes a head again (what replaced it stays a head or is
    // replaced in turn, listing it all along). Should one ever come back, the update above
    // restores its ancestors: without them the table's CHECK (a head has ancestors, a replaced
    // version none) would refuse to make it a head, and a head is read with its ancestors.
    for version in after.versions() {
        let ancestors: Vec<&str> = version.ancestors().iter().map(VersionId::as_str).collect();
        insert.execute(params![
            kind.as_str(),
            id,
            version.id().as_str(),
            version.live_body(),
            ancestors.join(" "),
        ])?;
    }
    let mut replaced = connection.prepare_cached(
        "UPDATE versions SET head = 0, ancestors = NULL
         WHERE kind = ?1 AND document_id = ?2 AND version_id = ?3",
    )?;
    for version in before.versions().iter().filter(|version| after.get(version.id()).is_none()) {
        replaced.execute(params![kind.as_str(), id, version.id().as_str()])?;
    }
    Ok(())
}

/// A row of the `versions` table before its id is checked.
pub(crate) struct StoredVersion {
    id: String,
    body: Option<Vec<u8>>,
    ancestors: String,
}

impl StoredVersion {
    /// The version, after checking that body and ancestors give the stored id.
    pub(crate) fn verified(self) -> anyhow::Result<Version> {
        let ancestors = self
            .ancestors
            .split_ascii_whitespace()
            .map(|id| VersionId::parse(id).context("a stored ancestor id is malformed"))
            .collect::<anyhow::Result<_>>()?;
        let body = self.body.map_or(Body::Deleted, Body::Live);
        let version = Version::new(body, ancestors);
        anyhow::ensure!(version.id().as_str() == self.id, "a stored version does not match its id");
        Ok(version)
    }
}

pub(crate) fn stored_version(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredVersion> {
    stored_version_at(row, 0)
}

fn stored_version_at(row: &rusqlite::Row<'_>, first: usize) -> rusqlite::Result<StoredVersion> {
    Ok(StoredVersion { id: row.get(first)?, body: row.get(first + 1)?, ancestors: row.get(first + 2)? })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// The document every test changes.
    const DOCUMENT: &str = "zestaw";

    /// One device twice over: the rules of ADR 0025 as written (every version in memory with all
    /// its ancestors) and a database that keeps ancestors on heads only. Each change is made
    /// on the model's heads and, separately, on the heads read back from the database, so any
    /// difference the compaction made would show as two different results.
    struct Device {
        model: Heads,
        database: Database,
    }

    impl Device {
        fn new(start: &Heads) -> Device {
            let database = Database::in_memory().unwrap();
            database.store_heads(Kind::Set, DOCUMENT, &Heads::default(), start).unwrap();
            Device { model: start.clone(), database }
        }

        fn stored(&self) -> Heads {
            self.database.heads(Kind::Set, DOCUMENT).unwrap()
        }

        /// A save, a deletion or a review (`None`: nothing to do, as for deleting twice).
        fn change(&mut self, change: impl Fn(&Heads) -> Option<Heads>) {
            if let Some(after) = change(&self.model) {
                self.model = after;
            }
            let before = self.stored();
            if let Some(after) = change(&before) {
                self.database.store_heads(Kind::Set, DOCUMENT, &before, &after).unwrap();
            }
        }

        /// Loads the file another device wrote: its heads, as the model and as stored there.
        fn load(&mut self, (model, stored): &(Heads, Heads)) {
            self.model = self.model.merge(model);
            let before = self.stored();
            self.database.store_heads(Kind::Set, DOCUMENT, &before, &before.merge(stored)).unwrap();
        }

        fn file(&self) -> (Heads, Heads) {
            (self.model.clone(), self.stored())
        }

        /// Everything the table holds, every column of every row in rowid order.
        fn table(&self) -> Vec<Row> {
            let mut statement = self
                .database
                .connection
                .prepare(
                    "SELECT rowid, kind, document_id, version_id, body, ancestors, head, saved_at
                     FROM versions ORDER BY rowid",
                )
                .unwrap();
            let rows = statement
                .query_map([], |row| {
                    Ok(Row {
                        rowid: row.get(0)?,
                        kind: row.get(1)?,
                        document_id: row.get(2)?,
                        version_id: row.get(3)?,
                        body: row.get(4)?,
                        ancestors: row.get(5)?,
                        head: row.get(6)?,
                        saved_at: row.get(7)?,
                    })
                })
                .unwrap();
            rows.collect::<Result<_, _>>().unwrap()
        }

        fn history_with_ancestors(&self) -> i64 {
            self.database
                .connection
                .query_row(
                    "SELECT count(*) FROM versions WHERE head = 0 AND ancestors IS NOT NULL",
                    [],
                    |row| row.get(0),
                )
                .unwrap()
        }
    }

    /// One row of the `versions` table, every column.
    #[derive(Debug, PartialEq)]
    struct Row {
        rowid: i64,
        kind: String,
        document_id: String,
        version_id: String,
        body: Option<Vec<u8>>,
        ancestors: Option<String>,
        head: i64,
        saved_at: String,
    }

    /// One step of a random history: a device edits, deletes, reviews, or loads another's file.
    #[derive(Debug, Clone)]
    enum Step {
        Edit { device: usize, text: u8 },
        Delete { device: usize },
        Resolve { device: usize, text: u8 },
        Load { from: usize, to: usize },
    }

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![
            4 => (0..3usize, 0..4u8).prop_map(|(device, text)| Step::Edit { device, text }),
            1 => (0..3usize).prop_map(|device| Step::Delete { device }),
            1 => (0..3usize, 0..4u8).prop_map(|(device, text)| Step::Resolve { device, text }),
            4 => (0..3usize, 0..3usize).prop_map(|(from, to)| Step::Load { from, to }),
        ]
    }

    fn edit(heads: &Heads, text: u8) -> Option<Heads> {
        let base = heads.current()?.id().clone();
        Some(heads.with(heads.save(&base, vec![text])?))
    }

    fn take(devices: &mut [Device; 3], step: &Step) -> usize {
        match *step {
            Step::Edit { device, text } => devices[device].change(|heads| edit(heads, text)),
            Step::Delete { device } => {
                devices[device].change(|heads| heads.delete().map(|deletion| heads.with(deletion)));
            }
            Step::Resolve { device, text } => {
                devices[device].change(|heads| Some(heads.with(heads.resolve(vec![text]))));
            }
            Step::Load { from, to } => {
                let file = devices[from].file();
                devices[to].load(&file);
            }
        }
        match *step {
            Step::Edit { device, .. } | Step::Delete { device } | Step::Resolve { device, .. } => device,
            Step::Load { to, .. } => to,
        }
    }

    fn three_devices() -> [Device; 3] {
        let start = Heads::of([Version::first(b"start".to_vec())]);
        [Device::new(&start), Device::new(&start), Device::new(&start)]
    }

    proptest! {
        /// Whatever happened on three devices, the database read back gives the same heads, and
        /// so the same winner and the same review, as the rules computed with every ancestor.
        #[test]
        fn compacted_storage_keeps_the_heads_and_winners_of_the_rules(
            steps in proptest::collection::vec(step(), 0..40)
        ) {
            let mut devices = three_devices();
            for step in &steps {
                let device = &devices[take(&mut devices, step)];
                let stored = device.stored();
                prop_assert_eq!(&stored, &device.model);
                prop_assert_eq!(stored.current().map(Version::id), device.model.current().map(Version::id));
                prop_assert_eq!(stored.needs_review(), device.model.needs_review());
                prop_assert_eq!(device.history_with_ancestors(), 0);
            }

            // Once a file is loaded, loading it again, or the device's own file, changes nothing,
            // in the table either.
            for to in 0..3 {
                for from in 0..3 {
                    let file = devices[from].file();
                    devices[to].load(&file);
                    let table = devices[to].table();
                    devices[to].load(&file);
                    let own = devices[to].file();
                    devices[to].load(&own);
                    prop_assert_eq!(devices[to].table(), table);
                    prop_assert_eq!(&devices[to].stored(), &devices[to].model);
                }
            }
        }

        /// Files loaded in any order and in any direction bring every device to the same heads
        /// as the rules do.
        #[test]
        fn compacted_storage_merges_in_any_order(steps in proptest::collection::vec(step(), 0..40)) {
            let mut devices = three_devices();
            for step in &steps {
                take(&mut devices, step);
            }
            let files: Vec<(Heads, Heads)> = devices.iter().map(Device::file).collect();
            let expected = files[0].0.merge(&files[1].0).merge(&files[2].0);
            for order in [[0, 1, 2], [2, 1, 0], [1, 0, 2], [1, 2, 0], [0, 2, 1], [2, 0, 1]] {
                let mut fresh = Device::new(&Heads::default());
                for index in order {
                    fresh.load(&files[index]);
                }
                prop_assert_eq!(&fresh.stored(), &expected);
                prop_assert_eq!(&fresh.model, &expected);
            }
            // Files going round: a → b → c → a → b.
            for (from, to) in [(0, 1), (1, 2), (2, 0), (0, 1)] {
                let file = devices[from].file();
                devices[to].load(&file);
            }
            for device in &devices {
                prop_assert_eq!(&device.stored(), &expected);
                prop_assert_eq!(device.history_with_ancestors(), 0);
            }
        }
    }

    /// One document saved `saves` times on one device: the bytes of ancestor lists in the table,
    /// and the bytes of every row.
    fn stored_after(saves: usize) -> (i64, i64) {
        let mut device = Device::new(&Heads::of([Version::first(b"0".to_vec())]));
        for save in 1..=saves {
            device.change(|heads| {
                let base = heads.current()?.id().clone();
                Some(heads.with(heads.save(&base, save.to_string().into_bytes())?))
            });
        }
        device
            .database
            .connection
            .query_row(
                "SELECT coalesce(sum(length(ancestors)), 0),
                    sum(length(kind) + length(document_id) + length(version_id) + coalesce(length(body), 0)
                        + coalesce(length(ancestors), 0) + length(saved_at))
                 FROM versions",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    }

    #[test]
    fn a_documents_rows_grow_linearly_with_its_saves() {
        let (ancestors, rows) = stored_after(200);
        let (ancestors_twice, rows_twice) = stored_after(400);
        // Only the head's list is kept: one id of 64 digits per save, a space between two.
        assert_eq!(ancestors, 200 * 65 - 1);
        assert_eq!(ancestors_twice, 400 * 65 - 1);
        // Twice the saves, about twice the bytes (it was four times: with every row keeping its
        // own list, 400 saves stored 5.2 MB of ancestors instead of 26 kB).
        assert!(rows_twice * 100 < rows * 205, "{rows} bytes, then {rows_twice}");
        let uncompacted: i64 = (1..=400).map(|ancestors| ancestors * 65 - 1).sum();
        assert!(uncompacted > 5_000_000 && ancestors_twice < 26_000);
    }
}
