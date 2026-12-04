// SPDX-License-Identifier: GPL-3.0-or-later
//! Offscreen pixel tests of the screen (ADR 0032): the stage driven with explicit times, painted
//! at 1920×1080, and the pixels checked. They replace the WebDriver screen suite that ran the web
//! screen in WPE WebKit: black first frame, crossfade end states, masks, overlay, logo, pictures
//! and the calibration card. (The connection's behaviour, such as keeping the last slide while
//! the server is down, is in `tests/server.rs`.)

use std::sync::Arc;
use std::time::{Duration, Instant};

use sursum_protocol::{
    AssetId, Deck, DeckId, ExclusionZone, Insets, ItemId, LiveSlide, MaskMode, Overlay, Rect, Rev,
    ScreenLayout, ScreenProfile, ScreenState, Slide, SlideBody, SlideKey, SlidePart, TextFit,
};
use sursum_screen::paint::{Geometry, Painter};
use sursum_screen::picture::Picture;
use sursum_screen::stage::{Stage, Target};

const WIDTH: usize = 1920;
const CONTENT: Rect = Rect::new(48, 48, 1824, 984);

fn painter() -> Painter {
    Painter::new(sursum_font::bundled().expect("the bundled font"), Geometry::new(1920, 1080))
}

fn lyrics(key: &str, lines: &[&str]) -> Slide {
    Slide {
        key: SlideKey(key.into()),
        part: SlidePart::Page { number: 1 },
        body: SlideBody::Lyrics { lines: lines.iter().map(|line| (*line).to_owned()).collect() },
    }
}

fn picture_slide(asset: &str) -> Slide {
    Slide {
        key: SlideKey("img#0".into()),
        part: SlidePart::Picture,
        body: SlideBody::Image { asset_id: AssetId(asset.into()) },
    }
}

fn state(slides: Vec<Slide>, index: u32, overlay: Overlay, transition_ms: u32) -> ScreenState {
    let deck =
        Deck { deck_id: DeckId("deck".into()), item_id: ItemId::from("item"), title: "t".into(), slides };
    ScreenState {
        rev: Rev(1),
        live: Some(LiveSlide {
            deck,
            slide_index: index,
            gap: false,
            fit: TextFit { font_px: 100, wrapped: None },
        }),
        overlay,
        transition_ms,
        layout: ScreenLayout { content: CONTENT, masks: Vec::new() },
        calibration: None,
        logo: None,
    }
}

fn target(state: ScreenState) -> Target {
    Target { state, picture: None, logo: None }
}

fn song() -> Vec<Slide> {
    vec![lyrics("v1#0", &["Pierwsza zwrotka"]), lyrics("v2#0", &["Druga zwrotka", "i jeszcze jedna linia"])]
}

fn frame(painter: &mut Painter, stage: &Stage, now: Instant) -> Vec<u8> {
    let mut frame = vec![0; painter.geometry().frame_len()];
    painter.paint(&stage.view(now), &mut frame);
    frame
}

/// The pixel at `(x, y)` as red, green, blue.
fn rgb(frame: &[u8], x: usize, y: usize) -> [u8; 3] {
    let at = (y * WIDTH + x) * 4;
    [frame[at + 2], frame[at + 1], frame[at]]
}

/// The brightest channel anywhere in a scene rectangle.
fn brightest(frame: &[u8], rect: Rect) -> u8 {
    let mut brightest = 0;
    for y in rect.y as usize..(rect.y + rect.height) as usize {
        for x in rect.x as usize..(rect.x + rect.width) as usize {
            brightest = brightest.max(rgb(frame, x, y).into_iter().max().unwrap_or(0));
        }
    }
    brightest
}

fn is_black(frame: &[u8]) -> bool {
    frame.as_chunks::<4>().0.iter().all(|pixel| pixel[..3] == [0, 0, 0])
}

/// The columns with any lit pixel, leftmost and rightmost.
fn ink_columns(frame: &[u8]) -> Option<(usize, usize)> {
    let lit = |x: usize| (0..1080).any(|y| rgb(frame, x, y) != [0, 0, 0]);
    let left = (0..WIDTH).find(|x| lit(*x))?;
    let right = (0..WIDTH).rev().find(|x| lit(*x))?;
    Some((left, right))
}

