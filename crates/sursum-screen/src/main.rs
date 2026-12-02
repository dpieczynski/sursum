// SPDX-License-Identifier: GPL-3.0-or-later
//! `sursum-screen`: the audience screen (ADR 0032). On the device it runs as its own
//! unprivileged unit (`sursum-kiosk.service`) and draws on the display through KMS/DRM; with
//! `--offscreen` it writes what it would show into a folder instead (tests, development).

use std::path::PathBuf;

use anyhow::Context as _;
use clap::Parser;
use sursum_screen::output::Output;
use sursum_screen::output::offscreen::Offscreen;

/// The sursum audience screen.
#[derive(Parser)]
#[command(version)]
struct Arguments {
    /// The server, `host:port` (the screen talks to the server on this machine).
    #[arg(long, default_value = "127.0.0.1:80")]
    server: String,
    /// Write `frame.png` and `shown.json` into this folder instead of drawing on a display.
    #[arg(long)]
    offscreen: Option<PathBuf>,
    /// The offscreen frame's size, `WIDTHxHEIGHT`.
    #[arg(long, default_value = "1920x1080", value_parser = parse_size)]
    size: (u32, u32),
    /// Where the DRM devices are.
    #[arg(long, default_value = "/dev/dri")]
    devices: PathBuf,
}

fn parse_size(text: &str) -> Result<(u32, u32), String> {
    let (width, height) = text.split_once('x').ok_or("expected WIDTHxHEIGHT")?;
    let number = |text: &str| text.parse::<u32>().ok().filter(|value| (1..=8192).contains(value));
    Ok((number(width).ok_or("bad width")?, number(height).ok_or("bad height")?))
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let arguments = Arguments::parse();
    // The display first, so it turns black before anything else happens.
    let mut output: Box<dyn Output> = match &arguments.offscreen {
        Some(folder) => Box::new(
            Offscreen::new(folder, arguments.size.0, arguments.size.1)
                .with_context(|| format!("writing frames into {}", folder.display()))?,
        ),
        None => display(&arguments)?,
    };
    let typeface = sursum_font::bundled().context("reading the bundled slide font")?;

    let (updates, received) = std::sync::mpsc::channel();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .context("starting the network runtime")?;
    let server = arguments.server.clone();
    let health = sursum_screen::health::Health::default();
    runtime.spawn(sursum_screen::feed::run(server, health.clone(), updates));
    sursum_screen::run::run(output.as_mut(), typeface, &received, &health).context("drawing")?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn display(arguments: &Arguments) -> anyhow::Result<Box<dyn Output>> {
    Ok(Box::new(sursum_screen::output::kms::Kms::new(&arguments.devices)))
}

#[cfg(not(target_os = "linux"))]
fn display(_arguments: &Arguments) -> anyhow::Result<Box<dyn Output>> {
    anyhow::bail!("only Linux has a display for the screen; use --offscreen")
}
