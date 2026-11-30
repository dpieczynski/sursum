// SPDX-License-Identifier: GPL-3.0-or-later
//! Demo content used until the song library and sets exist (milestones M2 and M3): public-domain
//! and synthetic songs from `fixtures/demo`, arranged into one set.

use sursum_core::model::{ItemKind, ServiceSet, SetItem, Song};
use sursum_protocol::{ItemId, SetId};

const DEMO_SONGS: &[&str] = &[
    include_str!("../../../fixtures/demo/kiedy-ranne-wstaja-zorze.json"),
    include_str!("../../../fixtures/demo/synthetic-refrain.json"),
];

/// The demo songs. Panics only if the bundled fixtures are malformed (caught by tests).
pub fn songs() -> Vec<Song> {
    DEMO_SONGS
        .iter()
        .map(|json| serde_json::from_str(json).expect("bundled demo song is valid JSON"))
        .collect()
}

/// A demo set with `id`: both songs and an announcement slide. The item ids are derived from the
/// set id, which is unique per device: the server assumes item ids are unique across sets, and
/// two devices' demo sets meet when their libraries are merged.
pub fn set(songs: &[Song], id: SetId) -> ServiceSet {
    let item_id = |number: usize| ItemId(format!("{}-item-{number}", id.as_str()));
    let mut items: Vec<SetItem> = songs
        .iter()
        .enumerate()
        .map(|(index, song)| SetItem {
            id: item_id(index + 1),
            kind: ItemKind::Song { song_id: song.id.clone(), order_override: None },
        })
        .collect();
    items.push(SetItem {
        id: item_id(items.len() + 1),
        kind: ItemKind::Text {
            title: "Ogłoszenia".to_owned(),
            slides: vec!["Zapraszamy na adorację\nw czwartek o 19:00".to_owned()],
        },
    });
    ServiceSet { id, name: "Msza (przykład)".to_owned(), items, date: None, church: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_songs_parse_and_form_a_set() {
        let songs = songs();
        assert_eq!(songs.len(), 2);
        assert_eq!(set(&songs, SetId::from("demo")).items.len(), 3);
    }

    #[test]
    fn two_demo_sets_share_no_item_ids() {
        let songs = songs();
        let ids = |set_id: &str| -> Vec<ItemId> {
            set(&songs, SetId::from(set_id)).items.into_iter().map(|item| item.id).collect()
        };
        let (first, second) = (ids("set-a"), ids("set-b"));
        assert!(first.iter().all(|id| !second.contains(id)), "{first:?} {second:?}");
    }
}
