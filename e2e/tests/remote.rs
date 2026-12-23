// SPDX-License-Identifier: GPL-3.0-or-later
//! Remote tests: operating the screen (the real `sursum-screen`, offscreen) from the remote page,
//! and text drawn at the server's size fitting in the preview (ADR 0031).
//! The remote runs on Chromium, or on WebKitGTK with `SURSUM_E2E_REMOTE_BROWSER=webkitgtk`
//! (ADR 0021). Ignored by default: run them with `just e2e`.

use std::time::Duration;

use anyhow::Context as _;

use sursum_e2e::{
    Browser, Server, attribute, click_until_shown, open_tab, shown_text, typed, wait_for_slide, wait_until,
    with_engine, with_screen,
};
use thirtyfour::prelude::*;

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn buttons_on_the_remote_drive_the_screen() -> anyhow::Result<()> {
    let server = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    with_screen(server.addr, async |screen| {
        with_engine(Browser::for_remote(), 1280, 800, async |remote| {
            remote.goto(server.url("/remote/")).await?;
            let next = remote.query(By::Css("[data-testid=next]")).first().await?;
            next.wait_until().clickable().await?;
            // Wait for the connection before clicking.
            wait_until(Duration::from_secs(10), || async {
                remote.find(By::Css("[data-testid=status-connected]")).await.is_ok()
            })
            .await?;
            next.click().await?;
            wait_for_slide(screen, "v1#").await?;
            remote.find(By::Css("[data-testid=black]")).await?.click().await?;
            wait_until(Duration::from_secs(5), || async { screen.attribute("data-overlay") == "black" })
                .await?;
            // Black is a toggle: one more tap shows the slide again.
            remote.find(By::Css("[data-testid=black]")).await?.click().await?;
            wait_until(Duration::from_secs(5), || async { screen.attribute("data-overlay") == "none" })
                .await?;
            Ok(())
        })
        .await
    })
    .await
}

/// Waits until the remote's "next" can be pressed: connected and with its first snapshot (the
/// connection status can come first, and a disabled button ignores a click).
async fn ready_to_press_next(remote: &WebDriver) -> anyhow::Result<()> {
    let script =
        "const next = document.querySelector('[data-testid=next]'); return !!next && !next.disabled;";
    wait_until(Duration::from_secs(10), || async {
        remote.execute(script, Vec::new()).await.is_ok_and(|ready| ready.json().as_bool() == Some(true))
    })
    .await
    .context("the remote's next button never became enabled")
}

/// Blocks the page's only thread and asks the test, with synchronous requests to the port in
/// `arguments[0]`, whether to go on; the first request tells the test the page is frozen. Once
/// the test says "go", presses "next" before the page could read anything that arrived
/// meanwhile, so the press carries the revision from before. Returns "pressed", or "disabled"
/// if the button could not be pressed.
const PRESS_NEXT_WHEN_TOLD: &str = "
    const [port] = arguments;
    const ask = () => {
        const request = new XMLHttpRequest();
        request.open('GET', `http://127.0.0.1:${port}/`, false);
        request.send();
        return request.responseText;
    };
    while (ask() !== 'go') {
        const until = performance.now() + 20;
        while (performance.now() < until) {}
    }
    const next = document.querySelector('[data-testid=next]');
    const enabled = !next.disabled;
    next.click();
    return enabled ? 'pressed' : 'disabled';";