/// The rows with any lit pixel, top and bottom.
fn ink_rows(frame: &[u8]) -> Option<(usize, usize)> {
    let lit = |y: usize| (0..WIDTH).any(|x| rgb(frame, x, y) != [0, 0, 0]);
    let top = (0..1080).find(|y| lit(*y))?;
    let bottom = (0..1080).rev().find(|y| lit(*y))?;
    Some((top, bottom))
}

fn png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).expect("encode");
    bytes.into_inner()
}

#[test]
fn the_first_frame_is_black() {
    let now = Instant::now();
    let stage = Stage::new(now);
    assert!(is_black(&frame(&mut painter(), &stage, now)));
    assert!(!stage.animating(now));
    assert_eq!(stage.probe().slide_key, "");
}

#[test]
fn text_is_white_on_black_centred_in_the_content_rectangle_at_the_servers_size() {
    let typeface = sursum_font::bundled().expect("the bundled font");
    let now = Instant::now();
    let mut stage = Stage::new(now);
    stage.show(target(state(vec![lyrics("v1#0", &["Pierwsza zwrotka"])], 0, Overlay::None, 0)), now);
    let frame = frame(&mut painter(), &stage, now);
    let (left, right) = ink_columns(&frame).expect("text is drawn");
    // The ink is centred and as wide as the server measured the row (less the side bearings).
    let advance = typeface.width_em("Pierwsza zwrotka") * 100.0;
    let ink = (right - left + 1) as f64;
    assert!(ink <= advance && ink > advance - 20.0, "ink {ink} px, advance {advance} px");
    let centre = (left + right) as f64 / 2.0;
    assert!((centre - 960.0).abs() < 6.0, "centred at {centre}");
    let (top, bottom) = ink_rows(&frame).expect("text is drawn");
    let middle = (top + bottom) as f64 / 2.0;
    assert!((middle - 540.0).abs() < 20.0, "vertically centred at {middle}");
    assert!(frame.as_chunks::<4>().0.iter().any(|pixel| pixel[..3] == [255, 255, 255]), "solid white text");
    assert_eq!(stage.probe().font_px, Some(100));
}

#[test]
fn a_crossfade_starts_on_the_old_slide_and_ends_exactly_on_the_new_one() {
    let start = Instant::now();
    let mut painter = painter();
    let mut stage = Stage::new(start);
    stage.show(target(state(song(), 0, Overlay::None, 0)), start);
    let first = frame(&mut painter, &stage, start);
    assert_eq!(stage.probe().transitions, 1);

    stage.show(target(state(song(), 1, Overlay::None, 250)), start);
    assert!(stage.animating(start));
    assert_eq!(frame(&mut painter, &stage, start), first, "the fade starts from the old slide");

    let halfway = start + Duration::from_millis(125);
    let middle = frame(&mut painter, &stage, halfway);
    assert_ne!(middle, first);
    // Both slides are opaque: no pixel is brighter than the brighter of the two layers, and a
    // pixel white in one and black in the other is half grey, never a dimmed screen.
    stage.tick(halfway);
    let end = start + Duration::from_millis(250);
    stage.tick(end);
    assert!(!stage.animating(end));
    let last = frame(&mut painter, &stage, end);
    let mut second = Stage::new(start);
    second.show(target(state(song(), 1, Overlay::None, 0)), start);
    assert_eq!(last, frame(&mut painter, &second, start), "the fade ends exactly on the new slide");
    let half_grey = (0..last.len() / 4).find(|pixel| {
        let at = pixel * 4;
        first[at] == 255 && last[at] == 0
    });
    let at = half_grey.expect("a pixel lit only in the first slide") * 4;
    assert!((120..=135).contains(&middle[at]), "halfway it is half grey: {}", middle[at]);
    // A pixel white in both slides stays white throughout: the layers are opaque, nothing dims.
    let both = (0..last.len() / 4).find(|pixel| first[pixel * 4] == 255 && last[pixel * 4] == 255);
    let both = both.expect("a pixel white in both slides") * 4;
    assert_eq!(middle[both..both + 3], [255, 255, 255], "a pixel lit in both slides dimmed halfway");
    assert_eq!(stage.probe().slide_key, "v2#0");
    assert_eq!(stage.probe().transitions, 2);
}

