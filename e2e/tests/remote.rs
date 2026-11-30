// SPDX-License-Identifier: GPL-3.0-or-later
//! Remote tests: operating the screen from the remote page, and the preview matching the screen.
//! The remote runs on Chromium, or on WebKitGTK with `SURSUM_E2E_REMOTE_BROWSER=webkitgtk`
//! (ADR 0021). Ignored by default: run them with `just e2e`.

use std::time::Duration;

use anyhow::Context as _;

use sursum_e2e::{
    Browser, SCREEN_ROOT, Server, attribute, click_until_shown, open_tab, shown_text, typed, wait_for_slide,
    wait_until, with_engine,
};
use thirtyfour::prelude::*;

const PREVIEW_LIVE: &str = "[data-testid=preview-live] [data-font-px]";

/// The screen uses the engine under test; the remote uses its own (`Browser::for_remote`).
fn screen_engine() -> Browser {
    Browser::from_env()
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn buttons_on_the_remote_drive_the_screen() -> anyhow::Result<()> {
    let server = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    with_engine(screen_engine(), 1920, 1080, async |screen| {
        screen.goto(server.url("/screen/")).await?;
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
            wait_until(Duration::from_secs(5), || async {
                attribute(screen, SCREEN_ROOT, "data-overlay").await == "black"
            })
            .await?;
            // Black is a toggle: one more tap shows the slide again.
            remote.find(By::Css("[data-testid=black]")).await?.click().await?;
            wait_until(Duration::from_secs(5), || async {
                attribute(screen, SCREEN_ROOT, "data-overlay").await == "none"
            })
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
    with_engine(screen_engine(), 1920, 1080, async |screen| {
        screen.goto(server.url("/screen/")).await?;
        wait_for_slide(screen, "v1#").await?;
        let first = attribute(screen, SCREEN_ROOT, "data-slide-key").await;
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
                            attribute(screen, SCREEN_ROOT, "data-slide-key").await != first
                        })
                        .await
                        .context(
                            "the first press did not reach the screen while the second remote was frozen",
                        )?;
                        // Read while the second remote is still frozen: the slide of the first press.
                        anyhow::Ok(attribute(screen, SCREEN_ROOT, "data-slide-key").await)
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
                let now = attribute(screen, SCREEN_ROOT, "data-slide-key").await;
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

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn preview_on_the_remote_matches_the_screen() -> anyhow::Result<()> {
    let server = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    let zone = sursum_e2e::profile_with_zone(48, sursum_protocol::Rect::new(1500, 0, 420, 1080));
    server.remote("calibration").await?.command(zone).await?;
    with_engine(screen_engine(), 1920, 1080, async |screen| {
        screen.goto(server.url("/screen/")).await?;
        with_engine(Browser::for_remote(), 1280, 800, async |remote| {
            remote.goto(server.url("/remote/")).await?;
            let mut control = server.remote("organist").await?;
            // Walk through the second song (verses of different lengths) and compare each slide.
            control.command(sursum_protocol::Command::GoToItemNumber { number: 2 }).await?;
            wait_for_slide(screen, "v1#").await?;
            for _ in 0..4 {
                let key = attribute(screen, SCREEN_ROOT, "data-slide-key").await;
                let screen_size = attribute(screen, SCREEN_ROOT, "data-font-px").await;
                let screen_lines = visible_line_count(screen).await?;
                let wait = wait_until(Duration::from_secs(5), || async {
                    attribute(remote, PREVIEW_LIVE, "data-font-px").await == screen_size
                        && attribute(remote, PREVIEW_LIVE, "data-line-count").await
                            == screen_lines.to_string()
                })
                .await;
                if wait.is_err() {
                    let remote_size = attribute(remote, PREVIEW_LIVE, "data-font-px").await;
                    let remote_lines = attribute(remote, PREVIEW_LIVE, "data-line-count").await;
                    anyhow::bail!(
                        "preview differs from the screen on slide {key}: screen {screen_size} px, \
                         {screen_lines} lines; preview {remote_size} px, {remote_lines} lines"
                    );
                }
                control.command(sursum_protocol::Command::Next).await?;
                wait_until(Duration::from_secs(5), || async {
                    attribute(screen, SCREEN_ROOT, "data-slide-key").await != key
                })
                .await?;
            }
            Ok(())
        })
        .await
    })
    .await
}

/// Number of text lines on the slide the screen shows (the opaque layer).
async fn visible_line_count(driver: &WebDriver) -> anyhow::Result<u64> {
    let count = driver
        .execute(
            "return [...document.querySelectorAll('.sursum-line')]
                 .filter(line => line.closest('.sursum-measure') === null
                     && getComputedStyle(line.closest('.sursum-layer')).opacity === '1').length;",
            Vec::new(),
        )
        .await?;
    Ok(count.json().as_u64().unwrap_or(0))
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn search_without_diacritics_and_show_now() -> anyhow::Result<()> {
    let server = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    with_engine(screen_engine(), 1920, 1080, async |screen| {
        screen.goto(server.url("/screen/")).await?;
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
            let deck = attribute(screen, SCREEN_ROOT, "data-deck-id").await;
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
    with_engine(screen_engine(), 1920, 1080, async |screen| {
        screen.goto(server.url("/screen/")).await?;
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
    with_engine(screen_engine(), 1920, 1080, async |screen| {
        screen.goto(server.url("/screen/")).await?;
        server
            .remote("organist")
            .await?
            .command(sursum_protocol::Command::GoToItemNumber { number: 2 })
            .await?;
        wait_for_slide(screen, "v1#").await?;
        let before = (
            attribute(screen, SCREEN_ROOT, "data-deck-id").await,
            attribute(screen, SCREEN_ROOT, "data-slide-key").await,
            attribute(screen, SCREEN_ROOT, "data-transitions").await,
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
            attribute(screen, SCREEN_ROOT, "data-deck-id").await,
            attribute(screen, SCREEN_ROOT, "data-slide-key").await,
            attribute(screen, SCREEN_ROOT, "data-transitions").await,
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
        // Another device revokes this tablet while nobody touches it: no command is sent, so the
        // remote never hears `Forbidden` and has to notice from the refused reconnects.
        let office = server.pair("office", "246813").await?;
        server.revoke_others(&office).await?;
        let pin =
            remote.query(By::Css(".pairing .pin")).wait(Duration::from_secs(15), Duration::from_millis(250));
        pin.first().await?.wait_until().displayed().await?;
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
    with_engine(screen_engine(), 1920, 1080, async |screen| {
        screen.goto(server.url("/screen/")).await?;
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
            wait_until(Duration::from_secs(5), || async {
                screen.find(By::Css("[data-calibration]")).await.is_ok()
            })
            .await
            .map_err(|error| error.context("the screen never showed the test card"))?;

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
            wait_until(Duration::from_secs(5), || async {
                screen.find(By::Css(".sursum-calibration-zone")).await.is_ok()
            })
            .await
            .map_err(|error| error.context("the drawn zone never reached the screen"))?;

            remote.find(By::XPath("//button[text()='Zamknij']")).await?.click().await?;
            wait_until(Duration::from_secs(5), || async {
                screen.find(By::Css("[data-calibration]")).await.is_err()
            })
            .await?;
            // The zone stays as a black mask: x ≈ 0.1 × 1920 = 192 px, width ≈ 0.15 × 1920 = 288 px.
            let style = screen.find(By::Css(".sursum-mask")).await?.attr("style").await?.unwrap_or_default();
            let pixels = |name: &str| -> Option<f64> {
                let start = style.find(&format!("{name}:"))? + name.len() + 1;
                style[start..].split("px").next()?.trim().parse().ok()
            };
            let (left, mask_width) = (pixels("left").unwrap_or(-1.0), pixels("width").unwrap_or(-1.0));
            anyhow::ensure!((left - 192.0).abs() < 40.0, "mask starts at {left} px ({style})");
            anyhow::ensure!((mask_width - 288.0).abs() < 40.0, "mask is {mask_width} px wide ({style})");
            Ok(())
        })
        .await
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
    with_engine(screen_engine(), 1920, 1080, async |screen| {
        screen.goto(server.url("/screen/")).await?;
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
            anyhow::ensure!(
                attribute(screen, SCREEN_ROOT, "data-overlay").await == "none",
                "typing blacked out"
            );
            search.send_keys(Key::PageDown).await?;
            wait_until(Duration::from_secs(10), || async {
                !attribute(screen, SCREEN_ROOT, "data-slide-key").await.starts_with("v2#")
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
