// SPDX-License-Identifier: GPL-3.0-or-later
//! The audience screen (ADR 0032): a small native program that follows the server's screen
//! snapshots over the same WebSocket the web screen used and draws them straight onto the
//! display through KMS/DRM, without a browser or a compositor.
//!
//! It holds no logic (hard rule 1): the server chooses the slide, the font size, the rows and
//! the layout; this draws them. It never shows anything but content, black, the logo or, while
//! someone calibrates, the test card (hard rule 3): there is no error screen, no cursor, no text
//! of its own.
//!
//! `feed` (a tokio task) turns snapshots into [`stage::Target`]s with their pictures decoded;
//! `run` (one thread) keeps the [`stage::Stage`], paints frames with [`paint::Painter`] and
//! shows them on an [`output::Output`].

pub mod calibration;
pub mod connection;
pub mod feed;
pub mod health;
pub mod output;
pub mod paint;
pub mod picture;
pub mod run;
pub mod shown;
pub mod stage;
pub mod text;