#[test]
fn a_new_snapshot_during_a_crossfade_finishes_it_and_fades_from_there() {
    let start = Instant::now();
    let mut painter = painter();
    let mut stage = Stage::new(start);
    stage.show(target(state(song(), 0, Overlay::None, 0)), start);
    stage.show(target(state(song(), 1, Overlay::None, 250)), start);
    let later = start + Duration::from_millis(100);
    let mut back = state(song(), 0, Overlay::None, 250);
    back.live.as_mut().expect("live").deck.deck_id = DeckId("other".into());
    stage.show(target(back), later);
    // The second slide counts as shown, and the third fades in over it from the start.
    assert_eq!(stage.probe().slide_key, "v2#0");
    let mut second = Stage::new(start);
    second.show(target(state(song(), 1, Overlay::None, 0)), start);
    assert_eq!(frame(&mut painter, &stage, later), frame(&mut painter, &second, start));
}

#[test]
fn the_same_slide_again_after_a_reconnect_changes_nothing() {
    let now = Instant::now();
    let mut stage = Stage::new(now);
    stage.show(target(state(song(), 0, Overlay::None, 250)), now);
    let settled = now + Duration::from_secs(1);
    stage.tick(settled);
    let before = stage.probe();
    stage.show(target(state(song(), 0, Overlay::None, 250)), settled);
    assert!(!stage.animating(settled));
    assert_eq!(stage.probe(), before);
}

#[test]
fn nothing_live_turns_the_screen_black_at_once() {
    let now = Instant::now();
    let mut painter = painter();
    let mut stage = Stage::new(now);
    stage.show(target(state(song(), 0, Overlay::None, 0)), now);
    let mut empty = state(song(), 0, Overlay::None, 250);
    empty.live = None;
    stage.show(target(empty), now);
    assert!(!stage.animating(now));
    assert!(is_black(&frame(&mut painter, &stage, now)));
    assert_eq!(stage.probe().slide_key, "");
}

#[test]
fn the_gap_after_an_item_is_an_empty_slide() {
    let now = Instant::now();
    let mut stage = Stage::new(now);
    let mut gap = state(song(), 1, Overlay::None, 0);
    gap.live.as_mut().expect("live").gap = true;
    stage.show(target(gap), now);
    assert!(is_black(&frame(&mut painter(), &stage, now)));
    assert_eq!(stage.probe().slide_key, "v2#0~gap");
}

#[test]
fn exclusion_zones_are_black_and_text_stays_in_the_content_rectangle() {
    let now = Instant::now();
    let mut stage = Stage::new(now);
    // A zone on the left half of the stage; the server put the text to its right.
    let zone = Rect::new(0, 0, 900, 1080);
    let mut masked = state(vec![lyrics("v1#0", &["Tekst obok strefy wykluczenia"])], 0, Overlay::None, 0);
    masked.layout = ScreenLayout { content: Rect::new(948, 48, 924, 984), masks: vec![zone] };
    masked.live.as_mut().expect("live").fit.font_px = 50;
    stage.show(target(masked), now);
    let frame = frame(&mut painter(), &stage, now);
    assert_eq!(brightest(&frame, zone), 0, "the zone is black");
    let (left, right) = ink_columns(&frame).expect("text is drawn");
    assert!(left >= 948 && right < 948 + 924, "text from {left} to {right}");
}

#[test]
fn a_mask_hides_whatever_is_under_it() {
    let now = Instant::now();
    let mut stage = Stage::new(now);
    let mut covered = state(vec![lyrics("v1#0", &["WWWWWWWWWWWW"])], 0, Overlay::None, 0);
    covered.layout.masks = vec![Rect::new(800, 0, 320, 1080)];
    stage.show(target(covered), now);
    let frame = frame(&mut painter(), &stage, now);
    assert_eq!(brightest(&frame, Rect::new(800, 0, 320, 1080)), 0);
    assert!(brightest(&frame, Rect::new(0, 0, 800, 1080)) == 255, "text left of the mask");
}

