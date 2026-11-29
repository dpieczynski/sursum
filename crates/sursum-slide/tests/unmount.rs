// SPDX-License-Identifier: GPL-3.0-or-later
//! Components that outlive nothing (`just test-wasm`): on the remote a preview is mounted and
//! unmounted many times (every editor preview refresh), and work it started may finish after it is
//! gone. A panic in WebAssembly leaves the whole remote dead until a reload, so such late work must
//! notice that its signals were disposed instead of reading them, and must not leave wrong results
//! behind (a font size measured in a detached element). The screen's transition loop gets the same
//! treatment, and a snapshot that arrives while it waits for a frame wins over the one it carries.

#![cfg(target_arch = "wasm32")]

use std::cell::Cell;
use std::sync::Once;
use std::time::Duration;

use leptos::prelude::*;
use sursum_protocol::{
    Deck, DeckId, ItemId, LiveSlide, Overlay, Rect, Rev, ScreenLayout, ScreenState, Slide, SlideBody,
    SlideKey, SlidePart,
};
use sursum_slide::fit::fit_deck;
use sursum_slide::{LayeredStage, PreviewData, SlidePreview};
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

/// A measurer inside an unscaled stage, like the one `SlidePreview` and `LayeredStage` use.
fn measurer() -> web_sys::HtmlElement {
    add_slide_css();
    let document = document();
    let stage: web_sys::HtmlElement = document.create_element("div").unwrap().dyn_into().unwrap();
    stage.set_class_name("sursum-stage");
    let measurer: web_sys::HtmlElement = document.create_element("div").unwrap().dyn_into().unwrap();
    measurer.set_class_name("sursum-layer sursum-measure");
    stage.append_child(&measurer).unwrap();
    document.body().unwrap().append_child(&stage).unwrap();
    measurer
}

/// A deck in its own fit group (so nothing comes from the fit cache) with two slides of long lines:
/// the right size is well below the largest, which is what a detached measurer would report.
fn deck(group: &str) -> Deck {
    let lines = vec!["Synthetic line that is long enough to need a smaller size on the screen".to_owned(); 8];
    let slide = |index: usize| Slide {
        key: SlideKey(format!("v{index}")),
        part: SlidePart::Page { number: 1 },
        body: SlideBody::Lyrics { lines: lines.clone() },
    };
    Deck {
        deck_id: DeckId(group.to_owned()),
        fit_group: group.to_owned(),
        item_id: ItemId::from("item"),
        title: group.to_owned(),
        slides: vec![slide(0), slide(1)],
    }
}

fn whole_scene() -> ScreenLayout {
    ScreenLayout { content: Rect::SCENE, masks: Vec::new() }
}

fn preview_data(group: &str) -> PreviewData {
    PreviewData { live: LiveSlide { deck: deck(group), slide_index: 0, gap: false }, layout: whole_scene() }
}

/// What the screen gets when slide `slide_index` of `deck` is live, cut without a crossfade.
fn snapshot(deck: &Deck, slide_index: u32) -> ScreenState {
    ScreenState {
        rev: Rev(slide_index + 1),
        live: Some(LiveSlide { deck: deck.clone(), slide_index, gap: false }),
        upcoming: None,
        overlay: Overlay::None,
        transition_ms: 0,
        layout: whole_scene(),
        calibration: None,
        logo: None,
    }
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
async fn a_preview_unmounted_while_it_measures_does_not_panic_or_spoil_the_size() {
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

    // A size measured in a detached element would be the largest and stay cached for the song.
    let measurer = measurer();
    let right = fit_deck(&deck("unmount-fresh"), Rect::SCENE, &measurer).await;
    for turns in 0..TURNS {
        let fit = fit_deck(&deck(&format!("unmount-{turns}")), Rect::SCENE, &measurer).await;
        assert_eq!(fit, right, "the song unmounted after {turns} turns keeps a wrong size");
    }
}

#[wasm_bindgen_test]
async fn a_screen_unmounted_during_a_transition_does_not_panic() {
    watch_panics();
    // The snapshot outlives the stage, as the screen app's state signal would.
    let state = RwSignal::new(None::<ScreenState>);
    for turns in 0..TURNS {
        let parent = container();
        let mounted = leptos::mount::mount_to(parent.clone(), move || {
            view! { <LayeredStage state=state /> }
        });
        state.set(Some(snapshot(&deck(&format!("screen-unmount-{turns}")), 0)));
        for _ in 0..turns {
            microtask().await;
        }
        drop(mounted);
        parent.remove();
    }
    // Snapshots keep coming after the stage is gone.
    state.set(Some(snapshot(&deck("screen-unmount-after"), 1)));
    sleep_ms(200).await;
    assert!(!panicked(), "the transition loop of an unmounted screen panicked");
}

#[wasm_bindgen_test]
async fn a_snapshot_arriving_while_the_screen_waits_for_a_frame_wins() {
    watch_panics();
    let deck = deck("frame-window");
    // Fitted in advance, so the transition goes straight to the frame it waits for (16 ms).
    let _ = fit_deck(&deck, Rect::SCENE, &measurer()).await;
    let state = RwSignal::new(None::<ScreenState>);
    let parent = container();
    let _mounted = leptos::mount::mount_to(parent.clone(), move || {
        view! { <LayeredStage state=state /> }
    });
    sleep_ms(50).await;

    state.set(Some(snapshot(&deck, 0)));
    // Microtasks run first: the transition has drawn slide 0 into the hidden layer and waits.
    sleep_ms(4).await;
    state.set(Some(snapshot(&deck, 1)));
    sleep_ms(200).await;

    let shown = parent.query_selector("[data-transitions]").unwrap().expect("the screen layer");
    assert_eq!(shown.get_attribute("data-slide-key").as_deref(), Some("v1"));
    assert_eq!(
        shown.get_attribute("data-transitions").as_deref(),
        Some("1"),
        "the superseded slide was shown before the newer one"
    );
    assert!(!panicked());
}
