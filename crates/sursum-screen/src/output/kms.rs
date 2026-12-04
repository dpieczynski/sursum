// SPDX-License-Identifier: GPL-3.0-or-later
//! The display through KMS/DRM, without a compositor (ADR 0032): two dumb buffers (plain memory
//! the display controller scans out) and a page flip per frame, so every frame appears whole at
//! a vertical blank. No GPU is used: frames are drawn in software (`paint`).
//!
//! - **Mode**: the one the kernel set from its command line (`video=HDMI-A-1:1920x1080@60D`,
//!   ADR 0013), read from the CRTC; without one, the mode the command line added (`USERDEF`),
//!   then the display's preferred mode. A TV's preferred 4K30 never replaces the kernel's
//!   1080p60.
//! - **Black first**: opening the display shows a black buffer before anything else, and when
//!   the process ends the kernel takes its buffers away, which leaves the display black too.
//! - **Late or replugged display**: about once a second the screen checks that the CRTC still
//!   shows its buffer in its mode, that the connector's link is good and whether the display was
//!   unplugged; if the CRTC lost our buffer or mode (a hotplug reset it, another program drew),
//!   the link went bad, or the display came back, it sets the mode again. With no connected
//!   display it keeps looking, probing the connectors (a display plugged in late).
//! - **DRM master**: the first program to open the card may set modes. While another holds it,
//!   the screen waits and tries again.

