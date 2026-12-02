// SPDX-License-Identifier: GPL-3.0-or-later
//! The screen against a stand-in server on localhost, offscreen: it follows snapshots, keeps the
//! last slide while the server is down, reconnects without a visible transition, turns black
//! when the server comes back with nothing live or speaks another protocol, shows a picture
//! only once it is fetched and decoded, and never counts as connected while it cannot draw. The real server is exercised by `just e2e`, whose remote
//! tests watch this screen too.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use sursum_protocol::{
    AssetId, ClientMsg, Deck, DeckId, ItemId, LiveSlide, Overlay, PROTOCOL_VERSION, Rect, Rev, ScreenLayout,
    ScreenState, ServerMsg, Slide, SlideBody, SlideKey, SlidePart, TextFit,
};
use sursum_screen::health::Health;
use sursum_screen::output::Output;
use sursum_screen::output::offscreen::Offscreen;
use sursum_screen::paint::Geometry;
use sursum_screen::stage::Probe;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio_tungstenite::tungstenite::Message;

/// What the stand-in server answers.
#[derive(Clone)]
struct Answers {
    protocol: u16,
    state: ScreenState,
    /// The picture served for every `/assets/…`, after a delay.
    picture: Option<(Vec<u8>, Duration)>,
}

/// A server on a fixed port that can stop (closing every connection) and start again.
struct StandIn {
    address: SocketAddr,
    hellos: Arc<AtomicUsize>,
    tasks: Option<JoinSet<()>>,
}

impl StandIn {
    async fn start(answers: Answers) -> StandIn {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let mut stand_in = StandIn { address, hellos: Arc::new(AtomicUsize::new(0)), tasks: None };
        stand_in.serve(listener, answers);
        stand_in
    }

    async fn restart(&mut self, answers: Answers) {
        self.stop().await;
        let listener = TcpListener::bind(self.address).await.expect("bind the same port again");
        self.serve(listener, answers);
    }

    /// Stops listening and closes every connection, and returns once the port is free.
    async fn stop(&mut self) {
        if let Some(mut tasks) = self.tasks.take() {
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
        }
    }

    fn serve(&mut self, listener: TcpListener, answers: Answers) {
        let mut tasks = JoinSet::new();
        let hellos = Arc::clone(&self.hellos);
        let (spawn, mut connections) = tokio::sync::mpsc::unbounded_channel();
        tasks.spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let _ = spawn.send(stream);
            }
        });
        tasks.spawn(async move {
            let mut open = JoinSet::new();
            while let Some(stream) = connections.recv().await {
                open.spawn(answer(stream, answers.clone(), Arc::clone(&hellos)));
            }
        });
        self.tasks = Some(tasks);
    }
}

async fn answer(mut stream: tokio::net::TcpStream, answers: Answers, hellos: Arc<AtomicUsize>) {
    let mut start = [0_u8; 12];
    let Ok(read) = stream.peek(&mut start).await else { return };
    if start[..read].starts_with(b"GET /assets/") {
        let Some((bytes, delay)) = answers.picture else { return };
        tokio::time::sleep(delay).await;
        let header =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len());
        let _ = stream.write_all(header.as_bytes()).await;
        let _ = stream.write_all(&bytes).await;
        return;
    }
    let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await else { return };
    let Some(Ok(Message::Text(hello))) = socket.next().await else { return };
    let Ok(ClientMsg::Hello { .. }) = serde_json::from_str(&hello) else { return };
    hellos.fetch_add(1, Ordering::SeqCst);
    let send = |message: &ServerMsg| Message::text(serde_json::to_string(message).expect("json"));
    let welcome = ServerMsg::Welcome { protocol: answers.protocol, build_id: "stand-in".into() };
    if socket.send(send(&welcome)).await.is_err() || answers.protocol != PROTOCOL_VERSION {
        return;
    }
    let _ = socket.send(send(&ServerMsg::Screen { state: answers.state })).await;
    while let Some(Ok(_)) = socket.next().await {}
}

fn state(slides: Vec<Slide>) -> ScreenState {
    let deck =
        Deck { deck_id: DeckId("deck".into()), item_id: ItemId::from("item"), title: "t".into(), slides };
    ScreenState {
        rev: Rev(1),
        live: Some(LiveSlide {
            deck,
            slide_index: 0,
            gap: false,
            fit: TextFit { font_px: 100, wrapped: None },
        }),
        overlay: Overlay::None,
        transition_ms: 250,
        layout: ScreenLayout { content: Rect::new(48, 48, 1824, 984), masks: Vec::new() },
        calibration: None,
        logo: None,
    }
}

fn verse() -> ScreenState {
    state(vec![Slide {
        key: SlideKey("v1#0".into()),
        part: SlidePart::Page { number: 1 },
        body: SlideBody::Lyrics { lines: vec!["Ta sama zwrotka".into()] },
    }])
}

fn picture_state() -> ScreenState {
    state(vec![Slide {
        key: SlideKey("img#0".into()),
        part: SlidePart::Picture,
        body: SlideBody::Image { asset_id: AssetId("p.png".into()) },
    }])
}

