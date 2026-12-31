//! Headless unit tests for `openwhisper-rune` covering all 11 overlay looks, theme tokens,
//! state transitions, and direct `ow-app` integration without opening any OS desktop windows.

use openwhisper_rune::looks::{ALL_LOOKS, BAND_H, listen, meter, tidy, verdict, work};
use openwhisper_rune::state::{AppState, OverlayPhase, Page, SettingsGroup};
use openwhisper_rune::theme::theme;
use openwhisper_rune::voice::Voice;
use rune::Shape;

#[cfg(windows)]
#[test]
fn ui_thread_has_stack_space_for_the_recording_overlay() {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(env!("CARGO_BIN_EXE_openwhisper")).unwrap();
    // The OS sets the initial thread's stack from the executable's PE header.
    // A test harness worker or RUST_MIN_STACK would miss a linker regression.
    file.seek(SeekFrom::Start(0x3c)).unwrap();
    let mut offset = [0; 4];
    file.read_exact(&mut offset).unwrap();
    file.seek(SeekFrom::Start(u64::from(u32::from_le_bytes(offset))))
        .unwrap();
    let mut header = [0; 104];
    file.read_exact(&mut header).unwrap();
    assert_eq!(&header[..4], b"PE\0\0");
    let reserve = match u16::from_le_bytes(header[24..26].try_into().unwrap()) {
        0x20b => u64::from_le_bytes(header[96..104].try_into().unwrap()),
        0x10b => u64::from(u32::from_le_bytes(header[96..100].try_into().unwrap())),
        _ => panic!("Unexpected Windows executable format"),
    };
    assert!(reserve >= 16 * 1024 * 1024, "UI stack reserve {reserve}");
}

#[test]
fn installer_probe_verifies_the_native_view_without_booting_a_profile() {
    let profile = tempfile::tempdir().unwrap();
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_openwhisper"))
        .args(["--verify-bundled-ui", "--list-scenes"])
        .env("OPENWHISPER_DATA_DIR", profile.path())
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(profile.path().read_dir().unwrap().count(), 0);
}

#[test]
fn desktop_help_includes_the_settings_channel_command() {
    let profile = tempfile::tempdir().unwrap();
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_openwhisper"))
        .args(["--help", "--list-scenes"])
        .env("OPENWHISPER_DATA_DIR", profile.path())
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(String::from_utf8_lossy(&result.stdout).contains("--channel"));
    assert_eq!(profile.path().read_dir().unwrap().count(), 0);
}

#[test]
fn native_worker_handles_its_pipe_before_desktop_startup() {
    // An empty pipe is an invalid load request. The extra tooling flag makes
    // a dispatch regression fail safely instead of launching the desktop.
    let profile = tempfile::tempdir().unwrap();
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_openwhisper"))
        .args(["--openwhisper-native-worker", "--list-scenes"])
        .env("OPENWHISPER_DATA_DIR", profile.path())
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(result.stdout.is_empty());
    assert_eq!(profile.path().read_dir().unwrap().count(), 0);
}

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
    assert_eq!(SettingsGroup::ALL.len(), 10);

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

