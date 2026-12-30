//! Settings Home, Actions Library/Trial, Hooks, Plugins, Transforms, MCP Setup, Backups, and Folders views.

use crate::state::AppState;
use crate::theme::Theme;
use rune::El;

#[must_use]
pub fn overlay_modal(_s: &AppState, _t: &Theme, _size: [f32; 2]) -> Option<El> {
    None
}