fn answers(state: ScreenState) -> Answers {
    Answers { protocol: PROTOCOL_VERSION, state, picture: None }
}

/// A screen running on threads of its own; dropping it stops it (its network runtime goes, so
/// its render loop sees the updates end and returns).
struct RunningScreen {
    runtime: Option<tokio::runtime::Runtime>,
}

impl Drop for RunningScreen {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// Starts a screen that follows `address` and writes into `folder`.
fn start_screen(address: SocketAddr, folder: &Path) -> RunningScreen {
    let output = Offscreen::new(folder, 1920, 1080).expect("offscreen");
    start_screen_on(address, Box::new(output))
}

/// Starts a screen that follows `address` and draws on `output`.
fn start_screen_on(address: SocketAddr, mut output: Box<dyn Output + Send>) -> RunningScreen {
    let (updates, received) = std::sync::mpsc::channel();
    let health = Health::default();
    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().expect("runtime");
    runtime.spawn(sursum_screen::feed::run(address.to_string(), health.clone(), updates));
    std::thread::spawn(move || {
        let typeface = sursum_font::bundled().expect("font");
        let _ = sursum_screen::run::run(output.as_mut(), typeface, &received, &health);
    });
    RunningScreen { runtime: Some(runtime) }
}

/// An output with no display: a screen that cannot draw.
struct NoDisplay;

impl Output for NoDisplay {
    fn geometry(&mut self) -> Option<Geometry> {
        None
    }