#[test]
fn black_from_the_first_snapshot_hides_the_live_slide_at_once() {
    let now = Instant::now();
    let mut stage = Stage::new(now);
    stage.show(target(state(song(), 0, Overlay::Black, 250)), now);
    assert!(is_black(&frame(&mut painter(), &stage, now)), "no fade: the slide never shows");
    assert_eq!(stage.probe().overlay, Overlay::Black);
}

#[test]
fn black_fades_in_over_the_slide_and_out_again() {
    let start = Instant::now();
    let mut painter = painter();
    let mut stage = Stage::new(start);
    stage.show(target(state(song(), 0, Overlay::None, 250)), start);
    let shown = start + Duration::from_secs(1);
    stage.tick(shown);
    let slide = frame(&mut painter, &stage, shown);
    stage.show(target(state(song(), 0, Overlay::Black, 250)), shown);
    let half = frame(&mut painter, &stage, shown + Duration::from_millis(125));
    let lit = slide.iter().position(|byte| *byte == 255).expect("a white pixel");
    assert!((120..=135).contains(&half[lit]), "half way to black: {}", half[lit]);
    assert!(is_black(&frame(&mut painter, &stage, shown + Duration::from_millis(250))));
    // Moving on under black stays hidden.
    let under = shown + Duration::from_millis(300);
    stage.show(target(state(song(), 1, Overlay::Black, 250)), under);
    for ms in [0, 100, 250, 400] {
        let at = under + Duration::from_millis(ms);
        stage.tick(at);
        assert!(is_black(&frame(&mut painter, &stage, at)), "{ms} ms after moving on under black");
    }
    let back = under + Duration::from_secs(1);
    stage.show(target(state(song(), 1, Overlay::None, 250)), back);
    assert!(is_black(&frame(&mut painter, &stage, back)));
    let end = back + Duration::from_millis(250);
    stage.tick(end);
    assert!(!is_black(&frame(&mut painter, &stage, end)));
}

#[test]
fn the_logo_is_centred_in_the_content_rectangle_and_never_larger_than_itself() {
    let now = Instant::now();
    let mut stage = Stage::new(now);
    let logo = Arc::new(Picture::decode(&png(200, 100, [255, 0, 0, 255])).expect("a picture"));
    let mut logo_state = state(song(), 0, Overlay::Logo, 250);
    logo_state.logo = Some(AssetId("logo.png".into()));
    stage.show(Target { state: logo_state, picture: None, logo: Some(Arc::clone(&logo)) }, now);
    let frame = frame(&mut painter(), &stage, now);
    // 200×100 at its own size, centred in the content rectangle (48 + 1824/2 = 960, 48 + 984/2 = 540).
    assert_eq!(rgb(&frame, 960, 540), [255, 0, 0]);
    assert_eq!(rgb(&frame, 862, 492), [255, 0, 0]);
    assert_eq!(rgb(&frame, 855, 540), [0, 0, 0]);
    assert_eq!(rgb(&frame, 960, 485), [0, 0, 0]);
    assert_eq!(ink_columns(&frame), Some((860, 1059)));
}

#[test]
fn black_stays_plain_black_with_a_logo_and_the_logo_stays_while_it_fades_out() {
    let start = Instant::now();
    let mut painter = painter();
    let mut stage = Stage::new(start);
    let logo = Arc::new(Picture::decode(&png(200, 100, [255, 0, 0, 255])).expect("a picture"));
    let with_logo = |overlay| {
        let mut state = state(vec![lyrics("v1#0", &["."])], 0, overlay, 250);
        state.logo = Some(AssetId("logo.png".into()));
        Target { state, picture: None, logo: Some(Arc::clone(&logo)) }
    };
    stage.show(with_logo(Overlay::Black), start);
    assert!(is_black(&frame(&mut painter, &stage, start)), "black is never the logo");
    let logo_time = start + Duration::from_secs(1);
    stage.show(with_logo(Overlay::Logo), logo_time);
    assert_eq!(rgb(&frame(&mut painter, &stage, logo_time), 960, 540), [255, 0, 0]);
    let off = logo_time + Duration::from_secs(1);
    stage.show(with_logo(Overlay::None), off);
    let fading = frame(&mut painter, &stage, off + Duration::from_millis(125));
    let [red, green, _] = rgb(&fading, 960, 540);
    assert!((120..=135).contains(&red) && green == 0, "the logo fades out: {red}");
}