/// Answers the frozen page (see `PRESS_NEXT_WHEN_TOLD`): reports its first request on `frozen`,
/// and answers "wait" until `go` turns true, then "go".
async fn freeze_control(
    listener: tokio::net::TcpListener,
    frozen: tokio::sync::oneshot::Sender<()>,
    go: tokio::sync::watch::Receiver<bool>,
) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let mut frozen = Some(frozen);
    while let Ok((mut stream, _)) = listener.accept().await {
        let mut request = [0_u8; 1024];
        let _ = stream.read(&mut request).await;
        if let Some(frozen) = frozen.take() {
            let _ = frozen.send(());
        }
        let body = if *go.borrow() { "go" } else { "wait" };
        let answer = format!(
            "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Type: text/plain\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(answer.as_bytes()).await;
    }
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn a_stale_next_from_a_second_remote_is_refused_and_the_screen_advances_once() -> anyhow::Result<()> {
    let server = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    server.remote("setup").await?.command(sursum_protocol::Command::GoToItemNumber { number: 1 }).await?;
    with_screen(server.addr, async |screen| {
        wait_for_slide(screen, "v1#").await?;
        let first = screen.attribute("data-slide-key");
        // Two operators: the first on Chromium, the second on the remote engine under test (WebKit's
        // drivers allow one session at a time).
        with_engine(Browser::Chromium, 1280, 800, async |first_remote| {
            with_engine(Browser::for_remote(), 1280, 800, async |second_remote| {
                first_remote.goto(server.url("/remote/")).await?;
                second_remote.goto(server.url("/remote/")).await?;
                ready_to_press_next(first_remote).await?;
                ready_to_press_next(second_remote).await?;
                // The second operator's page freezes; the first presses "next"; only once that
                // reached the screen does the second press "next", having seen the slide from
                // before.
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
                let port = listener.local_addr()?.port();
                let (frozen_tx, frozen_rx) = tokio::sync::oneshot::channel();
                let (go_tx, go_rx) = tokio::sync::watch::channel(false);
                let control = tokio::spawn(freeze_control(listener, frozen_tx, go_rx));
                let second_press = second_remote.execute(PRESS_NEXT_WHEN_TOLD, vec![serde_json::json!(port)]);
                let first_press = async {
                    let advanced = async {
                        tokio::time::timeout(Duration::from_secs(10), frozen_rx)
                            .await
                            .context("the second remote never froze")??;
                        first_remote.find(By::Css("[data-testid=next]")).await?.click().await?;
                        wait_until(Duration::from_secs(5), || async {
                            screen.attribute("data-slide-key") != first
                        })
                        .await
                        .context(
                            "the first press did not reach the screen while the second remote was frozen",
                        )?;
                        // Read while the second remote is still frozen: the slide of the first press.
                        anyhow::Ok(screen.attribute("data-slide-key"))
                    }
                    .await;
                    // Let the second remote go on in any case, so its script ends.
                    let _ = go_tx.send(true);
                    advanced
                };
                let (second_press, advanced) = tokio::join!(second_press, first_press);
                control.abort();
                let advanced = advanced?;
                let second_press = second_press?.json().as_str().unwrap_or_default().to_owned();
                anyhow::ensure!(second_press == "pressed", "the second remote's press: {second_press:?}");

                // The toast means the second press was answered; by then a second step would
                // have reached the screen.
                let toast = second_remote.query(By::Css("[data-testid=toast]")).first().await;
                tokio::time::sleep(Duration::from_millis(500)).await;
                let now = screen.attribute("data-slide-key");
                anyhow::ensure!(now == advanced, "the screen moved on from {advanced} to {now}");
                let text = shown_text(&toast.context("the second remote showed no toast")?).await?;
                anyhow::ensure!(text.contains("Już przełączone przez inny pilot"), "toast says {text:?}");
                anyhow::ensure!(
                    first_remote.find(By::Css("[data-testid=toast]")).await.is_err(),
                    "the first remote, whose press went through, showed a toast"
                );
                Ok(())
            })
            .await
        })
        .await
    })
    .await
}

/// Synthetic lyrics (no song texts, hard rule 5) whose lines are long enough for the width to
/// decide the size: Polish letters (the font's latin-ext file), kerning pairs, digits, quotes.
const WIDE_LYRICS: &str = "[V1]
 Wiatr nad łąką niesie światło, ćma odlatuje w górę
 AVA, Tytus i Wawrzyniec: „Łódź płynie”, rzekł Józef
[V2]
 ŻÓŁTA PIĘŚĆ, GĘŚ I JAŹŃ – ŁĄKA ŚWIĘTA, ŹRÓDŁO
 krótko
[V3]
 Pójdźże, kiń tę chmurność w głąb flaszy; fi fl ffi 1234567890
 Yo-yo, Wawa, Tęcza: AT, LT, PA, Te, Vo, We, Ya…
[V4]
 mmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmm
 iiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiii";

/// A line too long even for the smallest size: the server breaks it into rows.
const LONG_LYRICS: &str = "[V1]
 Bardzo długa linia syntetycznego tekstu, która nie zmieści się w jednym wierszu nawet przy najmniejszej czcionce, więc serwer dzieli ją na kilka wierszy w miejscach spacji i wysyła te wiersze do ekranu i do podglądów
 a ta jest krótka";

/// What one engine drew for the text box of the shown slide (layout pixels of the stage).
#[derive(Debug, serde::Deserialize)]
struct Drawn {
    font_px: String,
    /// Lato has loaded for every row. Before that a browser lays text out in a fallback font
    /// (invisibly, `font-display: block`), whose widths are not the server's.
    font_loaded: bool,
    box_width: f64,
    overflow: bool,
    rows: Vec<String>,
    widths: Vec<f64>,
}

/// Reads the drawn text box under `root` (a remote preview): its
/// width, whether it scrolls (overflow), and each row's text and drawn width. Widths are in the
/// stage's own pixels: a preview's stage is scaled, so its sizes are divided by the scale.
async fn drawn(driver: &WebDriver, root: &str) -> anyhow::Result<Option<Drawn>> {
    let script = format!(
        "const box = [...document.querySelectorAll({root:?})]
             .map(layer => layer.querySelector('.sursum-lines')).find(box => box !== null);
         if (!box) return null;
         const scale = box.getBoundingClientRect().width / box.offsetWidth;
         const lines = [...box.querySelectorAll('.sursum-line')];
         const width = line => {{
             const range = document.createRange();
             range.selectNodeContents(line);
             return range.getBoundingClientRect().width / scale;
         }};
         return {{
             font_px: box.style.fontSize.replace('px', ''),
             font_loaded: lines.every(line => document.fonts.check('700 16px \"Lato\"', line.textContent)),
             box_width: box.offsetWidth,
             overflow: box.scrollWidth > box.clientWidth || box.scrollHeight > box.clientHeight,
             rows: lines.map(line => line.textContent),
             widths: lines.map(width),
         }};"
    );
    let value = driver.execute(&script, Vec::new()).await?.json().clone();
    Ok(serde_json::from_value(value)?)
}

/// The rows the server wants drawn for the live slide, and their size.
fn expected_rows(live: &sursum_protocol::LiveSlide) -> (u32, Vec<String>) {
    let index = live.slide_index as usize;
    let rows = match (&live.fit.wrapped, &live.deck.slides[index].body) {
        (Some(wrapped), _) => wrapped[index].clone(),
        (
            None,
            sursum_protocol::SlideBody::Lyrics { lines } | sursum_protocol::SlideBody::Text { lines, .. },
        ) => lines.clone(),
        (None, sursum_protocol::SlideBody::Image { .. }) => Vec::new(),
    };
    (live.fit.font_px, rows)
}

/// Waits until `root` in `driver` draws exactly `rows` at `font_px`, then checks that nothing
/// overflows and that every row is as wide as the server measured it. Returns the largest
/// drawn/measured width ratio.
async fn check_drawn(
    engine: &str,
    driver: &WebDriver,
    root: &str,
    font_px: u32,
    rows: &[String],
    typeface: &sursum_core::fit::Typeface,
) -> anyhow::Result<f64> {
    // A remote on WebKitGTK takes a while to start its WebAssembly.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let (drawn, shown) = loop {
        let drawn = drawn(driver, root).await.ok().flatten();
        let shown = drawn.as_ref().is_some_and(|drawn| {
            drawn.font_loaded && drawn.rows == rows && drawn.font_px == font_px.to_string()
        });
        if shown || tokio::time::Instant::now() > deadline {
            break (drawn, shown);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let drawn = drawn.with_context(|| format!("{engine}: no text box"))?;
    anyhow::ensure!(shown, "{engine} does not draw the server's rows at {font_px} px: {drawn:?}");
    anyhow::ensure!(!drawn.overflow, "{engine}: text overflows at the server's size: {drawn:?}");
    let mut largest: f64 = 0.0;
    for (row, width) in drawn.rows.iter().zip(&drawn.widths) {
        anyhow::ensure!(
            *width <= drawn.box_width,
            "{engine}: {row:?} is {width} px wide in a {} px box",
            drawn.box_width
        );
        let measured = typeface.width_em(row) * f64::from(font_px);
        if measured > 0.0 {
            let ratio = width / measured;
            anyhow::ensure!(
                (ratio - 1.0).abs() <= DRAWN_TOLERANCE,
                "{engine} draws {row:?} {width} px wide, the server measured {measured} px"
            );
            largest = largest.max(ratio);
        }
    }
    Ok(largest)
}

/// How far a row drawn by an engine may differ from the server's measure (a share of its width).
/// The server keeps [`sursum_core::fit::WIDTH_MARGIN_PERMILLE`] of the width free for this.
const DRAWN_TOLERANCE: f64 = 0.005;

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn text_drawn_at_the_servers_size_fits_in_the_preview() -> anyhow::Result<()> {
    // The screen shapes and draws with this very typeface (`sursum-font`, ADR 0032), so only the
    // browsers' previews can differ from the server's measure; the screen's pixel tests check
    // that its rows are centred and as wide as measured.
    let typeface = sursum_font::bundled()?;
    let server = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    let mut control = server.remote("organist").await?;
    // A zone on the right: the text area is narrower than the stage, as next to a pillar.
    let zone = sursum_e2e::profile_with_zone(48, sursum_protocol::Rect::new(1500, 0, 420, 1080));
    control.command(zone).await?;
    let wide = server.new_song("Szeroka", WIDE_LYRICS).await?;
    let long = server.new_song("Długa", LONG_LYRICS).await?;
    let remote_name = format!("{:?} (preview)", Browser::for_remote());
    with_screen(server.addr, async |screen| {
        with_engine(Browser::for_remote(), 1280, 800, async |remote| {
            remote.goto(server.url("/remote/")).await?;
            let mut largest: f64 = 0.0;
            for (song_id, broken) in [(wide, false), (long, true)] {
                control.command(sursum_protocol::Command::ShowNow { song_id }).await?;
                let first = control.state().await?.program.live.context("nothing live")?;
                anyhow::ensure!(first.fit.wrapped.is_some() == broken, "rows broken: {:?}", first.fit);
                let slides = first.deck.slides.len();
                let mut live = first;
                for slide_index in 0..slides {
                    let slide_index = u32::try_from(slide_index)?;
                    if slide_index > 0 {
                        control.command(sursum_protocol::Command::GoToSlide { slide_index }).await?;
                        live = control.state().await?.program.live.context("nothing live")?;
                    }
                    anyhow::ensure!(live.slide_index == slide_index, "slide {slide_index} is not live");
                    let (font_px, rows) = expected_rows(&live);
                    let key = live.deck.slides[slide_index as usize].key.as_str().to_owned();
                    wait_until(Duration::from_secs(5), || async {
                        let shown = screen.shown();
                        shown.slide_key == key && shown.font_px == Some(font_px)
                    })
                    .await
                    .with_context(|| {
                        format!("the screen does not show slide {slide_index} at {font_px} px")
                    })?;
                    let preview = "[data-testid=preview-live] .sursum-layer";
                    largest = largest
                        .max(check_drawn(&remote_name, remote, preview, font_px, &rows, &typeface).await?);
                }
            }
            eprintln!("largest drawn/measured width: {largest:.5} ({remote_name})");
            Ok(())
        })
        .await
    })
    .await
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn search_without_diacritics_and_show_now() -> anyhow::Result<()> {
    let server = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    with_screen(server.addr, async |screen| {
        with_engine(Browser::for_remote(), 1280, 800, async |remote| {
            remote.goto(server.url("/remote/")).await?;
            let search = remote.query(By::Css("[data-testid=search]")).first().await?;
            search.wait_until().clickable().await?;
            search.click().await?;
            let input = remote.query(By::Css(".search-input")).first().await?;
            input.wait_until().displayed().await?;
            // "przykladowa" without the Polish ł finds "Pieśń przykładowa z refrenem".
            input.send_keys("przykladowa").await?;
            let show = remote.query(By::Css("[data-testid=show-now]")).first().await?;
            show.wait_until().clickable().await?;
            show.click().await?;
            wait_for_slide(screen, "v1#").await?;
            let deck = screen.attribute("data-deck-id");
            anyhow::ensure!(!deck.is_empty(), "the screen shows no deck");
            // The sheet closes and the set list is back. The song is already in the set, so it is
            // shown from there, not added twice.
            wait_until(Duration::from_secs(5), || async {
                remote.find_all(By::Css(".set-item")).await.map(|items| items.len()).unwrap_or(0) == 3
            })
            .await?;
            Ok(())
        })
        .await
    })
    .await
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn new_song_typed_in_the_editor_goes_on_screen() -> anyhow::Result<()> {
    let server = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    with_screen(server.addr, async |screen| {
        with_engine(Browser::for_remote(), 1280, 900, async |remote| {
            remote.goto(server.url("/remote/")).await?;
            remote.query(By::Css("[data-testid=tab-zestaw]")).first().await?.wait_until().clickable().await?;
            open_tab(remote, "zestaw").await?;
            let new_song = remote.query(By::Css("[data-testid=new-song]")).first().await?;
            new_song.wait_until().clickable().await?;
            new_song.click().await?;
            let inputs = remote.find_all(By::Css(".editor-form input")).await?;
            inputs[0].send_keys("Pieśń wpisana z klawiatury").await?;
            let lyrics = remote.find(By::Css(".editor-form textarea")).await?;
            lyrics.clear().await?;
            lyrics.send_keys(typed("[V1]\n Pierwsza linia nowej pieśni\n[C]\n Refren nowej pieśni")).await?;
            // The server-side preview shows two slides.
            wait_until(Duration::from_secs(5), || async {
                remote.find_all(By::Css(".editor-slide")).await.map(|slides| slides.len()).unwrap_or(0) == 2
            })
            .await?;
            remote.find(By::Css("[data-testid=save-and-show]")).await?.click().await?;
            wait_for_slide(screen, "v1#").await?;
            wait_until(Duration::from_secs(5), || async { remote.find(By::Css(".editor")).await.is_err() })
                .await?;
            Ok(())
        })
        .await
    })
    .await?;
    let found = reqwest_like_get(&server.url("/api/songs?q=wpisana%20z%20klawiatury")).await?;
    anyhow::ensure!(found.contains("Pieśń wpisana z klawiatury"), "the new song is not searchable: {found}");
    Ok(())
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn the_editor_preview_follows_a_recalibration() -> anyhow::Result<()> {
    let server = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    let mut calibration = server.remote("calibration").await?;
    with_engine(Browser::for_remote(), 1280, 900, async |remote| {
        remote.goto(server.url("/remote/")).await?;
        remote.query(By::Css("[data-testid=tab-zestaw]")).first().await?.wait_until().clickable().await?;
        open_tab(remote, "zestaw").await?;
        let new_song = remote.query(By::Css("[data-testid=new-song]")).first().await?;
        new_song.wait_until().clickable().await?;
        new_song.click().await?;
        let lyrics = remote.query(By::Css("[data-testid=editor-lyrics]")).first().await?;
        lyrics.wait_until().displayed().await?;
        lyrics.clear().await?;
        // Long enough for the width to decide the size, short enough to stay above 36 px.
        lyrics.send_keys(typed("[V1]\n Linia syntetyczna, która ustala rozmiar podglądu")).await?;
        let preview = ".editor-slide [data-font-px]";
        let size = |remote: &WebDriver| {
            let remote = remote.clone();
            async move { attribute(&remote, preview, "data-font-px").await.parse::<u32>().unwrap_or(0) }
        };
        wait_until(Duration::from_secs(10), || async { size(remote).await > 0 }).await?;
        let wide = size(remote).await;

        // Another remote calibrates: a pillar takes a third of the width. The open editor asks for
        // its preview again and draws it at the new, smaller size, which fits the narrower area.
        let zone = sursum_e2e::profile_with_zone(48, sursum_protocol::Rect::new(1300, 0, 620, 1080));
        let outcome = calibration.command(zone).await?;
        anyhow::ensure!(matches!(outcome, sursum_protocol::CmdOutcome::Applied { .. }), "{outcome:?}");
        let shrunk = wait_until(Duration::from_secs(10), || async {
            let now = size(remote).await;
            now > 0 && now < wide
        })
        .await;
        anyhow::ensure!(shrunk.is_ok(), "the editor preview kept {wide} px after the text area narrowed");
        let script = "const box = document.querySelector('.editor-slide .sursum-lines');
                      return !!box && box.scrollWidth <= box.clientWidth;";
        let fits = remote.execute(script, Vec::new()).await?.json().as_bool() == Some(true);
        anyhow::ensure!(fits, "the editor preview overflows its text area");
        Ok(())
    })
    .await
}

/// A tiny HTTP GET for checks outside the browser.
async fn reqwest_like_get(url: &str) -> anyhow::Result<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let rest = url.strip_prefix("http://").unwrap_or(url);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let mut stream = tokio::net::TcpStream::connect(host).await?;
    stream
        .write_all(format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes())
        .await?;
    let mut response = String::new();
    stream.read_to_string(&mut response).await?;
    Ok(response)
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn editing_the_set_on_the_remote_never_changes_the_screen() -> anyhow::Result<()> {
    let server = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    with_screen(server.addr, async |screen| {
        server
            .remote("organist")
            .await?
            .command(sursum_protocol::Command::GoToItemNumber { number: 2 })
            .await?;
        wait_for_slide(screen, "v1#").await?;
        let before = (
            screen.attribute("data-deck-id"),
            screen.attribute("data-slide-key"),
            screen.attribute("data-transitions"),
        );
        with_engine(Browser::for_remote(), 1280, 900, async |remote| {
            remote.goto(server.url("/remote/")).await?;
            let rows = || async {
                remote
                    .find_all(By::Css("[data-testid=set-items] .edit-row"))
                    .await
                    .map(|rows| rows.len())
                    .unwrap_or(0)
            };
            remote.query(By::Css("[data-testid=tab-zestaw]")).first().await?.wait_until().clickable().await?;
            open_tab(remote, "zestaw").await?;
            wait_until(Duration::from_secs(10), || async { rows().await == 3 }).await?;
            // Tapping an item here never shows it.
            remote
                .find(By::Css("[data-testid=set-items] .edit-row[data-number='3'] .edit-title"))
                .await?
                .click()
                .await?;
            // Move the last item up.
            let up_buttons = remote.find_all(By::Css("[data-testid=set-items] .move-up")).await?;
            up_buttons[2].click().await?;
            // Wait for the new snapshot to re-render the list before touching it again.
            tokio::time::sleep(Duration::from_millis(500)).await;
            // A quick tap on "remove" does nothing…
            let remove = remote.find_all(By::Css("[data-testid=remove-item]")).await?;
            remove[1].click().await?;
            tokio::time::sleep(Duration::from_millis(500)).await;
            anyhow::ensure!(rows().await == 3, "a tap must not remove an item");
            // …holding it removes the item (here: the live one).
            let live_row = remote
                .find(By::Css("[data-testid=set-items] .edit-row.live [data-testid=remove-item]"))
                .await?;
            remote.action_chain().click_and_hold_element(&live_row).perform().await?;
            tokio::time::sleep(Duration::from_millis(1000)).await;
            remote.action_chain().release().perform().await?;
            wait_until(Duration::from_secs(5), || async { rows().await == 2 }).await?;
            // Undo brings it back.
            remote.find(By::Css("[data-testid=undo-remove]")).await?.click().await?;
            wait_until(Duration::from_secs(5), || async { rows().await == 3 }).await?;
            Ok(())
        })
        .await?;
        let after = (
            screen.attribute("data-deck-id"),
            screen.attribute("data-slide-key"),
            screen.attribute("data-transitions"),
        );
        anyhow::ensure!(before == after, "set edits changed the screen: {before:?} -> {after:?}");
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn remote_pairs_with_the_pin_and_then_may_do_everything() -> anyhow::Result<()> {
    let server = Server::start_with_pin("246813").await?;
    with_engine(Browser::for_remote(), 1280, 800, async |remote| {
        remote.goto(server.url("/remote/")).await?;
        let pin = remote.query(By::Css(".pairing .pin")).first().await?;
        pin.wait_until().displayed().await?;
        pin.send_keys("1111").await?;
        remote.find(By::Css(".pairing button[type=submit]")).await?.click().await?;
        wait_until(Duration::from_secs(5), || async {
            remote.source().await.map(|html| html.contains("Błędny PIN")).unwrap_or(false)
        })
        .await?;
        let pin = remote.find(By::Css(".pairing .pin")).await?;
        pin.send_keys("246813").await?;
        remote.find(By::Css(".pairing button[type=submit]")).await?.click().await?;
        // After pairing the page reloads into the remote, which connects.
        wait_until(Duration::from_secs(10), || async {
            remote.find(By::Css("[data-testid=status-connected]")).await.is_ok()
        })
        .await?;
        // A paired remote has every tool at once (ADR 0024): no second PIN, no locks.
        open_tab(remote, "ustawienia").await?;
        remote.find(By::XPath("//label[contains(text(), 'Import z OpenSong')]")).await?;
        // The device list shows this tablet (which cannot revoke itself).
        wait_until(Duration::from_secs(5), || async {
            remote.find(By::Css("[data-testid=devices] .device-self")).await.is_ok()
        })
        .await?;
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn an_idle_remote_returns_to_the_pairing_form_when_revoked() -> anyhow::Result<()> {
    let server = Server::start_with_pin("246813").await?;
    with_engine(Browser::for_remote(), 1280, 800, async |remote| {
        remote.goto(server.url("/remote/")).await?;
        let pin = remote.query(By::Css(".pairing .pin")).first().await?;
        pin.wait_until().displayed().await?;
        pin.send_keys("246813").await?;
        remote.find(By::Css(".pairing button[type=submit]")).await?.click().await?;
        wait_until(Duration::from_secs(10), || async {
            remote.find(By::Css("[data-testid=status-connected]")).await.is_ok()
        })
        .await?;
        // Unsaved text must not hold the reload with the browser's question. WebDriver may answer
        // that unseen, so the page writes down whether it was asked.
        open_tab(remote, "zestaw").await?;
        remote.query(By::Css("[data-testid=new-song]")).first().await?.click().await?;
        remote.query(By::Css("[data-testid=editor-lyrics]")).first().await?.send_keys("Zwrotka").await?;
        let record = "addEventListener('beforeunload', event =>
                          sessionStorage.setItem('asked', event.defaultPrevented || !!event.returnValue))";
        remote.execute(record, Vec::new()).await?;
        // Another device revokes this tablet while nobody touches it: no command is sent, so the
        // remote never hears `Forbidden` and has to notice from the refused reconnects.
        let office = server.pair("office", "246813").await?;
        server.revoke_others(&office).await?;
        let pin =
            remote.query(By::Css(".pairing .pin")).wait(Duration::from_secs(15), Duration::from_millis(250));
        pin.first().await?.wait_until().displayed().await?;
        let asked = remote.execute("return sessionStorage.getItem('asked')", Vec::new()).await?;
        anyhow::ensure!(asked.json().as_str() == Some("false"), "the remote's own reload asked: {asked:?}");
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn a_new_device_asks_the_first_remote_for_a_pin_and_then_runs() -> anyhow::Result<()> {
    let server = Server::start_new_device().await?;
    with_engine(Browser::for_remote(), 1280, 800, async |remote| {
        remote.goto(server.url("/remote/")).await?;
        let form = remote.query(By::Css("[data-testid=setup]")).first().await?;
        form.wait_until().displayed().await?;
        let fields = form.find_all(By::Css(".pin")).await?;
        anyhow::ensure!(fields.len() == 2, "the PIN is entered twice");
        fields[0].send_keys("246813").await?;
        fields[1].send_keys("246831").await?;
        form.find(By::Css("button[type=submit]")).await?.click().await?;
        wait_until(Duration::from_secs(5), || async {
            remote.source().await.map(|html| html.contains("PIN-y się różnią")).unwrap_or(false)
        })
        .await?;
        let fields = form.find_all(By::Css(".pin")).await?;
        fields[1].send_keys("246813").await?;
        form.find(By::Css("[data-testid=setup-church]")).await?.send_keys("Tulce").await?;
        form.find(By::Css("button[type=submit]")).await?.click().await?;
        // The page reloads into the remote, with every tool to go on with the setup.
        wait_until(Duration::from_secs(10), || async {
            remote.find(By::Css("[data-testid=status-connected]")).await.is_ok()
        })
        .await?;
        open_tab(remote, "ustawienia").await?;
        remote.find(By::XPath("//label[contains(text(), 'Import z OpenSong')]")).await?;
        let church = remote.query(By::Css("[data-testid=church-name]")).first().await?;
        wait_until(Duration::from_secs(5), || async {
            church.prop("value").await.ok().flatten().as_deref() == Some("Tulce")
        })
        .await
        .context("the church named at setup is shown in Ustawienia")?;
        Ok(())
    })
    .await?;
    // A second browser must now pair with that PIN.
    with_engine(Browser::for_remote(), 1280, 800, async |other| {
        other.goto(server.url("/remote/")).await?;
        other.query(By::Css(".pairing .pin")).first().await?.wait_until().displayed().await?;
        anyhow::ensure!(other.find(By::Css("[data-testid=setup]")).await.is_err());
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn exclusion_zone_is_drawn_on_the_remote_and_masked_on_the_screen() -> anyhow::Result<()> {
    let server = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    with_screen(server.addr, async |screen| {
        with_engine(Browser::for_remote(), 1280, 900, async |remote| {
            remote.goto(server.url("/remote/")).await?;
            wait_until(Duration::from_secs(10), || async {
                remote.find(By::Css("[data-testid=status-connected]")).await.is_ok()
            })
            .await?;
            // Calibration is in Ustawienia and asks first ("only outside Mass").
            open_tab(remote, "ustawienia").await?;
            // The question is a sheet: wait until its button can be clicked.
            let start = click_until_shown(
                remote,
                By::Css("[data-testid=calibrate]"),
                By::Css("[data-testid=calibrate-start]"),
            )
            .await?;
            start.wait_until().clickable().await?;
            start.click().await?;
            wait_until(Duration::from_secs(5), || async { screen.shown().calibration })
                .await
                .map_err(|error| error.context("the screen never showed the test card"))?;
            let card = screen.frame().context("no frame")?;

            // Drag a strip over the left fifth of the frame on the tablet.
            // The frame has the on-screen size; the stage inside is scaled with a transform.
            let surface = remote.find(By::Css(".calibration-frame")).await?;
            let bounds = surface.rect().await?;
            let (width, height) = (bounds.width, bounds.height);
            remote
                .action_chain()
                .move_to_element_with_offset(&surface, (-width * 0.4) as i64, (-height * 0.45) as i64)
                .click_and_hold()
                .move_by_offset((width * 0.1) as i64, (height * 0.45) as i64)
                .move_by_offset((width * 0.05) as i64, (height * 0.45) as i64)
                .release()
                .perform()
                .await?;
            // The zone appears on the card, tinted red (ADR 0008).
            wait_until(Duration::from_secs(5), || async { screen.shows([0xef, 0x44, 0x44]) })
                .await
                .map_err(|error| error.context("the drawn zone never reached the screen"))?;
            anyhow::ensure!(!sursum_e2e::is_black(&card, 0, 0, 1920, 1080), "the card is drawn");

            remote.find(By::XPath("//button[text()='Zamknij']")).await?.click().await?;
            wait_until(Duration::from_secs(5), || async { !screen.shown().calibration }).await?;
            // The zone stays as a black mask: x ≈ 0.1 × 1920 = 192 px, width ≈ 0.15 × 1920 = 288 px.
            let mut check = server.remote("check").await?;
            let zone = check.state().await?.screen_profile.exclusions.first().context("no zone")?.rect;
            anyhow::ensure!((f64::from(zone.x) - 192.0).abs() < 40.0, "the zone starts at {} px", zone.x);
            anyhow::ensure!(
                (f64::from(zone.width) - 288.0).abs() < 40.0,
                "the zone is {} px wide",
                zone.width
            );
            // With a slide shown, the zone stays black.
            check.command(sursum_protocol::Command::GoToItemNumber { number: 1 }).await?;
            wait_for_slide(screen, "v1#").await?;
            let frame = screen.frame().context("no frame")?;
            anyhow::ensure!(
                sursum_e2e::is_black(&frame, zone.x, zone.y, zone.width, zone.height),
                "the masked zone is not black"
            );
            anyhow::ensure!(!sursum_e2e::is_black(&frame, 0, 0, 1920, 1080), "no slide drawn");
            Ok(())
        })
        .await
    })
    .await
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn a_half_typed_zone_name_survives_another_remote_changing_the_screen() -> anyhow::Result<()> {
    let server = Server::start().await?;
    let mut other = server.remote("second organist").await?;
    other.command(sursum_e2e::profile_with_zone(48, sursum_protocol::Rect::new(1720, 0, 200, 1080))).await?;
    with_engine(Browser::for_remote(), 1280, 900, async |remote| {
        remote.goto(server.url("/remote/")).await?;
        remote.query(By::Css("[data-testid=status-connected]")).first().await?;
        open_tab(remote, "ustawienia").await?;
        let start = click_until_shown(
            remote,
            By::Css("[data-testid=calibrate]"),
            By::Css("[data-testid=calibrate-start]"),
        )
        .await?;
        start.click().await?;
        let name = remote.query(By::Css("input.zone-name")).first().await?;
        name.send_keys(" filar").await?;
        let typed_name = name.prop("value").await?;
        // Another remote sends the screen to black; the top bar shows when the snapshot arrived.
        let chip = remote.find(By::Css("[data-testid=screen-status]")).await?;
        let before = chip.prop("textContent").await?;
        other
            .command(sursum_protocol::Command::SetOverlay { overlay: sursum_protocol::Overlay::Black })
            .await?;
        wait_until(Duration::from_secs(5), || async {
            chip.prop("textContent").await.is_ok_and(|text| text != before)
        })
        .await
        .context("no snapshot arrived")?;
        let name = remote.find(By::Css("input.zone-name")).await?;
        anyhow::ensure!(name.prop("value").await? == typed_name, "the half-typed name was lost");
        // The zone is at the edge already: a number too large goes back to the real one.
        let x = remote.find(By::Css(".calibration-row .number-field input")).await?;
        x.send_keys("9\u{E007}").await?;
        wait_until(Duration::from_secs(5), || async {
            let x = remote.find(By::Css(".calibration-row .number-field input")).await;
            match x {
                Ok(x) => x.prop("value").await.is_ok_and(|value| value.as_deref() == Some("1720")),
                Err(_) => false,
            }
        })
        .await
        .context("the field kept a number the zone does not have")?;
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn display_goes_on_with_a_tap_and_to_standby_only_with_a_long_hold() -> anyhow::Result<()> {
    let projector = sursum_e2e::fake_projector().await?;
    let config = format!("[display_power]\nbackend = \"pjlink\"\nhost = \"{projector}\"\n");
    let server = Server::start_with(&[], Some(&config)).await?;
    with_engine(Browser::for_remote(), 1280, 900, async |remote| {
        remote.goto(server.url("/remote/")).await?;
        // Power control is in the "Ekran" sheet behind the screen status.
        let status = remote.query(By::Css("[data-testid=screen-status]")).first().await?;
        status.wait_until().clickable().await?;
        status.click().await?;
        let wait_for = async |text: &'static str| {
            wait_until(Duration::from_secs(10), || async { power_state(remote).await == text })
                .await
                .map_err(|error| error.context(format!("never showed {text:?}")))
        };
        wait_for("Ekran: uśpiony").await?;
        remote.find(By::Css(".power-on")).await?.click().await?;
        wait_for("Ekran: włączony").await?;
        // A tap on "standby" does nothing…
        let standby = remote.find(By::XPath("//button[contains(text(), 'Uśpij ekran')]")).await?;
        standby.click().await?;
        tokio::time::sleep(Duration::from_millis(800)).await;
        wait_for("Ekran: włączony").await?;
        // …only a long hold does.
        remote.action_chain().click_and_hold_element(&standby).perform().await?;
        tokio::time::sleep(Duration::from_millis(1800)).await;
        remote.action_chain().release().perform().await?;
        wait_for("Ekran: uśpiony").await?;
        Ok(())
    })
    .await
}

/// The display power state as the remote shows it (empty if not shown).
async fn power_state(remote: &WebDriver) -> String {
    match remote.find(By::Css("[data-testid=display-power] .power-state")).await {
        Ok(element) => shown_text(&element).await.unwrap_or_default(),
        Err(_) => String::new(),
    }
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn a_pedal_key_can_be_learned_and_page_keys_work_even_while_typing() -> anyhow::Result<()> {
    let server = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    with_screen(server.addr, async |screen| {
        with_engine(Browser::for_remote(), 1280, 900, async |remote| {
            remote.goto(server.url("/remote/")).await?;
            wait_until(Duration::from_secs(10), || async {
                remote.find(By::Css("[data-testid=status-connected]")).await.is_ok()
            })
            .await?;
            // The default page-turner key moves on.
            remote.action_chain().send_keys(Key::PageDown).perform().await?;
            wait_for_slide(screen, "v1#").await?;

            // Learn mode: "Naucz" next to "Dalej", then press the pedal (here: F8).
            open_tab(remote, "ustawienia").await?;
            remote
                .find(By::XPath("//button[text()='Pedał i klawisze']"))
                .await?
                .click()
                .await
                .context("opening the key settings")?;
            remote.find(By::Css("[data-action=next] button")).await?.click().await.context("learn")?;
            // Press the pedal only once the row waits for it: a key sent before the click has
            // re-rendered was taken as an ordinary key, and the test waited for "F8" in vain.
            wait_until(Duration::from_secs(5), || async {
                remote.find(By::Css("[data-action=next].selected")).await.is_ok()
            })
            .await
            .context("learn mode")?;
            remote.action_chain().send_keys(Key::F8).perform().await?;
            wait_until(Duration::from_secs(5), || async {
                match remote.find(By::Css("[data-action=next] .key-names")).await {
                    Ok(names) => shown_text(&names).await.unwrap_or_default().contains("F8"),
                    Err(_) => false,
                }
            })
            .await
            .context("F8 learned")?;
            remote.action_chain().send_keys(Key::F8).perform().await?;
            wait_for_slide(screen, "v2#").await?;

            // Typing a "b" in the search field does not black the screen, but PageDown still turns.
            remote.find(By::Css("[data-testid=search]")).await?.click().await.context("search button")?;
            let search = remote.find(By::Css(".search-input")).await?;
            search.send_keys("b").await?;
            tokio::time::sleep(Duration::from_millis(300)).await;
            anyhow::ensure!(screen.attribute("data-overlay") == "none", "typing blacked out");
            search.send_keys(Key::PageDown).await?;
            wait_until(Duration::from_secs(10), || async {
                !screen.attribute("data-slide-key").starts_with("v2#")
            })
            .await?;
            Ok(())
        })
        .await
    })
    .await
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn about_offers_no_update_off_the_device_image() -> anyhow::Result<()> {
    let server = Server::start().await?;
    with_engine(Browser::for_remote(), 1280, 800, async |remote| {
        remote.goto(server.url("/remote/")).await?;
        remote.query(By::Css("[data-testid=tab-ustawienia]")).first().await?.wait_until().displayed().await?;
        open_tab(remote, "ustawienia").await?;
        let licences = By::XPath("//a[@href='/licenses']");
        remote.query(licences).first().await?.wait_until().displayed().await?;
        // A development build is not a device built from the image: nothing to install, no
        // update lines (the device's own lines are covered by unit tests of `update_lines`).
        let install = By::XPath("//*[contains(text(), 'Zainstaluj aktualizację')]");
        anyhow::ensure!(remote.find(install).await.is_err(), "installing must not be offered");
        anyhow::ensure!(
            remote.find(By::Css("[data-testid=update-status]")).await.is_err(),
            "no update lines"
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "needs a browser; run with `just e2e`"]
async fn settings_offer_a_whole_device_backup_and_count_unused_pictures_first() -> anyhow::Result<()> {
    let server = Server::start().await?;
    with_engine(Browser::for_remote(), 1280, 800, async |remote| {
        remote.goto(server.url("/remote/")).await?;
        remote.query(By::Css("[data-testid=tab-ustawienia]")).first().await?.wait_until().displayed().await?;
        open_tab(remote, "ustawienia").await?;
        let link = remote.query(By::Css("[data-testid=backup-download]")).first().await?;
        link.wait_until().displayed().await?;
        let name = link.attr("download").await?.unwrap_or_default();
        anyhow::ensure!(name.starts_with("kopia-sursum-") && name.ends_with(".sursum-backup"), "{name}");
        // What the link downloads, fetched with this remote's own pairing.
        let head = remote
            .execute(
                "return fetch('/api/backup').then(async (response) => { \
                   const bytes = new Uint8Array(await response.arrayBuffer()); \
                   return { status: response.status, magic: String.fromCharCode(bytes[0], bytes[1]), size: bytes.length }; \
                 });",
                Vec::new(),
            )
            .await?;
        let head = head.json();
        anyhow::ensure!(head["status"] == 200 && head["magic"] == "PK", "{head}");
        anyhow::ensure!(head["size"].as_u64().unwrap_or(0) > 1000, "{head}");
        // Removing unused pictures counts first; a fresh device has none.
        remote.find(By::Css("[data-testid=picture-cleanup]")).await?.click().await?;
        let answer = remote.query(By::Css("[data-testid=picture-cleanup-answer]")).first().await?;
        wait_until(Duration::from_secs(5), || async {
            shown_text(&answer).await.is_ok_and(|text| text.contains("Nie ma nieużywanych obrazów"))
        })
        .await?;
        anyhow::ensure!(remote.find(By::Css("[data-testid=picture-cleanup-confirm]")).await.is_err());
        Ok(())
    })
    .await
}
