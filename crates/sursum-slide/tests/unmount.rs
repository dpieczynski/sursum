// SPDX-License-Identifier: GPL-3.0-or-later
//! Components that outlive nothing (`just test-wasm`): on the remote a preview is mounted and
//! unmounted many times (every editor preview refresh), and work it started may finish after it is
//! gone. A panic in WebAssembly leaves the whole remote dead until a reload, so such late work must
//! notice that its signals were disposed instead of reading them.

#![cfg(target_arch = "wasm32")]

use std::cell::Cell;

use leptos::prelude::*;
use sursum_protocol::{
    Deck, DeckId, ItemId, LiveSlide, Rect, ScreenLayout, Slide, SlideBody, SlideKey, SlidePart,
};
use sursum_slide::{PreviewData, SlidePreview};
use wasm_bindgen::JsCast;
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

wasm_bindgen_test_configure!(run_in_browser);

const SLIDE_CSS: &str = include_str!("../style/slide.css");

thread_local! {
    static PANICKED: Cell<bool> = const { Cell::new(false) };
}

/// Remembers any panic, including one inside a spawned task that the test cannot await.
fn record_panics() {
    std::panic::set_hook(Box::new(|_| PANICKED.with(|panicked| panicked.set(true))));
}

fn document() -> web_sys::Document {
    web_sys::window().unwrap().document().unwrap()
}

/// A visible, sized container with the slide stylesheet, so the preview really measures.
fn container() -> web_sys::HtmlElement {
    let document = document();
    if document.get_element_by_id("slide-css").is_none() {
        let style = document.create_element("style").unwrap();
        style.set_id("slide-css");
        style.set_text_content(Some(SLIDE_CSS));
        document.head().unwrap().append_child(&style).unwrap();
    }
    let element: web_sys::HtmlElement = document.create_element("div").unwrap().dyn_into().unwrap();
    element.set_attribute("style", "width: 480px; height: 270px; display: grid").unwrap();
    document.body().unwrap().append_child(&element).unwrap();
    element
}

/// One slide of a deck in its own fit group, so nothing comes from the fit cache.
fn preview_data(group: &str) -> PreviewData {
    let slide = Slide {
        key: SlideKey("v1".to_owned()),
        part: SlidePart::Page { number: 1 },
        body: SlideBody::Lyrics { lines: vec!["Synthetic line one".to_owned(), "and two".to_owned()] },
    };
    let deck = Deck {
        deck_id: DeckId(group.to_owned()),
        fit_group: group.to_owned(),
        item_id: ItemId::from("item"),
        title: group.to_owned(),
        slides: vec![slide],
    };
    PreviewData {
        live: LiveSlide { deck, slide_index: 0, gap: false },
        layout: ScreenLayout { content: Rect::SCENE, masks: Vec::new() },
    }
}

/// Resolves after one turn of the microtask queue.
async fn microtask() {
    let _ =
        wasm_bindgen_futures::JsFuture::from(js_sys::Promise::resolve(&wasm_bindgen::JsValue::NULL)).await;
}

#[wasm_bindgen_test]
async fn a_preview_unmounted_while_it_measures_does_not_panic() {
    record_panics();
    // Where exactly the measuring waits (effects, the spawned task, the font check) depends on
    // the browser, so unmount after every number of microtasks up to well past all of them.
    for turns in 0..40 {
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
    gloo_timers::future::sleep(std::time::Duration::from_millis(200)).await;
    assert!(!PANICKED.with(Cell::get), "late work of an unmounted preview panicked");
}