#[test]
fn a_picture_is_shown_whole_inside_the_content_rectangle() {
    let now = Instant::now();
    let mut stage = Stage::new(now);
    let picture = Arc::new(Picture::decode(&png(100, 50, [0, 0, 255, 255])).expect("a picture"));
    let shown = state(vec![picture_slide("p.png")], 0, Overlay::None, 0);
    stage.show(Target { state: shown, picture: Some(picture), logo: None }, now);
    let frame = frame(&mut painter(), &stage, now);
    // 100×50 scaled to the full width of 1824 px: 912 px high, centred at y = 540.
    assert_eq!(rgb(&frame, 960, 540), [0, 0, 255]);
    assert_eq!(rgb(&frame, 50, 540), [0, 0, 255]);
    assert_eq!(rgb(&frame, 960, 90), [0, 0, 255]);
    assert_eq!(rgb(&frame, 960, 80), [0, 0, 0]);
    assert_eq!(rgb(&frame, 30, 540), [0, 0, 0]);
}

#[test]
fn a_picture_that_could_not_be_loaded_is_black() {
    let now = Instant::now();
    let mut stage = Stage::new(now);
    stage.show(target(state(vec![picture_slide("missing.png")], 0, Overlay::None, 0)), now);
    assert!(is_black(&frame(&mut painter(), &stage, now)));
    assert_eq!(stage.probe().slide_key, "img#0");
}

#[test]
fn the_calibration_card_covers_everything_while_someone_calibrates() {
    let now = Instant::now();
    let mut stage = Stage::new(now);
    let profile = ScreenProfile {
        safe_area: Insets { top: 48, right: 48, bottom: 48, left: 48 },
        exclusions: vec![ExclusionZone {
            name: "Strefa 1".into(),
            rect: Rect::new(300, 300, 300, 300),
            mask: MaskMode::Black,
        }],
    };
    let mut calibrating = state(song(), 0, Overlay::Black, 250);
    calibrating.calibration = Some(profile);
    calibrating.layout.content = Rect::new(648, 48, 1224, 984);
    stage.show(target(calibrating), now);
    let frame = frame(&mut painter(), &stage, now);
    assert_eq!(rgb(&frame, 60, 60 + 200), [0x10, 0x10, 0x10], "the card's background");
    assert_eq!(rgb(&frame, 120, 700), [0x5a, 0x5a, 0x5a], "a grid line");
    assert_eq!(rgb(&frame, 650, 500), [0x22, 0xc5, 0x5e], "the text rectangle's border");
    assert_eq!(rgb(&frame, 302, 450), [0xef, 0x44, 0x44], "the zone's border");
    let [red, green, _] = rgb(&frame, 450, 400);
    assert!(red > 100 && green < 50, "the zone is tinted red: {red} {green}");
    assert!(stage.probe().calibration);
}

#[test]
fn a_smaller_display_shows_the_whole_stage_scaled() {
    let now = Instant::now();
    let mut stage = Stage::new(now);
    let picture = Arc::new(Picture::decode(&png(16, 9, [0, 255, 0, 255])).expect("a picture"));
    let mut full = state(vec![picture_slide("p.png")], 0, Overlay::None, 0);
    full.layout.content = Rect::SCENE;
    stage.show(Target { state: full, picture: Some(picture), logo: None }, now);
    let mut small = Painter::new(sursum_font::bundled().expect("font"), Geometry::new(1280, 720));
    let mut frame = vec![0; small.geometry().frame_len()];
    small.paint(&stage.view(now), &mut frame);
    assert!(
        frame.as_chunks::<4>().0.iter().all(|pixel| pixel[..3] == [0, 255, 0]),
        "the whole display is the picture"
    );
}