    fn present(&mut self, _frame: &[u8]) -> std::io::Result<()> {
        Ok(())
    }
}

fn probe(folder: &Path) -> Option<Probe> {
    serde_json::from_slice(&std::fs::read(folder.join("shown.json")).ok()?).ok()
}

fn frame(folder: &Path) -> Option<image::RgbaImage> {
    Some(image::load_from_memory(&std::fs::read(folder.join("frame.png")).ok()?).ok()?.to_rgba8())
}

fn is_black(frame: &image::RgbaImage) -> bool {
    frame.pixels().all(|pixel| pixel.0[..3] == [0, 0, 0])
}

async fn wait_for(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn the_screen_is_black_before_any_server_answers() {
    let folder = tempfile::tempdir().expect("folder");
    // Nothing listens on this port.
    let unused = TcpListener::bind("127.0.0.1:0").await.expect("bind").local_addr().expect("address");
    let _screen = start_screen(unused, folder.path());
    wait_for("the first frame", || frame(folder.path()).is_some()).await;
    assert!(is_black(&frame(folder.path()).expect("a frame")));
    assert_eq!(probe(folder.path()).expect("shown").slide_key, "");
}

#[tokio::test]
async fn the_last_slide_stays_while_the_server_is_down_and_a_reconnect_shows_no_transition() {
    let folder = tempfile::tempdir().expect("folder");
    let mut server = StandIn::start(answers(verse())).await;
    let _screen = start_screen(server.address, folder.path());
    let shown = |folder: &Path| probe(folder).is_some_and(|probe| probe.slide_key == "v1#0");
    wait_for("the verse", || shown(folder.path())).await;
    let before = probe(folder.path()).expect("shown");
    assert_eq!(before.transitions, 1);
    assert!(!is_black(&frame(folder.path()).expect("a frame")));

    server.stop().await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(probe(folder.path()), Some(before.clone()), "the slide stays while the server is down");
    assert!(!is_black(&frame(folder.path()).expect("a frame")));

    let hellos = server.hellos.load(Ordering::SeqCst);
    server.restart(answers(verse())).await;
    wait_for("a reconnect", || server.hellos.load(Ordering::SeqCst) > hellos).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(probe(folder.path()), Some(before), "the same slide again: no transition");
}

#[tokio::test]
async fn a_server_that_comes_back_with_nothing_live_turns_the_screen_black() {
    let folder = tempfile::tempdir().expect("folder");
    let mut server = StandIn::start(answers(verse())).await;
    let _screen = start_screen(server.address, folder.path());
    wait_for("the verse", || probe(folder.path()).is_some_and(|probe| probe.slide_key == "v1#0")).await;
    let mut nothing = verse();
    nothing.live = None;
    server.restart(answers(nothing)).await;
    wait_for("black", || probe(folder.path()).is_some_and(|probe| probe.slide_key.is_empty())).await;
    assert!(is_black(&frame(folder.path()).expect("a frame")));
}

#[tokio::test]
async fn a_server_of_another_protocol_turns_the_screen_black() {
    let folder = tempfile::tempdir().expect("folder");
    let mut server = StandIn::start(answers(verse())).await;
    let _screen = start_screen(server.address, folder.path());
    wait_for("the verse", || probe(folder.path()).is_some_and(|probe| probe.slide_key == "v1#0")).await;
    server.restart(Answers { protocol: PROTOCOL_VERSION + 1, ..answers(verse()) }).await;
    wait_for("black", || probe(folder.path()).is_some_and(|probe| probe.slide_key.is_empty())).await;
    assert!(is_black(&frame(folder.path()).expect("a frame")));
}

#[tokio::test]
async fn a_picture_is_shown_only_once_it_is_fetched_and_decoded() {
    let folder = tempfile::tempdir().expect("folder");
    let image = image::RgbaImage::from_pixel(16, 9, image::Rgba([0, 0, 255, 255]));
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).expect("encode");
    let mut slides = state(vec![Slide {
        key: SlideKey("img#0".into()),
        part: SlidePart::Picture,
        body: SlideBody::Image { asset_id: AssetId("p.png".into()) },
    }]);
    slides.transition_ms = 0;
    let delay = Duration::from_millis(800);
    let server =
        StandIn::start(Answers { picture: Some((png.into_inner(), delay)), ..answers(slides) }).await;
    let started = Instant::now();
    let _screen = start_screen(server.address, folder.path());
    wait_for("the picture", || probe(folder.path()).is_some_and(|probe| probe.slide_key == "img#0")).await;
    assert!(started.elapsed() >= delay, "shown before the picture arrived");
    let frame = frame(folder.path()).expect("a frame");
    assert_eq!(frame.get_pixel(960, 540).0[..3], [0, 0, 255]);
}

#[tokio::test]
async fn another_protocol_takes_down_the_calibration_card_and_the_logo_too() {
    let folder = tempfile::tempdir().expect("folder");
    let logo = image::RgbaImage::from_pixel(64, 64, image::Rgba([200, 30, 30, 255]));
    let mut png = std::io::Cursor::new(Vec::new());
    logo.write_to(&mut png, image::ImageFormat::Png).expect("encode");
    let mut logo_up = verse();
    logo_up.overlay = Overlay::Logo;
    logo_up.logo = Some(AssetId("logo.png".into()));
    let mut server =
        StandIn::start(Answers { picture: Some((png.into_inner(), Duration::ZERO)), ..answers(logo_up) })
            .await;
    let _screen = start_screen(server.address, folder.path());
    wait_for("the logo", || {
        frame(folder.path()).is_some_and(|frame| frame.get_pixel(960, 540).0[..3] == [200, 30, 30])
    })
    .await;
    server.restart(Answers { protocol: PROTOCOL_VERSION + 1, ..answers(verse()) }).await;
    wait_for("black", || frame(folder.path()).is_some_and(|frame| is_black(&frame))).await;

    let mut calibrating = verse();
    calibrating.calibration = Some(sursum_protocol::ScreenProfile::default());
    server.restart(answers(calibrating)).await;
    wait_for("the card", || probe(folder.path()).is_some_and(|probe| probe.calibration)).await;
    server.restart(Answers { protocol: PROTOCOL_VERSION + 1, ..answers(verse()) }).await;
    wait_for("black", || {
        probe(folder.path()).is_some_and(|probe| !probe.calibration)
            && frame(folder.path()).is_some_and(|frame| is_black(&frame))
    })
    .await;
}

#[tokio::test]
async fn a_picture_that_failed_to_load_appears_once_a_later_snapshot_brings_it() {
    let folder = tempfile::tempdir().expect("folder");
    let image = image::RgbaImage::from_pixel(16, 9, image::Rgba([0, 0, 255, 255]));
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).expect("encode");
    let mut slides = picture_state();
    slides.transition_ms = 0;
    // The first server cannot serve the picture: the slide shows black.
    let mut server = StandIn::start(answers(slides.clone())).await;
    let _screen = start_screen(server.address, folder.path());
    wait_for("the slide", || probe(folder.path()).is_some_and(|probe| probe.slide_key == "img#0")).await;
    assert!(is_black(&frame(folder.path()).expect("a frame")));
    // The same snapshot again, now with the picture: it is drawn.
    server.restart(Answers { picture: Some((png.into_inner(), Duration::ZERO)), ..answers(slides) }).await;
    wait_for("the picture", || {
        frame(folder.path()).is_some_and(|frame| frame.get_pixel(960, 540).0[..3] == [0, 0, 255])
    })
    .await;
}

#[tokio::test]
async fn black_does_not_wait_for_a_picture_it_hides() {
    let folder = tempfile::tempdir().expect("folder");
    let image = image::RgbaImage::from_pixel(16, 9, image::Rgba([0, 0, 255, 255]));
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).expect("encode");
    let mut hidden = picture_state();
    hidden.overlay = Overlay::Black;
    // Fetching the picture would take ten seconds.
    let server = StandIn::start(Answers {
        picture: Some((png.into_inner(), Duration::from_secs(10))),
        ..answers(hidden)
    })
    .await;
    let started = Instant::now();
    let _screen = start_screen(server.address, folder.path());
    wait_for("black", || probe(folder.path()).is_some_and(|probe| probe.overlay == Overlay::Black)).await;
    assert!(started.elapsed() < Duration::from_secs(5), "black waited for the hidden picture");
}

#[tokio::test]
async fn a_screen_that_cannot_draw_never_counts_as_connected() {
    let server = StandIn::start(answers(verse())).await;
    let _screen = start_screen_on(server.address, Box::new(NoDisplay));
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(server.hellos.load(Ordering::SeqCst), 0, "a screen with no display said hello");
}
