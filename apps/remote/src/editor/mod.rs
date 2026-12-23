// SPDX-License-Identifier: GPL-3.0-or-later
//! The song editor. Plain text is enough (verses separated by an empty line, "Ref." for the
//! refrain); OpenSong markup works too. The server turns either into slides and previews them;
//! the browser never interprets the text. Closing with unsaved changes asks first.

mod form;
mod preview;

use leptos::ev;
use leptos::prelude::*;
use sursum_protocol::{Command, RemoteState, SaveOutcome, SongDraft, SongId};

use crate::Commands;
use crate::api::{get_json, post_json};
use crate::messages::{Msg, pl};
use crate::shell::CurrentView;
use crate::ui::Sheet;

/// Which song the editor works on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorTarget {
    /// A new song, with the title typed into the search if there was one.
    New {
        title: String,
    },
    Existing(SongId),
}

/// The parts of a draft the operator edits; compared to know whether something is unsaved.
fn edited_fields(draft: &SongDraft) -> (&str, Option<&str>, &str, &str) {
    (&draft.title, draft.number.as_deref(), &draft.presentation, &draft.lyrics)
}

#[component]
pub fn Editor(
    target: EditorTarget,
    editing: RwSignal<Option<EditorTarget>>,
    state: RwSignal<Option<RemoteState>>,
    commands: Commands,
) -> impl IntoView {
    let title = match &target {
        EditorTarget::New { title } => title.clone(),
        EditorTarget::Existing(_) => String::new(),
    };
    let draft = RwSignal::new(SongDraft { title, ..SongDraft::default() });
    // What was last loaded or saved, to tell whether closing would lose anything.
    let saved = RwSignal::new(draft.get_untracked());
    let status = RwSignal::new(None::<String>);
    if let EditorTarget::Existing(song_id) = target {
        leptos::task::spawn_local(async move {
            let url = format!("/api/songs/{}/draft", js_sys::encode_uri_component(song_id.as_str()));
            match get_json::<SongDraft>(&url).await {
                Some(loaded) => {
                    saved.set(loaded.clone());
                    draft.set(loaded);
                }
                None => status.set(Some(pl(Msg::LoadFailed).to_owned())),
            }
        });
    }
    let dirty = move || {
        draft.with_untracked(|draft| {
            saved.with_untracked(|saved| edited_fields(draft) != edited_fields(saved))
        })
    };
    let discarding = RwSignal::new(false);
    let close = move || {
        if dirty() {
            discarding.set(true);
        } else {
            editing.set(None);
        }
    };
    // A tab tap (the same tab too) or the browser's back closes the editor like "Zamknij".
    let current = expect_context::<CurrentView>();
    Effect::new(move |opened: Option<()>| {
        current.view.track();
        if opened.is_some() {
            close();
        }
    });
    // Leaving the page (back past the first view, the operator's reload): the browser asks.
    let leaving = window_event_listener(ev::beforeunload, move |event| {
        if dirty() && !crate::RELOADING.get() {
            event.set_return_value("unsaved");
        }
    });
    on_cleanup(move || leaving.remove());
    // One save at a time: a double click or Ctrl+S pressed twice would otherwise create a new
    // song twice, or report a conflict right after a successful save.
    let saving = StoredValue::new(false);
    let has_screen =
        use_context::<sursum_protocol::Installation>() != Some(sursum_protocol::Installation::Library);
    let save = move |show_after: bool| {
        if saving.get_value() {
            return;
        }
        saving.set_value(true);
        let sent = draft.get_untracked();
        leptos::task::spawn_local(async move {
            let outcome = post_json::<_, SaveOutcome>("/api/songs/save", &sent).await;
            saving.set_value(false);
            status.set(Some(save_message(outcome.as_ref())));
            if let Some(SaveOutcome::Saved { song_id, version }) = outcome {
                // The editor was closed (discarded) while saving: the song is saved, but there
                // is nothing left to update, and showing what was discarded would surprise.
                let updated = draft.try_update(|draft| {
                    draft.song_id = Some(song_id.clone());
                    draft.base_version = Some(version);
                });
                if updated.is_none() {
                    return;
                }
                // Not the draft: what was typed since then is still unsaved.
                saved.set(sent);
                if show_after {
                    commands.send(Command::ShowNow { song_id });
                    close();
                }
            }
        });
    };
    let on_keydown = move |event: ev::KeyboardEvent| {
        let shortcut = event.ctrl_key() || event.meta_key();
        match event.key().as_str() {
            "s" | "S" if shortcut => {
                event.prevent_default();
                save(false);
            }
            // "Save and show" exists only where there is a screen.
            "Enter" if shortcut && has_screen => {
                event.prevent_default();
                save(true);
            }
            "Escape" if !discarding.get_untracked() => close(),
            _ => {}
        }
    };
    let discard_sheet = move || {
        discarding.get().then(|| {
            view! {
                <Sheet
                    title=pl(Msg::DiscardTitle).to_owned()
                    on_close=move || discarding.set(false)
                    testid="discard"
                >
                    <p>{pl(Msg::DiscardHint)}</p>
                    <div class="sheet-actions">
                        <button class="btn" on:click=move |_| discarding.set(false)>
                            {pl(Msg::KeepEditing)}
                        </button>
                        <button
                            class="btn btn--danger"
                            data-testid="discard-confirm"
                            on:click=move |_| editing.set(None)
                        >
                            {pl(Msg::Discard)}
                        </button>
                    </div>
                </Sheet>
            }
        })
    };
    view! {
        <div class="editor" on:keydown=on_keydown>
            <form::EditorForm draft status save close />
            <preview::EditorPreview draft state />
        </div>
        {discard_sheet}
    }
}

fn save_message(outcome: Option<&SaveOutcome>) -> String {
    match outcome {
        Some(SaveOutcome::Saved { .. }) => pl(Msg::Saved).to_owned(),
        Some(SaveOutcome::Conflict) => pl(Msg::Conflict).to_owned(),
        Some(SaveOutcome::Invalid { reason }) if reason == "title_missing" => {
            pl(Msg::TitleMissing).to_owned()
        }
        Some(SaveOutcome::Invalid { reason }) if reason == "lyrics_missing" => {
            pl(Msg::LyricsMissing).to_owned()
        }
        Some(SaveOutcome::Invalid { .. }) | None => pl(Msg::SaveFailed).to_owned(),
    }
}