#[test]
fn snap_markup_rasterization_and_png_roundtrip() {
    use openwhisper_rune::app_models::{SnapDestination, SnapMark, SnapSessionState, SnapTool};
    use openwhisper_rune::media::{decode_data_url, make_demo_screenshot};

    let frame = make_demo_screenshot(0, 320, 200);
    let mut sn = SnapSessionState::new(SnapDestination::Standalone, frame, true);
    for (idx, tool) in SnapTool::ALL.into_iter().enumerate() {
        let m = SnapMark {
            id: idx as u64 + 1,
            tool,
            color_idx: idx,
            stroke_width: 3.0,
            start: [0.15, 0.2],
            end: [0.65, 0.75],
            points: vec![[0.15, 0.2], [0.4, 0.45], [0.65, 0.75]],
            step_num: 1,
            text: "Step".into(),
            infill: true,
            redact_style: "pixelate".into(),
        };
        let sh = m.paint_shape(Shape::new(), 320.0, 200.0);
        assert!(
            !sh.ops.is_empty(),
            "tool {:?} produced empty vector shape",
            tool
        );
        sn.marks.push(m);
    }

    let summary = sn.markup_summary();
    assert!(!summary.is_empty());

    // Explicitly verify Step digits, Text callouts, and filled Ellipse paint interior pixels!
    let blank = openwhisper_rune::media::RgbaSurface::new(240, 140, [0, 0, 0, 255]).into_cached();
    let mut sn_check = SnapSessionState::new(SnapDestination::Standalone, blank, true);
    sn_check.marks.push(SnapMark {
        id: 101,
        tool: SnapTool::Step,
        color_idx: 3, // Blue circle with white digit "1"
        stroke_width: 3.0,
        start: [0.2, 0.5],
        end: [0.2, 0.5],
        points: Vec::new(),
        step_num: 1,
        text: String::new(),
        infill: false,
        redact_style: "blackout".into(),
    });
    sn_check.marks.push(SnapMark {
        id: 102,
        tool: SnapTool::Text,
        color_idx: 4, // Yellow pill with dark text "OK"
        stroke_width: 3.0,
        start: [0.4, 0.35],
        end: [0.4, 0.35],
        points: Vec::new(),
        step_num: 0,
        text: "OK".into(),
        infill: false,
        redact_style: "blackout".into(),
    });
    sn_check.marks.push(SnapMark {
        id: 103,
        tool: SnapTool::Ellipse,
        color_idx: 0, // Coral red with interior infill
        stroke_width: 3.0,
        start: [0.7, 0.25],
        end: [0.95, 0.75],
        points: Vec::new(),
        step_num: 0,
        text: String::new(),
        infill: true,
        redact_style: "blackout".into(),
    });
    let out = sn_check.export_composited();
    // 1. White digit pixels inside Step badge around (48, 70)
    let mut white_step_px = 0usize;
    for y in 60..80 {
        for x in 38..58 {
            let i = (y * out.width as usize + x) * 4;
            if out.rgba[i] > 240 && out.rgba[i + 1] > 240 && out.rgba[i + 2] > 240 {
                white_step_px += 1;
            }
        }
    }
    assert!(
        white_step_px > 5,
        "Step badge should rasterize white digit pixels"
    );

    // 2. Dark glyph pixels inside yellow Text callout pill around (96..160, 49..80)
    let mut dark_text_px = 0usize;
    for y in 52..76 {
        for x in 100..155 {
            let i = (y * out.width as usize + x) * 4;
            if out.rgba[i] < 40 && out.rgba[i + 1] < 40 && out.rgba[i + 2] < 40 {
                dark_text_px += 1;
            }
        }
    }
    assert!(
        dark_text_px > 5,
        "Text callout should rasterize dark text glyph pixels"
    );

    // 3. Reddish infill pixel at the exact center of the filled Ellipse (198, 70)
    let ci = (70 * out.width as usize + 198) * 4;
    assert!(
        out.rgba[ci] > 15,
        "Filled ellipse center should receive semi-transparent infill tint, got {:?}",
        &out.rgba[ci..ci + 4]
    );
    assert!(summary.contains("Arrow") && summary.contains("Redact"));
    let exported = sn.export_composited();
    assert_eq!((exported.width, exported.height), (320, 200));
    let data_url = exported.to_png_data_url().expect("encode PNG data URL");
    assert!(data_url.starts_with("data:image/png;base64,"));
    let raw_png = decode_data_url(&data_url).expect("decode base64");
    assert!(raw_png.starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[test]
fn walkthrough_column_and_secondary_surface_timers() {
    use openwhisper_rune::app_models::{CallCardUiState, WalkthroughReadyUiState};
    use ow_app::call_watch::CallCard;
    use ow_app::controller::WalkthroughReady;

    let mut s = AppState::new_with_backend(None, true);
    assert!(s.media.pixels("shot-1").is_some());
    assert!(s.media.pixels("shot-2").is_some());
    assert!(!s.automation_actions.is_empty());
    assert!(!s.call_app_rules.is_empty());

    // Live walkthrough advances voice-tick bars & elapsed clock.
    s.walkthrough_recording = true;
    for _ in 0..30 {
        let _ = s.step(1.0 / 30.0);
    }
    assert!(s.walkthrough_ui.elapsed_secs >= 0.9);
    assert!(!s.walkthrough_ui.voice_ticks.is_empty());

    // Walkthrough Ready card pauses auto-dismiss while hovered, dismisses once expired.
    s.walkthrough_ready = Some(WalkthroughReadyUiState::from_card(
        WalkthroughReady::preview_sample(
            "wt-1".into(),
            "Guide".into(),
            Some("W-001".into()),
            2,
            30,
        ),
    ));
    s.walkthrough_ready.as_mut().unwrap().hovered = true;
    for _ in 0..20 {
        let _ = s.step(1.0);
    }
    assert!(s.walkthrough_ready.is_some());
    s.walkthrough_ready.as_mut().unwrap().hovered = false;
    for _ in 0..20 {
        let _ = s.step(1.0);
    }
    assert!(s.walkthrough_ready.is_none());

    // Call card counts down cleanly to auto-dismiss.
    s.call_card = Some(CallCardUiState::new(CallCard::Offer {
        id: 1,
        headline: "Zoom".into(),
        meeting: None,
        app: "Zoom".into(),
        can_always_record: true,
        seconds: 2,
    }));
    for _ in 0..4 {
        let _ = s.step(1.0);
    }
    assert!(s.call_card.is_none());
}
