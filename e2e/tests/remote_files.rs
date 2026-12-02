// SPDX-License-Identifier: GPL-3.0-or-later
//! Files chosen on the remote in Ustawienia: a `.sursum` library file (dry run, then merge), a
//! ZIP of an OpenSong folder, and a whole-device backup (`.sursum-backup`, ADR 0018). The
//! browsers cannot see the test's files, so `choose_file` hands the bytes to the file input; the
//! rest is the remote's own flow. Synthetic songs and fixtures only.
//! Ignored by default: run them with `just e2e`.

use std::time::Duration;

use anyhow::Context as _;
use sursum_e2e::{Browser, Server, choose_file, open_tab, shown_text, wait_until, with_engine};
use thirtyfour::prelude::*;

/// The remote on `server`, in Ustawienia.
async fn with_settings(
    server: &Server,
    test: impl AsyncFnOnce(&WebDriver) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    with_engine(Browser::for_remote(), 1280, 800, async |remote| {
        remote.goto(server.url("/remote/")).await?;
        wait_until(Duration::from_secs(10), || async {
            remote.find(By::Css("[data-testid=status-connected]")).await.is_ok()
        })
        .await
        .context("the remote did not connect")?;
        open_tab(remote, "ustawienia").await?;
        test(remote).await
    })
    .await
}

/// Waits until the element matching `selector` shows text containing every one of `parts`, and
/// returns that text.
async fn wait_for_text(driver: &WebDriver, selector: &str, parts: &[&str]) -> anyhow::Result<String> {
    let last = std::cell::RefCell::new(String::new());
    let found = wait_until(Duration::from_secs(10), || async {
        let text = match driver.find(By::Css(selector)).await {
            Ok(element) => shown_text(&element).await.unwrap_or_default(),
            Err(_) => String::new(),
        };
        let complete = parts.iter().all(|part| text.contains(part));
        *last.borrow_mut() = text;
        complete
    })
    .await;
    let last = last.into_inner();
    found.with_context(|| format!("{selector} never said {parts:?}; it said {last:?}"))?;
    Ok(last)
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn a_library_file_is_checked_first_and_merged_only_after_confirming() -> anyhow::Result<()> {
    let other_church = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    other_church.new_song("Syntetyczna pieśń z drugiego kościoła", "[V1]\n Pierwsza linia").await?;
    let file = other_church.export_library().await?;
    let server = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    let title = "drugiego kosciola";

    with_settings(&server, async |remote| {
        choose_file(remote, "input[accept='.sursum']", "biblioteka.sursum", &file).await?;
        // The dry run reports what would change and writes nothing.
        let report = wait_for_text(
            remote,
            "[data-testid=merge]",
            &["Sprawdzono plik. Po wczytaniu:", "Nowe pieśni: 1"],
        )
        .await?;
        anyhow::ensure!(
            server.song_titles(title).await?.is_empty(),
            "the dry run already merged the song ({report})"
        );
        remote.find(By::Css("[data-testid=merge-confirm]")).await?.click().await?;
        wait_for_text(remote, "[data-testid=merge-status]", &["Wczytano."]).await?;
        wait_for_text(remote, "[data-testid=merge]", &["Nowe pieśni: 1"]).await?;
        Ok(())
    })
    .await?;
    let titles = server.song_titles(title).await?;
    anyhow::ensure!(
        titles == ["Syntetyczna pieśń z drugiego kościoła"],
        "after merging the search finds {titles:?}"
    );
    Ok(())
}

/// A ZIP of an OpenSong folder from the synthetic fixtures: two songs and a set.
fn opensong_zip() -> anyhow::Result<Vec<u8>> {
    use std::io::Write as _;
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/opensong");
    let files = ["Songs/Synthetic Basic", "Songs/Kolędy/Synthetic Numbered", "Sets/Synthetic Sunday"];
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for file in files {
        zip.start_file(format!("OpenSong/{file}"), zip::write::SimpleFileOptions::default())?;
        zip.write_all(&std::fs::read(fixtures.join(file)).with_context(|| file.to_owned())?)?;
    }
    Ok(zip.finish()?.into_inner())
}

#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn an_opensong_zip_is_imported_with_a_report() -> anyhow::Result<()> {
    let server = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    let file = opensong_zip()?;
    with_settings(&server, async |remote| {
        choose_file(remote, "input[accept='.zip,application/zip']", "OpenSong.zip", &file).await?;
        wait_for_text(remote, "[data-testid=import-status]", &["Zaimportowano"]).await?;
        wait_for_text(remote, "[data-testid=import]", &["Nowe pieśni: 2", "Zestawy: 1"]).await?;
        Ok(())
    })
    .await?;
    let titles = server.song_titles("syntetyczna piesn podstawowa").await?;
    anyhow::ensure!(
        titles == ["Syntetyczna pieśń podstawowa"],
        "after the import the search finds {titles:?}"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "needs a WebDriver server (just e2e)"]
async fn a_device_backup_is_refused_when_damaged_and_restored_after_a_restart() -> anyhow::Result<()> {
    let old_device = Server::start_with(&[], Some("transition_ms = 0\n")).await?;
    old_device.new_song("Syntetyczna pieśń z kopii zapasowej", "[V1]\n Pierwsza linia").await?;
    let backup = old_device.download_backup().await?;
    let mut server = Server::start_supervised().await?;
    let title = "z kopii zapasowej";
    anyhow::ensure!(server.song_titles(title).await?.is_empty(), "the song is there before the restore");

    with_settings(&server, async |remote| {
        let input = "input[accept='.sursum-backup']";
        // Something that is not a backup: asked first, then refused, nothing changes.
        choose_file(remote, input, "zepsuta.sursum-backup", b"not a backup").await?;
        wait_for_text(remote, "[data-testid=restore-answer]", &["zepsuta.sursum-backup"]).await?;
        remote.find(By::Css("[data-testid=restore-confirm]")).await?.click().await?;
        wait_for_text(
            remote,
            "[data-testid=restore-answer]",
            &["To nie jest kopia zapasowa sursum albo plik jest uszkodzony."],
        )
        .await?;
        remote.find(By::Css("[data-testid=restore] .sheet-header button")).await?.click().await?;
        wait_until(Duration::from_secs(5), || async {
            remote.find(By::Css("[data-testid=restore]")).await.is_err()
        })
        .await
        .context("the sheet did not close")?;

        // A real backup: its summary, then the server exits to restore it.
        choose_file(remote, input, "kopia.sursum-backup", &backup).await?;
        wait_for_text(remote, "[data-testid=restore-answer]", &["kopia.sursum-backup"]).await?;
        remote.find(By::Css("[data-testid=restore-confirm]")).await?.click().await?;
        wait_for_text(
            remote,
            "[data-testid=restore-answer]",
            &["Kopia z ", "Pieśni: ", "Program uruchamia się ponownie z danymi z kopii."],
        )
        .await?;
        Ok(())
    })
    .await?;
    // The service manager (the test) starts the server again; it comes back with the backup.
    server.wait_for_exit(Duration::from_secs(10)).await?;
    server.restart().await?;
    let titles = server.song_titles(title).await?;
    anyhow::ensure!(
        titles == ["Syntetyczna pieśń z kopii zapasowej"],
        "after the restore the search finds {titles:?}"
    );
    Ok(())
}
