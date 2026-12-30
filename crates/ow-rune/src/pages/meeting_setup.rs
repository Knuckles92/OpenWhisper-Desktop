//! Meeting Setup Wizard, Finalization Progress, Agent Card, Recovery, Screenshots, and Reader Editor views.

use crate::state::AppState;
use crate::theme::Theme;
use rune::El;

#[must_use]
pub fn overlay_modal(_s: &AppState, _t: &Theme, _size: [f32; 2]) -> Option<El> {
    None
}
