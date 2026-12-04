// SPDX-License-Identifier: GPL-3.0-or-later
//! Components that outlive nothing (`just test-wasm`): on the remote a preview is mounted and
//! unmounted many times (every editor preview refresh), and work it started may finish after it is
//! gone. A panic in WebAssembly leaves the whole remote dead until a reload, so such late work must
//! notice that its signals were disposed instead of reading them.

#![cfg(target_arch = "wasm32")]

use std::cell::Cell;
use std::sync::Once;
use std::time::Duration;

use leptos::prelude::*;
use sursum_protocol::{
    Deck, DeckId, ItemId, LiveSlide, Rect, ScreenLayout, Slide, SlideBody, SlideKey, SlidePart, TextFit,
};
use sursum_slide::{PreviewData, SlidePreview};
use wasm_bindgen::JsCast;
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

wasm_bindgen_test_configure!(run_in_browser);

const SLIDE_CSS: &str = include_str!("../style/slide.css");

thread_local! {
    static PANICKED: Cell<bool> = const { Cell::new(false) };
}

/// Remembers any panic from now on, including one inside a spawned task that the test cannot
/// await; the previous hook still runs, so the panic message is printed as usual.
fn watch_panics() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            PANICKED.with(|panicked| panicked.set(true));
            previous(info);
        }));
    });
    PANICKED.with(|panicked| panicked.set(false));
}

fn panicked() -> bool {
    PANICKED.with(Cell::get)
}

fn document() -> web_sys::Document {
    web_sys::window().unwrap().document().unwrap()
}

fn add_slide_css() {
    let document = document();
    if document.get_element_by_id("slide-css").is_none() {
        let style = document.create_element("style").unwrap();
        style.set_id("slide-css");
        style.set_text_content(Some(SLIDE_CSS));
        document.head().unwrap().append_child(&style).unwrap();
    }
}

/// A visible, sized container with the slide stylesheet, so whatever is mounted in it measures.
fn container() -> web_sys::HtmlElement {
    add_slide_css();
    let element: web_sys::HtmlElement = document().create_element("div").unwrap().dyn_into().unwrap();
    element.set_attribute("style", "width: 480px; height: 270px; display: grid").unwrap();
    document().body().unwrap().append_child(&element).unwrap();
    element
}

/// A deck of two slides with long lines.
fn deck(group: &str) -> Deck {
    let lines = vec!["Synthetic line that is long enough to need a smaller size on the screen".to_owned(); 8];
    let slide = |index: usize| Slide {
        key: SlideKey(format!("v{index}")),
        part: SlidePart::Page { number: 1 },
        body: SlideBody::Lyrics { lines: lines.clone() },
    };
    Deck {
        deck_id: DeckId(group.to_owned()),
        item_id: ItemId::from("item"),
        title: group.to_owned(),
        slides: vec![slide(0), slide(1)],
    }
}

fn whole_scene() -> ScreenLayout {
    ScreenLayout { content: Rect::SCENE, masks: Vec::new() }
}

/// A live position with the size a server would send.
fn live(deck: Deck, slide_index: u32) -> LiveSlide {
    LiveSlide { deck, slide_index, gap: false, fit: TextFit { font_px: 52, wrapped: None } }
}

fn preview_data(group: &str) -> PreviewData {
    PreviewData { live: live(deck(group), 0), layout: whole_scene() }
}

/// Resolves after one turn of the microtask queue.
async fn microtask() {
    let _ =
        wasm_bindgen_futures::JsFuture::from(js_sys::Promise::resolve(&wasm_bindgen::JsValue::NULL)).await;
}

async fn sleep_ms(ms: u64) {
    gloo_timers::future::sleep(Duration::from_millis(ms)).await;
}

/// Where exactly the work waits (effects, the spawned task, the font check) depends on the
/// browser, so the tests unmount after every number of microtasks up to well past all of them.
const TURNS: u32 = 40;

#[wasm_bindgen_test]
async fn a_preview_unmounted_right_after_mounting_does_not_panic() {
    watch_panics();
    for turns in 0..TURNS {
        let parent = container();
        let data = preview_data(&format!("unmount-{turns}"));
        let mounted = leptos::mount::mount_to(parent.clone(), move || {
            view! { <SlidePreview data=Signal::stored(Some(data)) /> }
        });
        for _ in 0..turns {
            microtask().await;
        }
        drop(mounted);
        parent.remove();
    }
    sleep_ms(200).await;
    assert!(!panicked(), "late work of an unmounted preview panicked");
}
