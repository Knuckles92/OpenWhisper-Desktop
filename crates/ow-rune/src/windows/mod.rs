//! Native secondary desktop windows powered by Rune `SharedWindowSpec`:
//! - `walkthrough_column`: edge-docked live walkthrough capture sidebar (324x640)
//! - `walkthrough_ready`: non-activating bottom-right delivery card (420x230)
//! - `snap`: fullscreen frozen-frame region picker & GPU screenshot markup canvas
//! - `ink`: fullscreen transparent live screen drawing overlay for walkthroughs
//! - `call_card`: non-activating floating call-detection toast/dialog (400x160)
//! - `scratchpad`: detached floating scratchpad window (420x520)

pub mod call_card;
pub mod ink;
pub mod scratchpad;
pub mod snap;
pub mod walkthrough_column;
pub mod walkthrough_ready;

use crate::state::AppState;

/// Close any secondary windows whose underlying session has transitioned to idle/closed,
/// and reap handles that the user already closed via the OS window frame so reopening works.
pub fn sync_secondary_windows(s: &mut AppState) {
    if s.walkthrough_column_window
        .as_ref()
        .is_some_and(rune::WindowHandle::is_closed)
    {
        s.walkthrough_column_window = None;
    }
    if s.walkthrough_ready_window
        .as_ref()
        .is_some_and(rune::WindowHandle::is_closed)
    {
        s.walkthrough_ready_window = None;
    }
    if s.snap_window
        .as_ref()
        .is_some_and(rune::WindowHandle::is_closed)
    {
        s.snap_window = None;
        s.snap_session = None;
    }
    if s.ink_window
        .as_ref()
        .is_some_and(rune::WindowHandle::is_closed)
    {
        s.ink_window = None;
    }
    if s.ink_bar_window
        .as_ref()
        .is_some_and(rune::WindowHandle::is_closed)
    {
        s.ink_bar_window = None;
    }
    if s.call_card_window
        .as_ref()
        .is_some_and(rune::WindowHandle::is_closed)
    {
        s.call_card_window = None;
    }
    if s.scratchpad_window
        .as_ref()
        .is_some_and(rune::WindowHandle::is_closed)
    {
        s.scratchpad_window = None;
    }
    if s.overlay_window
        .as_ref()
        .is_some_and(rune::WindowHandle::is_closed)
    {
        s.overlay_window = None;
    }

    if !s.walkthrough_recording && s.walkthrough_column_window.is_some() {
        walkthrough_column::close(s);
    }
    if s.walkthrough_ready.is_none() && s.walkthrough_ready_window.is_some() {
        walkthrough_ready::close(s);
    }
    if s.snap_session.is_none() && s.snap_window.is_some() {
        snap::close(s);
    }
    if s.ink_session.is_none() && (s.ink_window.is_some() || s.ink_bar_window.is_some()) {
        ink::close(s);
    }
    if s.call_card.is_none() && s.call_card_window.is_some() {
        call_card::close(s);
    }
}