#[test]
#[ignore = "a timing, not a check: cargo test --release -p sursum-screen -- --ignored --nocapture"]
fn how_long_a_crossfade_frame_takes() {
    let start = Instant::now();
    let mut painter = painter();
    let mut stage = Stage::new(start);
    stage.show(target(state(song(), 0, Overlay::None, 0)), start);
    let drawn = Instant::now();
    let _ = frame(&mut painter, &stage, start);
    let first = drawn.elapsed();
    stage.show(target(state(song(), 1, Overlay::None, 250)), start);
    let mut frame = vec![0; painter.geometry().frame_len()];
    painter.paint(&stage.view(start), &mut frame);
    let timed = Instant::now();
    for step in 0..60 {
        painter.paint(&stage.view(start + Duration::from_millis(step * 4)), &mut frame);
    }
    println!("drawing a slide: {first:?}; one crossfade frame: {:?}", timed.elapsed() / 60);
}

#[test]
fn a_character_outside_the_font_is_drawn_as_a_box_in_its_slot_not_left_out() {
    let typeface = sursum_font::bundled().expect("the bundled font");
    let now = Instant::now();
    let mut stage = Stage::new(now);
    stage.show(target(state(vec![lyrics("v1#0", &["℟"])], 0, Overlay::None, 0)), now);
    let frame = frame(&mut painter(), &stage, now);
    // One em at 100 px, centred: the slot runs from 910 to 1010; the box keeps to its middle.
    let (left, right) = ink_columns(&frame).expect("something is drawn for the character");
    assert!(left >= 910 && right <= 1010 && right - left > 50, "box from {left} to {right}");
    assert_eq!(typeface.width_em("℟"), 1.0, "the server measured one em for it");
    // Hollow: the middle of the box is black.
    let (top, bottom) = ink_rows(&frame).expect("drawn");
    assert_eq!(rgb(&frame, (left + right) / 2, (top + bottom) / 2), [0, 0, 0]);
}

#[test]
fn a_large_logo_takes_at_most_sixty_percent_of_the_content_rectangle() {
    let now = Instant::now();
    let mut stage = Stage::new(now);
    let logo = Arc::new(Picture::decode(&png(2000, 1000, [255, 0, 0, 255])).expect("a picture"));
    let mut logo_state = state(song(), 0, Overlay::Logo, 250);
    logo_state.logo = Some(AssetId("logo.png".into()));
    stage.show(Target { state: logo_state, picture: None, logo: Some(logo) }, now);
    let frame = frame(&mut painter(), &stage, now);
    // 60 % of 1824 is 1094.4 px wide (and then 547.2 px high, within 60 % of 984), centred at 960.
    let (left, right) = ink_columns(&frame).expect("the logo");
    let (top, bottom) = ink_rows(&frame).expect("the logo");
    let (width, height) = (right - left + 1, bottom - top + 1);
    assert!((1092..=1096).contains(&width), "{width} px wide");
    assert!((545..=549).contains(&height), "{height} px high");
    assert!(((left + right) / 2).abs_diff(960) <= 1 && ((top + bottom) / 2).abs_diff(540) <= 1);
}

