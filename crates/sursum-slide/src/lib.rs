// SPDX-License-Identifier: GPL-3.0-or-later
//! Slide rendering for the remote's previews and its calibration panel.
//!
//! The audience screen is a native program (`sursum-screen`, ADR 0032) that draws the same
//! stage, style and test card; this crate draws them in the browser. It contains no domain logic
//! and measures nothing: what to show and how big its text is come from the server
//! (`LiveSlide.fit`, ADR 0031).
//!
//! - [`stage`]: the fixed 1920×1080 stage scaled to its container.
//! - [`slide_view`]: one slide.
//! - [`theme`]: the one fixed text style.
//! - [`preview`]: a static preview for the remote.

// Leptos components take their props by value; clippy's pass-by-value lint does not fit them.
#![allow(clippy::needless_pass_by_value)]

pub mod calibration;
pub mod preview;
pub mod shown;
pub mod slide_view;
pub mod stage;
pub mod theme;

pub use calibration::CalibrationPattern;
pub use preview::{PreviewData, SlidePreview};
pub use shown::shown_slide;
pub use stage::Stage;
