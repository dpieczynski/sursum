// SPDX-License-Identifier: GPL-3.0-or-later
//! A static preview of one slide for the remote: the same stage and slide component as the
//! screen, in the font size the server chose for the screen (ADR 0031), without transitions.

use leptos::prelude::*;
use sursum_protocol::{LiveSlide, ScreenLayout, SlideBody};

use crate::slide_view::SlideView;
use crate::stage::Stage;

/// What a preview shows.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewData {
    pub live: LiveSlide,
    pub layout: ScreenLayout,
}

/// A scaled preview. `dimmed` greys the content out (e.g. while the screen is black).
#[component]
pub fn SlidePreview(
    #[prop(into)] data: Signal<Option<PreviewData>>,
    #[prop(into, optional)] dimmed: Signal<bool>,
    #[prop(into, optional)] class: String,
) -> impl IntoView {
    let content = move || {
        data.get().and_then(|data| {
            let slide = crate::shown::shown_slide(&data.live)?;
            let font_px = data.live.fit.font_px;
            let masks = data.layout.masks.clone();
            Some(view! {
                <div class="sursum-layer sursum-opaque">
                    <SlideView slide content=data.layout.content font_px />
                </div>
                {masks
                    .into_iter()
                    .map(|rect| {
                        let style = format!(
                            "left:{}px;top:{}px;width:{}px;height:{}px;",
                            rect.x,
                            rect.y,
                            rect.width,
                            rect.height,
                        );
                        view! { <div class="sursum-mask sursum-mask-preview" style=style></div> }
                    })
                    .collect_view()}
            })
        })
    };

    // Test hooks: the size and number of rows drawn, compared with the screen in end-to-end tests.
    let font_px_attr = move || data.with(|data| data.as_ref().map(|data| data.live.fit.font_px.to_string()));
    let line_count_attr =
        move || data.with(|data| data.as_ref().map(|data| line_count(&data.live).to_string()));
    let opacity = move || if dimmed.get() { "0.35" } else { "1" };

    view! {
        <Stage class=format!("sursum-preview {class}")>
            <div
                class="sursum-layer"
                style:opacity=opacity
                data-font-px=font_px_attr
                data-line-count=line_count_attr
            >
                {content}
            </div>
        </Stage>
    }
}

/// Number of rows on the previewed slide (exposed for tests comparing preview and screen).
fn line_count(live: &LiveSlide) -> usize {
    match crate::shown::shown_slide(live).map(|slide| slide.body) {
        Some(SlideBody::Lyrics { lines } | SlideBody::Text { lines, .. }) => lines.len(),
        _ => 0,
    }
}