use std::fs::{File, OpenOptions};
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use drm::buffer::DrmFourcc;
use drm::control::dumbbuffer::{DumbBuffer, DumbMapping};
use drm::control::{
    Device as ControlDevice, Event, Mode, ModeTypeFlags, PageFlipFlags, connector, crtc, framebuffer,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use super::Output;
use crate::paint::{BYTES_PER_PIXEL, Geometry};

/// A frame not flipped within this time (no vertical blank comes: the CRTC was switched off
/// under us) is shown with a mode set instead.
const FLIP_LIMIT: Duration = Duration::from_millis(250);

/// `DRM_MODE_LINK_STATUS_BAD`, the connector's `link-status` after a failed link training.
const LINK_STATUS_BAD: u64 = 1;

/// An open DRM device node (`/dev/dri/cardN`).
struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Card {}
impl ControlDevice for Card {}

/// One scan-out buffer, mapped once for as long as the display is used: mapping it for every
/// frame would cost a map and unmap of 8 MB (page faults, TLB shootdowns) per frame.
struct Buffer {
    mapping: DumbMapping<'static>,
    /// Bytes from one row to the next (may be more than the frame's row).
    pitch: usize,
    /// Bytes of one row of a frame.
    row: usize,
    framebuffer: framebuffer::Handle,
}

/// The display being drawn on.
struct Display {
    card: Card,
    connector: connector::Handle,
    crtc: crtc::Handle,
    mode: Mode,
    buffers: [Buffer; 2],
    /// The buffer on screen.
    front: usize,
    /// A page flip went unanswered: frames are shown with mode sets until one succeeds, so a
    /// late event of that flip is never taken for the next flip's.
    flip_lost: bool,
    /// Whether the connector was connected at the last check, to notice a display coming back.
    connected: bool,
}

/// What the last check of the display found.
enum Check {
    /// Our buffer, in our mode, on a good link.
    Shown,
    /// The mode must be set again: the CRTC lost our buffer or mode, the link went bad, or the
    /// display was plugged back in.
    SetAgain(&'static str),
}

/// The display, found and taken over on the first card that has one.
pub struct Kms {
    devices: PathBuf,
    display: Option<Display>,
    /// The last reason no display could be used, so a new one is logged as a warning and the
    /// same one again (once a second) only at debug level.
    last_failure: Option<String>,
}

impl Kms {
    /// Looks for a display under `devices` (normally `/dev/dri`) and shows black on it at once.
    /// Without one yet, [`Output::maintain`] keeps looking.
    pub fn new(devices: &Path) -> Kms {
        let mut kms = Kms { devices: devices.to_owned(), display: None, last_failure: None };
        kms.find_display();
        kms
    }

    fn find_display(&mut self) {
        match open_display(&self.devices) {
            Ok(display) => {
                let (width, height) = display.mode.size();
                let (refresh, connector) = (display.mode.vrefresh(), display.connector);
                tracing::info!(width, height, refresh, ?connector, "drawing on the display");
                self.display = Some(display);
                self.last_failure = None;
            }
            Err(error) => {
                let failure = error.to_string();
                if self.last_failure.as_ref() == Some(&failure) {
                    tracing::debug!(%error, "no display yet");
                } else {
                    // A missing group, another DRM master, no card: visible without debug logs.
                    tracing::warn!(%error, "no display to draw on yet; trying again every second");
                    self.last_failure = Some(failure);
                }
            }
        }
    }

    /// Gives the display up after an error: the kernel removes our buffers (black), and the next
    /// maintenance looks for it again.
    fn lose_display(&mut self, error: &std::io::Error) {
        tracing::warn!(%error, "lost the display; looking for it again");
        self.display = None;
    }
}

impl Output for Kms {
    fn geometry(&mut self) -> Option<Geometry> {
        let (width, height) = self.display.as_ref()?.mode.size();
        Some(Geometry::new(u32::from(width), u32::from(height)))
    }

    fn present(&mut self, frame: &[u8]) -> std::io::Result<()> {
        let Some(display) = self.display.as_mut() else { return Ok(()) };
        if let Err(error) = display.show(frame) {
            self.lose_display(&error);
        }
        Ok(())
    }

    fn maintain(&mut self) -> bool {
        let Some(display) = self.display.as_mut() else {
            self.find_display();
            return self.display.is_some();
        };
        match display.check() {
            Ok(Check::Shown) => false,
            Ok(Check::SetAgain(why)) => {
                tracing::info!(why, "setting the display's mode again");
                if let Err(error) = display.set_mode() {
                    self.lose_display(&error);
                    return false;
                }
                true
            }
            Err(error) => {
                self.lose_display(&error);
                false
            }
        }
    }
}

impl Display {
    /// Copies `frame` into the back buffer and flips to it at the next vertical blank.
    fn show(&mut self, frame: &[u8]) -> std::io::Result<()> {
        let back = 1 - self.front;
        self.buffers[back].copy_from(frame);
        if self.flip_lost {
            // The lost flip may still complete: never queue another one behind it.
            self.front = back;
            self.set_mode()?;
            self.drain_events()?;
            self.flip_lost = false;
            return Ok(());
        }
        // An event left from before (none is expected) must not answer this flip.
        self.drain_events()?;
        let queued =
            self.card.page_flip(self.crtc, self.buffers[back].framebuffer, PageFlipFlags::EVENT, None);
        self.front = back;
        if queued.is_err() {
            // Nothing was queued (the CRTC is off, or another mode is set): a mode set shows it.
            return self.set_mode();
        }
        if !matches!(self.wait_for_flip(), Ok(true)) {
            // The flip is queued but did not answer in time (or waiting failed): it may still
            // complete, so the next frames use mode sets until one succeeds.
            self.flip_lost = true;
            return self.set_mode();
        }
        Ok(())
    }

    /// Waits for this CRTC's page flip; false if it did not come in time.
    fn wait_for_flip(&self) -> std::io::Result<bool> {
        let deadline = std::time::Instant::now() + FLIP_LIMIT;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() || !self.readable(left)? {
                return Ok(false);
            }
            let flipped =
                interruptible(|| self.card.receive_events())?.into_iter().any(|event| match event {
                    Event::PageFlip(flip) => flip.crtc == self.crtc,
                    _ => false,
                });
            if flipped {
                return Ok(true);
            }
        }
    }

    /// Reads and drops whatever events are queued, without waiting.
    fn drain_events(&self) -> std::io::Result<()> {
        while self.readable(Duration::ZERO)? {
            let _ = interruptible(|| self.card.receive_events())?;
        }
        Ok(())
    }

    /// Whether an event can be read within `wait`. A signal does not cut the wait short.
    fn readable(&self, wait: Duration) -> std::io::Result<bool> {
        let deadline = std::time::Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let timeout = Timespec {
                tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
                tv_nsec: i64::from(left.subsec_nanos()),
            };
            let mut fds = [PollFd::new(&self.card, PollFlags::IN)];
            match poll(&mut fds, Some(&timeout)) {
                Ok(ready) => return Ok(ready > 0),
                Err(rustix::io::Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Shows the front buffer in our mode (a mode set, not waiting for a vertical blank).
    fn set_mode(&self) -> std::io::Result<()> {
        let framebuffer = self.buffers[self.front].framebuffer;
        self.card.set_crtc(self.crtc, Some(framebuffer), (0, 0), &[self.connector], Some(self.mode))
    }

    /// Whether the display still shows our picture. The mode is compared by size and refresh
    /// rate: a driver may report it back with other flags or another name, and a full comparison
    /// would then set the mode again every second. The connector is read without probing it
    /// (a probe talks to the display over DDC and may take a while, every second).
    fn check(&mut self) -> std::io::Result<Check> {
        let connector = self.card.get_connector(self.connector, false)?;
        let connected = connector.state() == connector::State::Connected;
        let came_back = connected && !self.connected;
        self.connected = connected;
        if !connected {
            // Nothing to show it on; keep everything until the display comes back.
            return Ok(Check::Shown);
        }
        if came_back {
            return Ok(Check::SetAgain("the display was plugged back in"));
        }
        if self.link_bad()? {
            return Ok(Check::SetAgain("the display's link went bad"));
        }
        let crtc = self.card.get_crtc(self.crtc)?;
        let ours = crtc
            .framebuffer()
            .is_some_and(|shown| self.buffers.iter().any(|buffer| buffer.framebuffer == shown));
        let same_mode = crtc
            .mode()
            .is_some_and(|mode| mode.size() == self.mode.size() && mode.vrefresh() == self.mode.vrefresh());
        if ours && same_mode {
            Ok(Check::Shown)
        } else {
            Ok(Check::SetAgain("the display lost our picture (a hotplug or another program)"))
        }
    }

    /// Whether the connector's `link-status` says BAD: the kernel asks for a new mode set then
    /// (after a failed link training on a replug).
    fn link_bad(&self) -> std::io::Result<bool> {
        let properties = self.card.get_properties(self.connector)?;
        for (handle, value) in properties.iter() {
            let info = self.card.get_property(*handle)?;
            if info.name().to_bytes() == b"link-status" {
                return Ok(*value == LINK_STATUS_BAD);
            }
        }
        Ok(false)
    }
}

impl Buffer {
    /// Copies a frame in, row by row (the buffer's rows may be longer than the frame's).
    fn copy_from(&mut self, frame: &[u8]) {
        let row = self.row;
        for (source, target) in
            frame.chunks_exact(row).zip(self.mapping.as_mut().chunks_exact_mut(self.pitch))
        {
            target[..row].copy_from_slice(source);
        }
    }
}

/// Runs `call` again when a signal interrupted it.
fn interruptible<T>(mut call: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    loop {
        match call() {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

/// Opens the first card under `devices` with a connected display and shows black on it.
fn open_display(devices: &Path) -> std::io::Result<Display> {
    let mut cards: Vec<PathBuf> = std::fs::read_dir(devices)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("card"))
        })
        .collect();
    cards.sort();
    let mut last_error =
        std::io::Error::new(std::io::ErrorKind::NotFound, "no card with a connected display");
    for path in cards {
        match open_card(&path).and_then(take_display) {
            Ok(display) => return Ok(display),
            Err(error) => {
                last_error = std::io::Error::new(error.kind(), format!("{}: {error}", path.display()));
            }
        }
    }
    Err(last_error)
}

fn open_card(path: &Path) -> std::io::Result<Card> {
    Ok(Card(OpenOptions::new().read(true).write(true).open(path)?))
}

/// Picks the display on `card`, makes two black buffers and shows one. The connectors are
/// probed (EDID read again), so a display plugged in after the kernel last looked is seen; this
/// runs only at start and while no display is in use.
fn take_display(card: Card) -> std::io::Result<Display> {
    // A render-only card (the Pi's v3d) has no resources: skipped with this error.
    let resources = card.resource_handles()?;
    let mut candidates = Vec::new();
    for handle in resources.connectors() {
        let info = card.get_connector(*handle, true)?;
        if info.state() != connector::State::Connected || info.modes().is_empty() {
            continue;
        }
        // A CRTC already driving this connector, with the kernel's mode.
        let current = info
            .current_encoder()
            .and_then(|encoder| card.get_encoder(encoder).ok())
            .and_then(|encoder| encoder.crtc())
            .and_then(|crtc| card.get_crtc(crtc).ok());
        candidates.push((info, current));
    }
    // Prefer a connector the kernel already lights.
    candidates.sort_by_key(|(_, current)| current.as_ref().and_then(crtc::Info::mode).is_none());
    let (info, current) = candidates
        .into_iter()
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no connected display"))?;
    let crtc = match &current {
        Some(current) => current.handle(),
        None => first_possible_crtc(&card, &resources, &info)?,
    };
    let mode = choose_mode(current.as_ref().and_then(crtc::Info::mode), info.modes())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "the display has no modes"))?;
    let (width, height) = mode.size();
    let first = black_buffer(&card, width, height)?;
    let second = black_buffer(&card, width, height)?;
    // Black on the display first. Without DRM master (another program holds the display) this
    // fails, and nothing has been leaked: the buffers go when the card is closed.
    card.set_crtc(crtc, Some(first.framebuffer), (0, 0), &[info.handle()], Some(mode))?;
    let buffers = [first.keep_mapped(&card)?, second.keep_mapped(&card)?];
    let display = Display {
        card,
        connector: info.handle(),
        crtc,
        mode,
        buffers,
        front: 0,
        flip_lost: false,
        connected: true,
    };
    Ok(display)
}

fn first_possible_crtc(
    card: &Card,
    resources: &drm::control::ResourceHandles,
    info: &connector::Info,
) -> std::io::Result<crtc::Handle> {
    info.encoders()
        .iter()
        .filter_map(|encoder| card.get_encoder(*encoder).ok())
        .flat_map(|encoder| resources.filter_crtcs(encoder.possible_crtcs()))
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no CRTC for the display"))
}

/// The mode to use: the kernel's current one, else the one its command line added, else the
/// display's preferred one, else its first.
fn choose_mode(current: Option<Mode>, modes: &[Mode]) -> Option<Mode> {
    let flagged = |flag: ModeTypeFlags| modes.iter().find(|mode| mode.mode_type().contains(flag)).copied();
    current
        .or_else(|| flagged(ModeTypeFlags::USERDEF))
        .or_else(|| flagged(ModeTypeFlags::PREFERRED))
        .or_else(|| modes.first().copied())
}

/// A buffer and its framebuffer, black, not yet taken into use.
struct NewBuffer {
    dumb: DumbBuffer,
    framebuffer: framebuffer::Handle,
    row: usize,
}

/// A black buffer of the mode's size with its framebuffer. It is filled through a mapping that
/// ends here; [`NewBuffer::keep_mapped`] maps it for good once the display is ours.
fn black_buffer(card: &Card, width: u16, height: u16) -> std::io::Result<NewBuffer> {
    let mut dumb = card.create_dumb_buffer((u32::from(width), u32::from(height)), DrmFourcc::Xrgb8888, 32)?;
    let framebuffer = card.add_framebuffer(&dumb, 24, 32)?;
    card.map_dumb_buffer(&mut dumb)?.as_mut().fill(0);
    Ok(NewBuffer { dumb, framebuffer, row: usize::from(width) * BYTES_PER_PIXEL })
}

impl NewBuffer {
    /// Maps the buffer for as long as the display is used. The dumb buffer's handle is leaked (a
    /// few bytes, once per display taken, never per failed attempt) so its mapping can live that
    /// long; the kernel frees the buffer itself when the card is closed.
    fn keep_mapped(self, card: &Card) -> std::io::Result<Buffer> {
        use drm::buffer::Buffer as _;
        let pitch = self.dumb.pitch() as usize;
        let dumb: &'static mut DumbBuffer = Box::leak(Box::new(self.dumb));
        let mapping = card.map_dumb_buffer(dumb)?;
        Ok(Buffer { mapping, pitch, row: self.row, framebuffer: self.framebuffer })
    }
}
