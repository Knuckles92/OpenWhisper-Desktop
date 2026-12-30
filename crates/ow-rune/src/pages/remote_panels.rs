//! Remote Pairing Modal, Remote Sharing, Routes, Host Models, Record Transfer, Paired Records, and Invites.

use crate::state::AppState;
use crate::theme::Theme;
use rune::El;

#[must_use]
pub fn overlay_modal(_s: &AppState, _t: &Theme, _size: [f32; 2]) -> Option<El> {
    None
}

#[must_use]
pub fn settings_extra_cards(_s: &AppState, _t: &Theme) -> Option<El> {
    None
}
