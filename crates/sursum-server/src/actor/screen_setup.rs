// SPDX-License-Identifier: GPL-3.0-or-later
//! What the screen is set up with: its calibrated profile (ADR 0008) and the parish logo.

use sursum_core::layout;
use sursum_protocol::{ErrorCode, Rect, ScreenLayout, ScreenProfile};

use super::{AppState, stored};

impl AppState {
    /// Sets or (with `None`) removes the parish logo. A removed logo is remembered for
    /// `UndoRemoveLogo`; setting any logo forgets it, so undo never replaces a newer logo.
    pub(super) fn set_logo(&mut self, asset_id: Option<&sursum_protocol::AssetId>) -> Result<(), ErrorCode> {
        if asset_id.is_some_and(|id| !crate::assets::exists(&self.data_dir, id)) {
            return Err(ErrorCode::NotFound);
        }
        stored(self.database.set_setting(LOGO_KEY, &asset_id), "the logo")?;
        let previous = std::mem::replace(&mut self.logo, asset_id.cloned());
        if asset_id.is_some() {
            self.removed_logo = None;
        } else if previous.is_some() {
            self.removed_logo = previous;
        }
        if self.program.settle_cover(self.logo.as_ref()) {
            self.save_program();
        }
        Ok(())
    }

    /// Brings back the logo removed last. The cover stays as it is: removing the logo turned a
    /// logo cover black, and undo does not put the logo back on screen by itself.
    pub(super) fn undo_remove_logo(&mut self) -> Result<(), ErrorCode> {
        // A picture whose file is gone is refused by `set_logo` with `NotFound`, and undo is
        // over; a storage failure keeps undo possible, so the operator can try again.
        let removed = self.removed_logo.take().ok_or(ErrorCode::NotFound)?;
        let result = self.set_logo(Some(&removed));
        if matches!(result, Err(ErrorCode::StorageFailed)) {
            self.removed_logo = Some(removed);
        }
        result
    }

    /// Fits a new screen profile to the stage, validates, applies and stores it.
    pub(super) fn set_screen_profile(&mut self, profile: &ScreenProfile) -> Result<(), ErrorCode> {
        let profile = layout::fit_to_scene(profile);
        let layout = layout::screen_layout(&profile).map_err(|_| ErrorCode::InvalidProfile)?;
        stored(self.database.set_setting(SCREEN_PROFILE_KEY, &profile), "the screen profile")?;
        self.layout = layout;
        self.profile = profile;
        Ok(())
    }
}

/// Settings key of the parish logo (an asset id).
pub(super) const LOGO_KEY: &str = "logo";
/// Settings key of the screen profile calibrated from a remote (its only source, ADR 0008).
pub(super) const SCREEN_PROFILE_KEY: &str = "screen_profile";

/// The screen until the calibration panel saves a profile: 48 px margins, no exclusion zones.
pub(super) const UNCALIBRATED: ScreenProfile =
    ScreenProfile { safe_area: sursum_protocol::Insets::uniform(48), exclusions: Vec::new() };

/// The layout for a profile, or the plain safe area if the profile is invalid (logged).
pub(super) fn layout_or_fallback(profile: &ScreenProfile) -> ScreenLayout {
    match layout::screen_layout(profile) {
        Ok(layout) => layout,
        Err(error) => {
            tracing::error!(%error, "invalid screen profile; ignoring exclusion zones");
            let without_zones = ScreenProfile { exclusions: Vec::new(), ..profile.clone() };
            let content = layout::content_region(&without_zones).unwrap_or(Rect::SCENE);
            ScreenLayout { content, masks: Vec::new() }
        }
    }
}