/// Lifts the cover (`cover`, with a red logo for `Overlay::Logo`) and changes the content to
/// `next` in one snapshot, as tapping an item under black or the logo does, and checks every
/// frame of the fade-out: nothing of the old slide may show, only the cover fading over the new
/// content.
fn lifting_the_cover_shows_only_the_new_content(
    cover: Overlay,
    next: Vec<Slide>,
    next_picture: Option<Arc<Picture>>,
) {
    let start = Instant::now();
    let mut painter = painter();
    let logo = Arc::new(Picture::decode(&png(200, 100, [255, 0, 0, 255])).expect("a picture"));
    let with = |state: ScreenState, picture: Option<Arc<Picture>>| {
        let mut state = state;
        state.logo = Some(AssetId("logo.png".into()));
        Target { state, picture, logo: Some(Arc::clone(&logo)) }
    };
    let verse = vec![lyrics("v1#0", &["Stara zwrotka pod logo"])];
    let mut stage = Stage::new(start);
    stage.show(with(state(verse.clone(), 0, Overlay::None, 250), None), start);
    let shown = start + Duration::from_secs(1);
    stage.tick(shown);
    let old = frame(&mut painter, &stage, shown);
    stage.show(with(state(verse, 0, cover, 250), None), shown);
    let covered = shown + Duration::from_secs(1);
    stage.tick(covered);
    let cover_frame = frame(&mut painter, &stage, covered);

    let mut next_state = state(next, 0, Overlay::None, 250);
    next_state.live.as_mut().expect("live").deck.deck_id = DeckId("next".into());
    // Its own painter: a painter keeps layers by id, and each stage numbers its layers from 1.
    let mut alone = Stage::new(start);
    alone.show(with(next_state.clone(), next_picture.clone()), start);
    let settled = start + Duration::from_secs(1);
    alone.tick(settled);
    let new = frame(&mut self::painter(), &alone, settled);

    stage.show(with(next_state, next_picture), covered);
    // Pixels the old slide lights and neither the cover nor the new content does.
    let old_only: Vec<usize> = (0..old.len())
        .filter(|byte| byte % 4 != 3 && old[*byte] > 0 && new[*byte] == 0 && cover_frame[*byte] == 0)
        .collect();
    assert!(!old_only.is_empty(), "the test needs pixels only the old slide lights");
    for ms in (0..=300).step_by(10) {
        let at = covered + Duration::from_millis(ms);
        stage.tick(at);
        let frame = frame(&mut painter, &stage, at);
        let seen = old_only.iter().filter(|byte| frame[**byte] > 0).count();
        assert_eq!(seen, 0, "the old slide shows {ms} ms into lifting the cover");
    }
    let end = covered + Duration::from_secs(1);
    stage.tick(end);
    assert_eq!(frame(&mut painter, &stage, end), new, "the new content alone in the end");
}

fn blue_picture() -> (Vec<Slide>, Option<Arc<Picture>>) {
    // Narrower than the content rectangle, so the old verse's ends lie outside it.
    let picture = Arc::new(Picture::decode(&png(100, 100, [0, 0, 255, 255])).expect("a picture"));
    (vec![picture_slide("p.png")], Some(picture))
}

#[test]
fn a_picture_tapped_under_the_logo_appears_without_the_old_slide() {
    let (slides, picture) = blue_picture();
    lifting_the_cover_shows_only_the_new_content(Overlay::Logo, slides, picture);
}

#[test]
fn a_picture_tapped_under_black_appears_without_the_old_slide() {
    let (slides, picture) = blue_picture();
    lifting_the_cover_shows_only_the_new_content(Overlay::Black, slides, picture);
}

#[test]
fn a_verse_tapped_under_the_logo_appears_without_the_old_slide() {
    lifting_the_cover_shows_only_the_new_content(Overlay::Logo, vec![lyrics("v2#0", &["Inna"])], None);
}

#[test]
fn without_a_cover_a_new_slide_still_crossfades() {
    let start = Instant::now();
    let mut stage = Stage::new(start);
    stage.show(target(state(song(), 0, Overlay::None, 0)), start);
    stage.show(target(state(song(), 1, Overlay::None, 250)), start);
    assert!(stage.animating(start), "a crossfade, not a cut");
    // A cover that is only part-way up does not count: the crossfade stays.
    let mut stage = Stage::new(start);
    stage.show(target(state(song(), 0, Overlay::None, 0)), start);
    stage.show(target(state(song(), 0, Overlay::Black, 250)), start);
    let halfway = start + Duration::from_millis(125);
    stage.show(target(state(song(), 1, Overlay::None, 250)), halfway);
    assert!(stage.view(halfway).incoming.is_some(), "under a half-raised cover the slide crossfades");
}
