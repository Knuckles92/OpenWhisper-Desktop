//! Headless unit tests for `openwhisper-rune` covering all 11 overlay looks, theme tokens,
//! state transitions, and direct `ow-app` integration without opening any OS desktop windows.

use openwhisper_rune::looks::{ALL_LOOKS, BAND_H, listen, meter, tidy, verdict, work};
use openwhisper_rune::state::{AppState, OverlayPhase, Page, SettingsGroup};
use openwhisper_rune::theme::theme;
use openwhisper_rune::voice::Voice;
use rune::Shape;

#[test]
fn all_eleven_overlay_looks_render_in_dark_and_light() {
    let voice = Voice::sample();
    for dark in [true, false] {
        let t = theme(dark);
        for &(look, key, label) in &ALL_LOOKS {
            assert!(!key.is_empty());
            assert!(!label.is_empty());
            let listening = listen(Shape::new(), look, &voice, 300.0, 1.0, dark);
            assert!(
                !listening.ops.is_empty(),
                "look {key} (dark={dark}) produced empty listening shape"
            );
            let working = work(Shape::new(), look, &voice, 300.0, 0.75, 1.2, dark);
            assert!(
                !working.ops.is_empty(),
                "look {key} (dark={dark}) produced empty transcribing shape"
            );
        }
        let cleaned = tidy(Shape::new(), 300.0, 0.7, t.text, t.purple);
        assert!(!cleaned.ops.is_empty());
        let ok = verdict(
            Shape::new(),
            300.0,
            0.4,
            true,
            t.green,
            [t.accent, t.amber, t.purple],
        );
        assert!(!ok.ops.is_empty());
        let cancel = verdict(Shape::new(), 300.0, 0.4, false, t.red, [t.red; 3]);
        assert!(!cancel.ops.is_empty());
        let m = meter(
            Shape::new(),
            &voice,
            260.0,
            24.0,
            [t.accent, t.green, t.amber, t.border],
        );
        assert!(!m.ops.is_empty());
        const { assert!(BAND_H > 0.0) };
    }
}

#[test]
fn offline_state_boots_with_all_surfaces_populated() {
    let mut s = AppState::new_with_backend(None, true);
    assert_eq!(s.page, Page::QuickRecord);
    assert!(!s.history.is_empty());
    assert!(!s.meetings.is_empty());
    assert!(s.selected_meeting.is_some());
    assert!(!s.walkthroughs.is_empty());
    assert!(s.selected_walkthrough.is_some());
    assert_eq!(SettingsGroup::ALL.len(), 9);

    s.overlay_phase = OverlayPhase::Recording;
    for _ in 0..65 {
        let _ = s.step(1.0 / 60.0);
    }
    assert!(s.recording_secs >= 1);
    assert!(s.is_busy_dictating());

    s.overlay_phase = OverlayPhase::Done;
    s.overlay_age = 0.0;
    for _ in 0..100 {
        let _ = s.step(1.0 / 60.0);
    }
    assert_eq!(s.overlay_phase, OverlayPhase::Idle);
}
