//! Drive the real Rune view, keyboard handler and controller event adapter
//! without starting platform services, opening devices or reading user data.
use super::*;
use crate::bridge::apply_backend_event;
use crate::state::ConfirmAction;
use ow_core::DictationState;
use ow_walkthrough::live::Action;
use rune::{Env, Runtime, TextEdit};
use serde_json::{Value, json};

fn desktop(size: (f32, f32)) -> Runtime<AppState> {
    let mut state = default_offline_state();
    state.settings.overlay_look = "hidden".into();
    let mut rt = Runtime::new(state, view, size, Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

fn send(rt: &mut Runtime<AppState>, name: &str, value: Value) {
    rt.update(|s, tx| {
        apply_backend_event(s, name, &value, tx);
    });
}

fn press(rt: &mut Runtime<AppState>, key: &str) {
    rt.frame(0.25);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("Missing {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.25);
}

fn shortcut(rt: &mut Runtime<AppState>, key: Key, shift: bool) {
    let mut ev = KeyEvent {
        key,
        mods: Default::default(),
    };
    ev.mods.cmd = ev.key != Key::Escape;
    ev.mods.shift = shift;
    rt.update(|s, tx| assert!(on_key_capture(s, &ev, tx)));
    rt.frame(0.25);
}

#[test]
fn function_key_capture_matches_the_windows_hotkey_hook() {
    for number in 1..=24 {
        let chord = format_captured_key(&KeyEvent {
            key: Key::Function(number),
            mods: Default::default(),
        })
        .unwrap();
        let hook = ow_platform::hotkeys::win32_vk_to_key_name(0x6f + u32::from(number)).unwrap();
        assert_eq!(chord.to_ascii_lowercase(), hook);
    }
}

#[test]
fn startup_failure_never_offers_a_simulated_recording() {
    let mut rt = Runtime::new(
        AppState::new_booting(),
        view,
        (820.0, 580.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("qr-record-btn").is_none());
    rt.update(|s, _| {
        s.booting = false;
        s.boot_error = Some("Cannot open the database".to_owned());
    });
    rt.frame(0.25);
    assert!(rt.find("boot-quit").is_some());
    assert!(rt.find("qr-record-btn").is_none());
    assert!(rt.state.history.is_empty());
}

#[test]
fn compact_recording_keeps_the_footer_in_view() {
    let mut rt = desktop((420.0, 250.0));
    rt.update(|s, _| {
        s.window_mode = WindowMode::Compact;
        scene_recording(s, RecordingOverlayLook::Bars, OverlayPhase::Recording);
    });
    rt.frame(0.25);
    for key in [
        "compact-foot-settings",
        "compact-foot-tray",
        "compact-foot-quit",
    ] {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        assert!(
            (0.0..420.0).contains(&x) && (0.0..250.0).contains(&y),
            "{key} at {x}, {y}"
        );
    }
}

#[test]
fn export_picker_retains_checked_rows_when_search_changes() {
    let mut rt = desktop((1220.0, 1010.0));
    rt.update(|s, _| {
        s.history_export = Some(Default::default());
        s.load_archive();
    });
    press(&mut rt, "exp-choose");
    press(&mut rt, "exp-row-sample-1");
    rt.update(|s, _| {
        s.history_export.as_mut().unwrap().selection_search = TextEdit::new("both monitors")
    });
    rt.frame(0.25);
    assert!(rt.find("exp-row-sample-1").is_none());
    press(&mut rt, "exp-row-sample-2");
    let exp = rt.state.history_export.as_ref().unwrap();
    assert_eq!(exp.selected_ids.as_ref().unwrap().len(), 2);
    press(&mut rt, "exp-all");
    assert!(
        rt.state
            .history_export
            .as_ref()
            .unwrap()
            .selected_ids
            .is_none()
    );
}

#[test]
fn compact_picker_closes_and_host_actions_fit_the_window() {
    let mut rt = desktop((440.0, 680.0));
    shortcut(&mut rt, Key::Command('c'), true);
    press(&mut rt, "compact-mic-pick");
    assert!(rt.find("dropdown-sheet").is_some());
    press(&mut rt, "mic-default");
    assert!(rt.state.menu.is_none());
    assert_eq!(rt.state.window_mode, WindowMode::Compact);
    for width in [440.0, 980.0, 1220.0] {
        let mut rt = desktop((width, 760.0));
        shortcut(&mut rt, Key::Command('h'), true);
        // The button gives way to the code while one is open.
        rt.update(|s, _| s.remote_status.as_mut().unwrap().active_pairing_code = None);
        rt.frame(0.25);
        for key in ["host-toggle", "hdr-host", "host-new-code"] {
            let (x, _) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            assert!((0.0..width).contains(&x), "{key} at {x} in {width}");
        }
        press(&mut rt, "hdr-host");
        assert_eq!(rt.state.window_mode, WindowMode::Normal);
    }
}

#[test]
fn retry_all_snapshots_available_audio_and_cancels_between_takes() {
    let mut rt = desktop((1220.0, 760.0));
    rt.update(|s, _| {
        s.history_open = true;
        s.settings.cleanup_enabled = true;
        for id in ["one", "two", "missing", "three"] {
            let mut entry = s.history[0].clone();
            entry.id = id.to_owned();
            entry.source = "failed_recording".into();
            entry.audio_path = (id != "missing").then(|| format!("{id}.wav"));
            s.retry_queue.push(entry);
        }
    });
    press(&mut rt, "hist-retry-all");
    assert!(
        rt.state
            .confirm_dialog
            .as_ref()
            .unwrap()
            .message
            .contains("3 recordings")
    );
    press(&mut rt, "confirm-ok");
    rt.update(|s, tx| {
        s.retry_queue.clear();
        s.advance_retry_batch(false, tx);
    });
    let batch = rt.state.retry_batch.as_ref().unwrap();
    assert_eq!(batch.total, 3);
    assert_eq!(batch.remaining.front().unwrap(), "three");
    press(&mut rt, "hist-retry-all");
    assert!(rt.state.retry_batch.as_ref().unwrap().canceled);
    rt.update(|s, tx| s.advance_retry_batch(true, tx));
    assert!(rt.state.retry_batch.is_none());
    assert!(
        rt.state
            .toast
            .as_ref()
            .unwrap()
            .message
            .contains("1 skipped")
    );
}

#[test]
fn saved_recordings_keep_the_destination_reviewed_before_dispatch() {
    use crate::state::SavedRecordingAction;
    let mut s = default_offline_state();
    s.settings.selected_backend = "parakeet".to_owned();
    s.settings.cleanup_enabled = false;
    s.review_saved_recording(
        "local".into(),
        SavedRecordingAction::Transcribe { scope: None },
    );
    let ConfirmAction::SavedRecording { destination, .. } = s.confirm_dialog.take().unwrap().action
    else {
        panic!("missing review")
    };
    assert!(destination.speech_destination.is_none());
    assert!(destination.cleanup_provider.is_none());
    s.review_saved_recording(
        "failed".into(),
        SavedRecordingAction::Retry { queued: true },
    );
    assert!(s.confirm_dialog.is_none());

    s.settings.selected_backend = "openai_api".to_owned();
    s.settings.speech_destination = "Audio is uploaded to test.example.".into();
    s.settings.cleanup_enabled = true;
    s.settings.cleanup_installed_agent_id = Some("chosen-agent".into());
    s.review_saved_recording(
        "failed".into(),
        SavedRecordingAction::Retry { queued: true },
    );
    s.settings.speech_destination = "Changed later".into();
    let review = s.confirm_dialog.take().unwrap();
    assert!(review.message.contains("test.example"));
    assert!(review.message.contains("chosen-agent"));
    let ConfirmAction::SavedRecording {
        destination,
        action,
        ..
    } = review.action
    else {
        panic!("missing review")
    };
    assert!(matches!(
        action,
        SavedRecordingAction::Retry { queued: true }
    ));
    assert_eq!(
        destination.speech_destination.as_deref(),
        Some("Audio is uploaded to test.example.")
    );
    assert_eq!(
        destination.cleanup_provider.as_deref(),
        Some("chosen-agent")
    );
}

#[test]
fn reader_never_saves_a_preview_or_offers_missing_audio() {
    let mut rt = desktop((1220.0, 760.0));
    let mut entry = rt.state.history[0].clone();
    entry.annotations = Some("Abbreviated notes…".into());
    entry.audio_path = None;
    rt.update(|s, _| s.open_history_entry(entry.clone()));
    rt.frame(0.25);
    assert!(rt.find("viewer-retry-btn").is_none());
    press(&mut rt, "viewer-notes-btn");
    assert!(rt.state.editing_notes.text.is_empty());
    assert!(rt.state.editing_summary.text.is_empty());
    assert!(rt.find("viewer-save-btn").is_some());
    rt.update(|s, _| s.viewer_notes_status = Some(Err("Read failed".to_owned())));
    rt.frame(0.25);
    assert!(rt.find("viewer-save-btn").is_none());
    entry.origin_device_id = Some("another-device".into());
    rt.update(|s, _| s.open_history_entry(entry));
    rt.frame(0.25);
    assert!(rt.find("viewer-notes-btn").is_none());
}

#[test]
fn start_profile_buttons_leave_unprofiled_uploads_alone() {
    let mut rt = desktop((1220.0, 760.0));
    press(&mut rt, "profile-plain");
    assert_eq!(rt.state.start_profile_id(), "");
    press(&mut rt, "profile-email");
    assert_eq!(rt.state.start_profile_id(), "email");
    assert!(!rt.state.settings.cleanup_enabled);
    press(&mut rt, "profile-standard-cleanup");
    assert_eq!(rt.state.start_profile_id(), "standard-cleanup");
    assert!(rt.state.settings.cleanup_enabled);
    rt.update(|s, _| s.window_mode = WindowMode::Compact);
    press(&mut rt, "compact-profile-email");
    assert_eq!(rt.state.start_profile_id(), "email");
    press(&mut rt, "compact-profile-plain");
    assert_eq!(rt.state.start_profile_id(), "");
    assert!(rt.state.selected_profile_id.is_empty());
    assert!(!rt.state.settings.cleanup_enabled);
}

#[test]
fn decode_positions_only_update_a_live_transcription() {
    let mut rt = desktop((1220.0, 760.0));
    send(&mut rt, "dictation:state", json!({"state": "transcribing"}));
    send(&mut rt, "dictation:progress", json!({"percent":48}));
    assert_eq!(rt.state.transcription_percent, Some(48));
    assert_eq!(rt.state.transcription_label(), "Transcribing (48%)");
    send(
        &mut rt,
        "overlay:state",
        json!({"state":"MomentLargeFileSplit"}),
    );
    assert_eq!(rt.state.transcription_label(), "Splitting large recording…");
    send(&mut rt, "overlay:state", json!({"state":"MomentCanceled"}));
    send(&mut rt, "dictation:progress", json!({"percent":96}));
    assert_eq!(rt.state.overlay_phase, OverlayPhase::Canceled);
    assert!(rt.state.transcription_percent.is_none());
    assert!(rt.state.overlay_notice.is_none());
    send(
        &mut rt,
        "overlay:state",
        json!({"state":"MomentCanceled", "noticeText":"Action canceled."}),
    );
    assert_eq!(rt.state.overlay_notice.as_deref(), Some("Action canceled."));
    rt.state
        .set_deep
        .core
        .insert("show_transcription_progress".into(), json!(false));
    send(&mut rt, "dictation:state", json!({"state": "transcribing"}));
    send(&mut rt, "dictation:progress", json!({"percent":48}));
    assert!(rt.state.transcription_percent.is_none());
    assert_eq!(rt.state.transcription_label(), "Transcribing…");
}

#[test]
fn every_look_paints_on_the_first_recording_event_without_audio_or_labels() {
    let mut rt = desktop((1220.0, 760.0));
    for (look, name, _) in crate::looks::ALL_LOOKS {
        rt.state.look = look;
        rt.state.settings.overlay_show_labels = false;
        send(&mut rt, "overlay:state", json!({"state":"Recording"}));
        assert!(
            !rt.state.band.get().is_empty(),
            "blank first frame for {name}"
        );
        send(&mut rt, "overlay:state", json!({"state":"Hidden"}));
    }
}

#[test]
fn early_overlay_signals_keep_one_clock_and_clear_the_previous_take() {
    let mut rt = desktop((1220.0, 760.0));
    send(&mut rt, "overlay:state", json!({"state":"MomentCanceled"}));
    send(
        &mut rt,
        "overlay:state",
        json!({
            "state":"CommandMode", "recordingDestination":"Editor", "handsFree":true
        }),
    );
    assert_eq!(rt.state.overlay_phase, OverlayPhase::Recording);
    rt.update(|s, _| {
        s.step(0.12);
    });
    send(&mut rt, "dictation:state", json!({"state":"recording"}));
    assert_eq!(rt.state.overlay_age, 0.12);
    assert_eq!(rt.state.overlay_destination.as_deref(), Some("Editor"));
    assert_eq!(rt.state.overlay_notice.as_deref(), Some("Command Mode"));
    assert!(rt.state.hands_free_active);

    send(
        &mut rt,
        "overlay:state",
        json!({"state":"Processing","processingStage":"processing"}),
    );
    assert_eq!(rt.state.overlay_age, 0.0);
    rt.update(|s, _| {
        s.step(0.08);
    });
    send(&mut rt, "dictation:state", json!({"state":"transcribing"}));
    assert_eq!(rt.state.overlay_age, 0.08);
    send(&mut rt, "overlay:state", json!({"state":"Hidden"}));
    send(&mut rt, "dictation:state", json!({"state":"idle"}));
    assert_eq!(rt.state.overlay_phase, OverlayPhase::Idle);
    send(&mut rt, "overlay:state", json!({"state":"Recording"}));
    assert!(rt.state.overlay_destination.is_none());
    assert!(rt.state.overlay_notice.is_none());
    assert!(!rt.state.hands_free_active);
    assert_eq!(rt.state.overlay_age, 0.0);
}

#[test]
fn hotkey_take_survives_device_notice_cleanup_and_filtered_history() {
    let mut rt = desktop((1220.0, 760.0));
    send(
        &mut rt,
        "dictation:state",
        json!({"state": DictationState::Recording}),
    );
    send(&mut rt, "dictation:preview", json!({"text":"Live text"}));
    send(
        &mut rt,
        "overlay:state",
        json!({"state":"MomentNotice","noticeText":"Switched mic"}),
    );
    assert_eq!(rt.state.overlay_phase, OverlayPhase::Recording);
    assert_eq!(rt.state.live_preview_text, "Live text");
    send(
        &mut rt,
        "overlay:state",
        json!({"state":"Processing","processingStage":"processing"}),
    );
    assert_eq!(rt.state.overlay_phase, OverlayPhase::Transcribing);
    send(
        &mut rt,
        "dictation:state",
        json!({"state": DictationState::CleaningUp}),
    );
    assert_eq!(rt.state.overlay_phase, OverlayPhase::Cleaning);
    send(
        &mut rt,
        "dictation:state",
        json!({"state": DictationState::Pasting}),
    );
    assert!(rt.state.is_busy_dictating());
    send(
        &mut rt,
        "dictation:state",
        json!({"state": DictationState::Idle}),
    );
    send(&mut rt, "overlay:state", json!({"state":"Hidden"}));
    let mut entry = json!(rt.state.history[0]);
    entry["dictationStats"] = json!({"transcriptionMs": 540, "requests": 1});
    send(&mut rt, "openwhisper://history-added", entry);
    rt.update(|s, _| s.history.clear());
    rt.frame(0.0);
    assert!(rt.find("qr-stage-result").is_some());
    let last = rt.state.last_result.as_ref().unwrap();
    assert_eq!(last.dictation_stats.as_ref().unwrap().transcription_ms, 540);
    assert!(rt.find("qr-result-retry").is_none());
    send(&mut rt, "history:changed", json!({"action":"cleared"}));
    assert!(rt.state.last_result.is_none());
}

#[test]
fn calendar_shortcut_and_month_navigation_filter_the_right_day() {
    let mut rt = desktop((1220.0, 760.0));
    rt.state.history_day_filter = Some((2024, 12, 31));
    shortcut(&mut rt, Key::Command('d'), true);
    assert_eq!(rt.state.history_calendar.unwrap().month, 12);
    press(&mut rt, "cal-next");
    assert_eq!(rt.state.history_calendar.unwrap().year, 2025);
    press(&mut rt, "cal-filter-day");
    assert!(rt.state.history_open);
    assert_eq!(rt.state.history_day_filter, Some((2025, 1, 1)));
    let stamp = chrono::Local::now();
    assert_eq!(
        widgets::local_day(&stamp.to_rfc3339()),
        Some(stamp.date_naive())
    );
    assert_eq!(widgets::local_day("📝📝📝"), None);
    assert_eq!(widgets::short_timestamp("📝📝📝"), "📝📝📝");
}

#[test]
fn settings_search_is_available_at_both_widths_and_navigation_clears_it() {
    for size in [(520.0, 650.0), (1220.0, 760.0)] {
        let mut rt = desktop(size);
        shortcut(&mut rt, Key::Command('k'), false);
        assert!(rt.find("settings-search").is_some());
        rt.update(|s, _| s.settings_query = TextEdit::new("microphone"));
        press(
            &mut rt,
            if size.0 > 780.0 {
                "set-nav-home"
            } else {
                "cnav-home"
            },
        );
        assert!(rt.state.settings_query.text.is_empty());
        assert_eq!(rt.state.settings_page, SettingsPage::Home);
        shortcut(&mut rt, Key::Escape, false);
        assert!(!rt.state.settings_open);
        if size.0 > 780.0 {
            press(&mut rt, "qr-model-change");
            press(&mut rt, "model-more");
            assert_eq!(rt.state.settings_page, SettingsPage::VoiceModel);
        }
    }
}

#[test]
fn scratchpad_inserts_at_selection_and_appends_replies_as_blocks() {
    let mut state = default_offline_state();
    state.scratchpad_text = TextEdit::new("Write this today");
    state.scratchpad_text.set_selection(6, 10);
    state.insert_scratchpad_dictation("it");
    assert_eq!(state.scratchpad_text.text, "Write it today");
    state.append_scratchpad_reply("  你好  ");
    state.append_scratchpad_reply("  ");
    assert_eq!(state.scratchpad_text.text, "Write it today\n\n你好");
    state.scratchpad_text = TextEdit::new("First\n");
    state.append_scratchpad_reply("Second");
    assert_eq!(state.scratchpad_text.text, "First\n\nSecond");
}

#[test]
fn clear_history_requires_separate_audio_opt_in_and_keeps_other_devices() {
    let mut rt = desktop((1220.0, 760.0));
    rt.update(|s, _| {
        s.history_open = true;
        s.history[0].origin_device_id = Some("peer".into());
    });
    press(&mut rt, "hist-menu-btn");
    press(&mut rt, "hist-clear-local-btn");
    assert!(matches!(
        rt.state.confirm_dialog.as_ref().unwrap().action,
        ConfirmAction::ClearLocalHistory {
            delete_audio: false
        }
    ));
    press(&mut rt, "confirm-delete-audio");
    assert!(matches!(
        rt.state.confirm_dialog.as_ref().unwrap().action,
        ConfirmAction::ClearLocalHistory { delete_audio: true }
    ));
    press(&mut rt, "confirm-cancel");
    assert!(rt.state.history.len() > 1);
    press(&mut rt, "hist-menu-btn");
    press(&mut rt, "hist-clear-local-btn");
    press(&mut rt, "confirm-ok");
    assert_eq!(rt.state.history.len(), 1);
    assert_eq!(
        rt.state.history[0].origin_device_id.as_deref(),
        Some("peer")
    );
}

#[test]
fn meeting_audio_retry_and_paused_clock() {
    let mut rt = desktop((1220.0, 760.0));
    send(
        &mut rt,
        "consent:request",
        json!({
            "requestId":"meeting-audio-test", "kind":"meeting_system_audio",
            "title":"System audio unavailable", "detail":"Check your output.",
            "destination":"windows", "allowLabel":"Continue microphone only", "denyLabel":"Go back"
        }),
    );
    assert_eq!(
        rt.state.active_consent().unwrap().allow_label,
        "Continue microphone only"
    );
    press(&mut rt, "consent-retry");
    assert!(rt.state.active_consent().is_none());
    for (status, expected) in [("live", 1), ("paused", 1), ("live", 2), ("completed", 2)] {
        send(
            &mut rt,
            "meeting:updated",
            json!({"meetingId":"meeting-1", "status":status}),
        );
        rt.state.step(1.0);
        assert_eq!(rt.state.meeting_elapsed_secs, expected, "{status}");
    }
    assert!(!rt.state.meeting_recording);
}

#[test]
fn update_notice_opens_the_offer_and_restores_the_restart_action() {
    let mut rt = desktop((1220.0, 760.0));
    send(
        &mut rt,
        "updates:checked",
        json!({
            "currentVersion": "1.0.0", "latestVersion": "1.1.0", "channel": "stable",
            "sourceConfigured": true, "updateAvailable": true, "releaseNotes": "Test notes",
            "checkedAt": "2026-01-01T00:00:00Z", "stagedComponents": [],
            "downloadUrl": "https://example.test/update.zip", "sha256": "a".repeat(64)
        }),
    );
    press(&mut rt, "hdr-update-pill");
    assert!(rt.state.update_modal.open);
    assert!(rt.find("upd-install").is_some());
    rt.update(|s, _| s.update_modal.open = false);
    rt.frame(0.25);
    send(
        &mut rt,
        "download:progress",
        json!({
            "id":"app-update", "transactionId":"new", "status":"applying", "percent":100
        }),
    );
    rt.frame(0.25);
    assert!(rt.state.update_modal.open);
    assert!(rt.find("upd-restart-now").is_some());
    assert!(rt.find("upd-install").is_none());
}

#[test]
fn startup_fits_updates_above_the_taskbar_on_a_small_display() {
    let area = Some((1024.0, 728.0));
    let size = fit_window_size(WindowMode::Normal, 100, area);
    assert_eq!(size, (992.0, 696.0));
    assert_eq!(fit_window_size(WindowMode::Normal, 130, area), size);
    assert_eq!(
        fit_window_size(WindowMode::Normal, 100, None),
        (1167.0, 710.0)
    );
    let mut rt = desktop(size);
    assert_eq!(rt.state.last_window_layout, None);
    rt.update(|s, _| {
        s.update_modal.open = true;
        s.update_modal.rollback_error = Some("The startup check failed".into());
    });
    rt.frame(0.25);
    for key in ["upd-check", "upd-close-btn"] {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        assert!(
            (0.0..size.0).contains(&x) && (0.0..size.1).contains(&y),
            "{key}"
        );
    }
}

#[test]
fn software_updates_are_reachable_without_an_offer() {
    let mut rt = desktop((1220.0, 2400.0));
    press(&mut rt, "rail-settings");
    rt.update(|s, _| pages::settings::open_page(s, SettingsPage::General));
    press(&mut rt, "set-open-upd-modal");
    assert!(rt.state.update_modal.open);
    assert!(rt.find("upd-pref-beta").is_some());
    assert!(rt.find("upd-install").is_none());
}

#[test]
fn app_update_progress_is_scoped_to_its_transaction() {
    let mut rt = desktop((1220.0, 760.0));
    for (id, status, pct) in [("new", "downloading", 35), ("old", "applying", 100)] {
        send(
            &mut rt,
            "download:progress",
            json!({
                "id":"app-update", "transactionId":id, "status":status, "percent":pct
            }),
        );
    }
    assert!(rt.state.update_modal.downloading);
    assert_eq!(rt.state.update_modal.progress_pct, 35);
    assert!(!rt.state.update_needs_restart);
    assert!(!rt.state.quick_extra.downloads.contains_key("app-update"));
    send(
        &mut rt,
        "download:progress",
        json!({
            "id":"app-update", "transactionId":"new", "status":"canceled", "percent":0
        }),
    );
    assert!(!rt.state.update_modal.downloading);
}

#[test]
fn file_menu_opens_hotkeys_and_loads_the_export_picker() {
    let mut rt = desktop((1167.0, 710.0));
    press(&mut rt, "menu-file");
    press(&mut rt, "file-hotkeys");
    assert_eq!(rt.state.settings_page, SettingsPage::Hotkeys);
    shortcut(&mut rt, Key::Escape, false);
    press(&mut rt, "menu-file");
    press(&mut rt, "file-export");
    assert!(matches!(rt.state.archive, Some(Ok(_))));
    press(&mut rt, "exp-choose");
    assert!(rt.find("exp-row-sample-1").is_some());
}

#[test]
fn opening_another_workspace_does_not_leave_settings_in_front() {
    let mut rt = desktop((1167.0, 710.0));
    press(&mut rt, "rail-settings");
    shortcut(&mut rt, Key::Command('f'), false);
    assert!(rt.find("settings-search").is_some());
    send(&mut rt, "window:control", json!({"action":"stats"}));
    shortcut(&mut rt, Key::Escape, false);
    assert!(!rt.state.stats_open);
    assert!(rt.state.settings_open);
    press(&mut rt, "hdr-host");
    assert!(rt.find("host-dashboard-root").is_some());
    send(&mut rt, "window:control", json!({"action":"stats"}));
    rt.frame(0.5);
    assert!(rt.find("stats-modal").is_some());
    shortcut(&mut rt, Key::Escape, false);
    send(&mut rt, "window:control", json!({"action":"history"}));
    rt.frame(0.75);
    assert!(rt.find("history-sidebar").is_some());
    assert_eq!(rt.state.window_mode, WindowMode::Normal);
}

#[test]
fn history_drawer_overlays_without_shifting_the_main_stage() {
    let mut rt = desktop((1167.0, 710.0));
    let before = place(&rt, "main-stage");
    shortcut(&mut rt, Key::Command('h'), false);
    rt.frame(1.0);
    assert!(rt.find("history-sidebar").is_some());
    assert_eq!(place(&rt, "main-stage"), before);
    shortcut(&mut rt, Key::Command('h'), false);
    rt.frame(1.0);
    assert_eq!(place(&rt, "main-stage"), before);

    let mut narrow = desktop((420.0, 520.0));
    shortcut(&mut narrow, Key::Command('h'), false);
    narrow.frame(1.0);
    let [_, y, _, h] = place(&narrow, "history-sidebar");
    assert!(y + h <= 520.0);
}

#[test]
fn appearance_controls_transcription_progress_immediately() {
    let mut rt = desktop((1220.0, 2600.0));
    rt.update(|s, _| {
        pages::settings::open_page(s, SettingsPage::Appearance);
        s.transcription_percent = Some(42);
    });
    for expected in [false, true] {
        press(&mut rt, "set-show-transcription-progress");
        assert_eq!(rt.state.transcription_label().contains("42%"), expected);
    }
}

#[test]
fn closing_setup_ends_the_device_and_shortcut_checks() {
    let mut rt = desktop((1167.0, 710.0));
    rt.update(|s, _| {
        s.setup_wizard_open = true;
        s.setup_wizard.record_check_active = true;
        s.mic_test_active = true;
    });
    shortcut(&mut rt, Key::Escape, false);
    assert!(!rt.state.setup_wizard_open);
    assert!(!rt.state.mic_test_active);
    assert!(!rt.state.setup_wizard.record_check_active);
}

#[test]
fn window_commands_expose_the_requested_workspace() {
    let mut rt = desktop((1220.0, 760.0));
    send(
        &mut rt,
        "window:control",
        json!({"action":"set_compact_mode","saved":true}),
    );
    assert_eq!(rt.state.window_mode, WindowMode::Compact);
    send(
        &mut rt,
        "window:control",
        json!({"action":"switch_tab","tab":"meeting"}),
    );
    assert_eq!(rt.state.window_mode, WindowMode::Normal);
    assert_eq!(rt.state.page, Page::Meeting);
    send(
        &mut rt,
        "window:control",
        json!({"action":"switch_tab","tab":"upload"}),
    );
    assert_eq!(rt.state.page, Page::QuickRecord);
}

#[test]
fn developer_options_reveal_self_capture_and_esc_then_leaves_live_ink_open() {
    let mut rt = desktop((1220.0, 760.0));
    rt.update(|s, _| pages::settings::open_page(s, SettingsPage::Developer));
    rt.frame(0.25);
    assert!(rt.find("set-dev-redecode-guard").is_some());
    assert!(rt.find("set-dev-capture-own").is_none());
    press(&mut rt, "set-dev-mode");
    assert!(!rt.state.captures_own_windows());
    press(&mut rt, "set-dev-capture-own");
    assert!(rt.state.captures_own_windows());

    // Esc puts the drawing tool down first, then closes the page. The bar stays.
    rt.update(|s, tx| {
        s.ink_session = Some(crate::live_ink::InkSession::demo("wt", true, 0));
        windows::ink::perform(s, None, Action::Tool { tool: Tool::Arrow }, tx);
    });
    shortcut(&mut rt, Key::Escape, false);
    assert!(rt.state.settings_open);
    shortcut(&mut rt, Key::Escape, false);
    assert!(!rt.state.settings_open);
    assert!(rt.state.ink_session.is_some());
}

/// Where the element with this key is, as `[x, y, width, height]`.
fn place(rt: &Runtime<AppState>, key: &str) -> [f32; 4] {
    rt.presented(key)
        .unwrap_or_else(|| panic!("Missing {key}"))
        .0
}

fn scene(name: &str, size: (f32, f32)) -> Runtime<AppState> {
    let mut rt = desktop(size);
    rt.update(|s, _| {
        preview_scenes::seed_busy(s);
        let (_, set_up) = preview_scenes::SCENES
            .iter()
            .find(|(scene, _)| *scene == name)
            .unwrap_or_else(|| panic!("Missing scene {name}"));
        set_up(s);
    });
    rt.frame(0.5);
    rt.frame(1.0);
    rt
}

#[test]
fn minimum_window_keeps_actions_accessible_with_populated_data() {
    let spec = make_spec();
    for (scene, keys) in [
        ("export", &["exp-run", "exp-close", "exp-save-disk"][..]),
        (
            "reader",
            &["viewer-close", "viewer-del-btn", "viewer-scroll"],
        ),
        ("calendar", &["cal-month", "cal-today", "cal-next"]),
        ("setup", &["wiz-step-Ready", "wiz-next", "wiz-all-settings"]),
        ("hotkey-capture", &["hk-cancel", "hk-save"]),
        ("pop-walkthrough-zoom", &["wt-zoom-close"]),
        ("pop-walkthrough-prompt", &["pm-body-scroll"]),
        ("pop-action-editor", &["ra-cancel", "ra-save"]),
        ("scratchpad", &["sp-restore-btn"]),
        ("settings-remote-engine", &["set-open-host-dash"]),
        ("settings-backup", &["bk-save-as"]),
    ] {
        let mut state = default_offline_state();
        preview_scenes::seed_busy(&mut state);
        let (_, setup) = spec.scenes.iter().find(|(name, _)| *name == scene).unwrap();
        setup(&mut state);
        let mut rt = Runtime::new(state, view, (420.0, 520.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(1.0);
        for key in keys {
            let [x, y, w, h] = place(&rt, key);
            assert!(
                w > 0.0 && h > 0.0 && x >= 0.0 && x + w <= 420.5,
                "{scene} clips {key} horizontally at {x} + {w}"
            );
            if !scene.starts_with("settings-") {
                assert!(
                    y >= 0.0 && y + h <= 520.5,
                    "{scene} clips {key} vertically at {y} + {h}"
                );
            }
            if key.ends_with("scroll") {
                assert!(h >= 80.0, "{scene} leaves only {h} for the content");
            }
        }
    }
}

#[test]
fn larger_text_keeps_the_minimum_usable_without_exceeding_the_work_area() {
    assert_eq!(
        scaled_min_size(WindowMode::Normal, 130, None),
        (546.0, 676.0)
    );
    assert_eq!(
        scaled_min_size(WindowMode::Normal, 130, Some((1024.0, 620.0))),
        (546.0, 588.0)
    );
    assert_eq!(
        scaled_min_size(WindowMode::Compact, 130, None),
        (546.0, 325.0)
    );
}

#[test]
fn escape_dismisses_the_active_step_before_its_parent() {
    let mut rt = desktop((1167.0, 860.0));
    rt.update(|s, _| s.setup_wizard_open = true);
    press(&mut rt, "wiz-step-Record");
    press(&mut rt, "wiz-rebind-hotkey");
    assert!(rt.state.hotkey_capture.is_some());
    press(&mut rt, "hk-cancel");
    assert!(rt.state.hotkey_capture.is_none());
    assert!(rt.state.setup_wizard_open);
    shortcut(&mut rt, Key::Escape, false);
    shortcut(&mut rt, Key::Command('d'), true);
    press(&mut rt, "cal-month");
    assert!(rt.state.history_calendar.unwrap().picking_month);
    shortcut(&mut rt, Key::Escape, false);
    assert!(!rt.state.history_calendar.unwrap().picking_month);
    shortcut(&mut rt, Key::Escape, false);
    assert!(rt.state.history_calendar.is_none());

    let mut rt = scene("pop-pair", (720.0, 620.0));
    rt.update(|s, _| s.rem_deep.pair_busy = true);
    shortcut(&mut rt, Key::Escape, false);
    assert!(!rt.state.remote_extra.pair_modal_open && !rt.state.rem_deep.pair_busy);

    let mut rt = scene("pop-meeting-edit", (720.0, 620.0));
    rt.update(|s, _| s.mtg_deep.reader_editor.as_mut().unwrap().saving = true);
    shortcut(&mut rt, Key::Escape, false);
    assert!(rt.state.mtg_deep.reader_editor.is_some());
}

#[test]
fn review_drag_paths_track_the_visible_version() {
    let mut rt = scene("walkthrough-writeup", (1167.0, 710.0));
    rt.update(|s, _| {
        pages::walkthrough_review::refresh_documents(s);
        assert_eq!(s.wt_deep.review_doc_key.as_ref().unwrap().1, 3);
        s.wt_deep.review_pdf_path = Some("version-three.pdf".into());
    });
    press(&mut rt, "wt-mode-spoken");
    rt.update(|s, _| {
        pages::walkthrough_review::refresh_documents(s);
        assert_eq!(s.wt_deep.review_doc_key.as_ref().unwrap().1, 1);
        assert!(s.wt_deep.review_pdf_path.is_none());
    });
    press(&mut rt, "wt-mode-writeup");
    press(&mut rt, "wt-wu-mode-raw");
    assert!(rt.find("wt-wu-raw-3").is_some());
    let rt = scene("walkthrough-writeup-raw", (420.0, 520.0));
    for key in [
        "wt-version-picker",
        "wt-wu-mode-raw",
        "wt-wu-mode-preview",
        "wt-wu-mode-storyboard",
    ] {
        let (left, right) = span(&rt, key);
        assert!(left >= 0.0 && right <= 420.5, "{key} at {left}–{right}");
    }
}

#[test]
fn library_cancellation_and_retention_preserve_unsaved_narration() {
    use crate::state_walkthrough::{PendingLibraryAction as Pending, ReviewViewMode};
    let mut rt = scene("pop-walkthrough-library", (900.0, 680.0));
    rt.update(|s, _| {
        let detail = s.selected_walkthrough.as_ref().unwrap();
        s.wt_deep.sync_from_detail(detail, true);
        s.wt_deep.review_mode = ReviewViewMode::Spoken;
        s.wt_deep.draft_tail = TextEdit::new("Unpublished instructions");
    });
    shortcut(&mut rt, Key::Escape, false);
    assert!(rt.state.wt_deep.library_open);
    assert!(matches!(
        rt.state.wt_deep.pending_library_action,
        Some(Pending::Close)
    ));
    shortcut(&mut rt, Key::Escape, false);
    rt.update(|s, _| pages::walkthrough::select_walkthrough(s, "different-guide"));
    assert!(
        matches!(&rt.state.wt_deep.pending_library_action, Some(Pending::Select(id)) if id == "different-guide")
    );
    press(&mut rt, "wt-lib-cfm-cancel");
    rt.update(|s, _| {
        s.wt_deep.pending_library_action = Some(Pending::Retention {
            days: 30,
            label: "30 days".into(),
        })
    });
    press(&mut rt, "wt-lib-cfm-ok");
    assert!(rt.state.wt_deep.pending_library_action.is_none());
    assert!(rt.state.has_unsaved_walkthrough_edits());
    assert_eq!(rt.state.wt_deep.draft_tail.text, "Unpublished instructions");
}

#[test]
fn snap_actions_fit_narrow_displays_and_escape_restores_the_full_image() {
    let mut state = default_offline_state();
    state.snap_session = Some(SnapSessionState::new(
        SnapDestination::Standalone,
        make_demo_screenshot(0, 800, 600),
        true,
    ));
    let mut rt = Runtime::new(
        state,
        |s, cx| windows::snap::snap_surface(s, &theme_for_state(s, true), cx.window_size().into()),
        (720.0, 600.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);
    // Fit an 800 by 600 shot on a squarer monitor. Hit testing must exclude both bars.
    assert_eq!(place(&rt, "snap-hit-surface"), [0.0, 30.0, 720.0, 540.0]);
    assert_eq!(place(&rt, "snap-backdrop"), place(&rt, "snap-hit-surface"));
    for (tool, key) in [
        (SnapTool::Text, "snap-callout-text"),
        (SnapTool::Redact, "snap-redact-blur"),
    ] {
        rt.update(|s, _| s.snap_session.as_mut().unwrap().tool = tool);
        rt.frame(0.25);
        rt.frame(1.0);
        for button in [key, "snap-clear", "snap-save", "snap-cancel"] {
            let [x, y, w, h] = place(&rt, button);
            assert!(
                x >= 0.0 && x + w <= 720.5 && y >= 0.0 && y + h <= 600.5,
                "{button} at {x},{y} size {w},{h}"
            );
        }
    }
    shortcut(&mut rt, Key::Escape, false);
    let sn = rt.state.snap_session.as_ref().unwrap();
    assert!(!sn.editing_markup);
    assert_eq!(sn.selection, [0.0, 0.0, 1.0, 1.0]);
    shortcut(&mut rt, Key::Escape, false);
    assert!(rt.state.snap_session.is_none());
}

#[test]
fn missing_screenshot_does_not_start_a_replacement_capture() {
    let mut rt = desktop((800.0, 600.0));
    rt.update(|s, tx| bridge_walkthrough::annotate_shot(s, tx, "guide", "missing"));
    assert!(rt.state.snap_session.is_none());
    assert!(
        rt.state
            .toast
            .as_ref()
            .unwrap()
            .message
            .contains("unavailable")
    );
}

#[test]
fn long_dialogs_keep_their_buttons_and_close_in_view() {
    for (name, dialog, buttons) in [
        (
            "pop-meeting-edit",
            "meeting-reader-editor",
            ["red-cancel", "red-save"],
        ),
        (
            "pop-meeting-export",
            "meeting-archive-export",
            ["arch-cancel", "arch-run"],
        ),
        (
            "pop-action-editor",
            "rich-action-editor",
            ["ra-cancel", "ra-save"],
        ),
        (
            "pop-hook-program",
            "hook-editor-modal",
            ["hk-ed-cancel", "hk-ed-save"],
        ),
        (
            "pop-plugin-trust",
            "plugin-trust-modal",
            ["plugin-trust-modal-close", "plug-trust-ok"],
        ),
    ] {
        let rt = scene(name, (720.0, 620.0));
        let [x, y, w, h] = place(&rt, dialog);
        assert!(
            y >= 0.0 && y + h <= 620.0,
            "{name} is taller than the window"
        );
        for key in buttons {
            let [bx, by, bw, bh] = place(&rt, key);
            assert!(
                bx >= x && by >= y && bx + bw <= x + w && by + bh <= y + h,
                "{key} is outside {dialog}"
            );
        }
    }
}

#[test]
fn a_short_dialog_is_only_as_tall_as_its_words() {
    let rt = scene("pop-action-delete", (1170.0, 710.0));
    let [_, y, _, h] = place(&rt, "action-del-confirm");
    let [_, by, _, bh] = place(&rt, "del-act-ok");
    assert!((y + h) - (by + bh) < 24.0, "blank space under the buttons");
}

#[test]
fn settings_scrolls_its_list_to_the_open_page() {
    for (size, list, key) in [
        ((1170.0, 710.0), "settings-nav-scroll", "set-nav-Hotkeys"),
        ((720.0, 620.0), "settings-tabs", "cnav-Hotkeys"),
    ] {
        let mut rt = desktop(size);
        rt.update(|s, tx| {
            crate::pages::settings::open_page(s, crate::state::SettingsPage::Hotkeys);
            poll(s, 1.0, tx);
        });
        for step in 1..=30 {
            rt.frame(1.0 + f64::from(step) * 0.1);
        }
        let [x, y, w, h] = place(&rt, list);
        let [bx, by, bw, bh] = place(&rt, key);
        assert!(
            bx >= x - 1.0 && by >= y - 1.0 && bx + bw <= x + w + 1.0 && by + bh <= y + h + 1.0,
            "{key} is out of sight at {size:?}"
        );
    }
}

#[test]
fn settings_chapters_start_folded_except_the_open_page() {
    let mut rt = desktop((1170.0, 710.0));
    let show = |rt: &mut Runtime<AppState>, page| {
        rt.update(|s, tx| {
            pages::settings::open_page(s, page);
            poll(s, 1.0, tx);
        });
        rt.frame(0.25);
    };
    show(&mut rt, SettingsPage::Home);
    assert!(rt.find("set-chap-Dictation").is_some());
    for key in ["set-nav-Recording", "set-nav-Hotkeys"] {
        assert!(rt.find(key).is_none(), "{key} shows before it is unfolded");
    }

    press(&mut rt, "set-chap-Dictation");
    assert!(rt.find("set-nav-Recording").is_some());
    press(&mut rt, "set-chap-Dictation");
    assert!(rt.find("set-nav-Recording").is_none());

    // A page opened from elsewhere unfolds its own chapter, also when it was open already.
    show(&mut rt, SettingsPage::Hotkeys);
    assert!(rt.find("set-nav-Hotkeys").is_some());
    assert!(rt.find("set-nav-Recording").is_none());
    press(&mut rt, "set-chap-App");
    assert!(rt.find("set-nav-Hotkeys").is_none());
    show(&mut rt, SettingsPage::Hotkeys);
    assert!(rt.find("set-nav-Hotkeys").is_some());

    // Closing Settings folds them all again.
    rt.update(|s, tx| {
        s.settings_open = false;
        poll(s, 1.0, tx);
    });
    show(&mut rt, SettingsPage::Home);
    assert!(rt.find("set-nav-Hotkeys").is_none());
}

/// Left and right edges of the element with this key.
fn span(rt: &Runtime<AppState>, key: &str) -> (f32, f32) {
    let found = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("Missing {key}"));
    (found.rect[0], found.rect[0] + found.rect[2])
}

#[test]
fn log_lines_start_right_beside_the_day_list() {
    let mut rt = desktop((1170.0, 710.0));
    rt.update(|s, _| {
        pages::extra_modals::sample_logs(s);
        s.logs_open = true;
    });
    rt.frame(0.25);
    let (left, right) = span(&rt, "logs-days-scroll");
    assert!((right - left - 158.0).abs() < 0.5);
    let (lines, _) = span(&rt, "logs-scroll");
    assert!(lines - right < 1.5, "{} px of empty space", lines - right);
}

#[test]
fn screenshot_list_leaves_the_rest_of_the_gallery_to_the_picture() {
    let mut rt = desktop((1170.0, 710.0));
    rt.update(|s, _| {
        let gallery = &mut s.mtg_deep.screenshots;
        gallery.for_meeting_id = Some("m1".into());
        gallery.shots = vec![ow_core::meeting_screenshots::MeetingScreenshot {
            id: "a".repeat(32),
            seconds: 5,
        }];
        gallery.gallery_open = true;
    });
    rt.frame(0.25);
    let (left, right) = span(&rt, "gal-rail-scroll");
    assert!((right - left - 176.0).abs() < 0.5);
    let (picture, _) = span(&rt, "gal-loading");
    assert!((picture - right - 14.0).abs() < 0.5);
}

fn ask_before(s: &mut AppState, key: &str, on: bool) {
    s.set_deep.core.insert(key.into(), on.into());
}

#[test]
fn history_deletes_follow_the_ask_first_switch() {
    let mut rt = desktop((1280.0, 800.0));
    rt.update(|s, tx| {
        let mut entry = s.history[0].clone();
        entry.origin_device_id = None;
        entry.source = "dictation".into();
        let has = |s: &AppState| s.history.iter().any(|h| h.id == entry.id);

        crate::pages::history_panel::delete(s, &entry, tx);
        assert!(s.confirm_dialog.take().is_some() && has(s));

        ask_before(s, "confirm_history_entry_delete", false);
        for (origin, source) in [(Some("pc"), "dictation"), (None, "failed_recording")] {
            let mut other = entry.clone();
            other.origin_device_id = origin.map(str::to_owned);
            other.source = source.into();
            crate::pages::history_panel::delete(s, &other, tx);
            assert!(s.confirm_dialog.take().is_some() && has(s));
        }

        crate::pages::history_panel::delete(s, &entry, tx);
        assert!(s.confirm_dialog.is_none() && !has(s));
    });
}

#[test]
fn meeting_deletes_follow_the_ask_first_switch() {
    let mut rt = scene("pop-meeting-delete", (1280.0, 800.0));
    rt.update(|s, tx| {
        s.mtg_deep.delete_confirm_id = None;
        let id = s.selected_meeting.as_ref().unwrap().id.clone();
        crate::pages::meeting_reader::delete(s, tx);
        assert_eq!(s.mtg_deep.delete_confirm_id.take().as_ref(), Some(&id));

        ask_before(s, "confirm_meeting_delete", false);
        crate::pages::meeting_reader::delete(s, tx);
        assert!(s.mtg_deep.delete_confirm_id.is_none());
        assert!(s.selected_meeting.is_none() && s.meetings.iter().all(|m| m.id != id));
    });
}

#[test]
fn hotkey_capture_owns_controls_until_its_own_finish_event() {
    let mut rt = scene("walkthrough-writeup", (1040.0, 680.0));
    let old = rt.state.selected_walkthrough.clone().unwrap();
    rt.update(|s, _| {
        s.walkthrough_recording = false;
        s.active_walkthrough = Some(old.clone());
        s.walkthrough_ui.note_held = true;
        s.walkthrough_ui.cancel_confirming = true;
    });
    send(
        &mut rt,
        "walkthrough:updated",
        json!({"walkthroughId":"live","status":"capturing"}),
    );
    send(
        &mut rt,
        "walkthrough:panel",
        json!({"walkthroughId":"live","autoMode":true}),
    );
    assert!(rt.state.is_recording_walkthrough("live"));
    assert!(rt.state.active_walkthrough.as_ref().unwrap().auto_mode);
    assert!(!rt.state.walkthrough_ui.note_held);
    assert!(!rt.state.walkthrough_ui.cancel_confirming);
    assert_eq!(rt.state.walkthrough_ui.elapsed_secs, 0.0);
    send(
        &mut rt,
        "walkthrough:note",
        json!({"walkthroughId":"live","held":true}),
    );
    assert!(rt.state.walkthrough_ui.note_held);
    send(
        &mut rt,
        "walkthrough:updated",
        json!({"walkthroughId":"live","status":"paused"}),
    );
    send(
        &mut rt,
        "walkthrough:updated",
        json!({"walkthroughId":old.id,"status":"ready"}),
    );
    send(
        &mut rt,
        "walkthrough:stopped",
        json!({"walkthroughId":old.id}),
    );
    rt.update(|s, _| bridge_walkthrough::apply_live_detail(s, old));
    assert!(rt.state.is_recording_walkthrough("live"));
    assert!(rt.state.walkthrough_paused);
    rt.frame(1.1);
    assert!(rt.find("wt-finish-btn").is_some());
    send(
        &mut rt,
        "walkthrough:stopped",
        json!({"walkthroughId":"live"}),
    );
    rt.frame(1.2);
    assert!(rt.state.wt_deep.finishing);
    assert!(!rt.state.walkthrough_ui.note_held);
    assert!(!rt.state.walkthrough_recording);
    assert!(rt.find("wt-cancel-btn").is_none());
    assert!(rt.find("wt-snap-btn").is_none());
    assert!(rt.find("wt-finishing-panel").is_some());
    send(
        &mut rt,
        "walkthrough:updated",
        json!({"walkthroughId":"live","status":"ready"}),
    );
    assert!(rt.state.active_walkthrough.is_none());
    assert!(!rt.state.wt_deep.finishing);
    assert!(!rt.state.walkthrough_paused);
}

#[test]
fn background_capture_does_not_replace_a_review_in_progress() {
    let mut rt = scene("pop-walkthrough-library", (900.0, 680.0));
    let saved = rt.state.selected_walkthrough.clone().unwrap();
    rt.update(|s, _| {
        s.wt_deep.sync_from_detail(&saved, true);
        s.wt_deep.review_mode = crate::state_walkthrough::ReviewViewMode::Spoken;
        s.wt_deep.draft_tail = TextEdit::new("Unsaved narration");
    });
    send(
        &mut rt,
        "walkthrough:updated",
        json!({"walkthroughId":"capture","status":"capturing"}),
    );
    let mut shot = saved.clone();
    shot.id = "capture".into();
    rt.update(|s, _| bridge_walkthrough::apply_live_detail(s, shot.clone()));
    assert!(rt.state.is_recording_walkthrough("capture"));
    send(&mut rt, "walkthrough:removed", json!({"ids":["capture"]}));
    rt.update(|s, _| bridge_walkthrough::apply_live_detail(s, shot));
    assert!(rt.state.active_walkthrough.is_none());
    assert!(!rt.state.walkthrough_recording);
    assert_eq!(rt.state.selected_walkthrough.as_ref().unwrap().id, saved.id);
    assert_eq!(rt.state.wt_deep.draft_tail.text, "Unsaved narration");
    assert!(rt.state.has_unsaved_walkthrough_edits());
}

#[test]
fn section_progress_distinguishes_transcription_from_ai_and_fits_small_windows() {
    let mut rt = scene("walkthrough-writeup", (420.0, 520.0));
    let mut job =
        ow_walkthrough::write_up::WriteUpOperation::new("guide".into(), "finish".into(), true);
    for (cleaning, stage) in [(false, "Transcribing"), (true, "Cleaning up")] {
        job.section(2, 3, cleaning);
        send(&mut rt, "walkthrough:writing", json!(job.state()));
        rt.frame(2.0);
        assert_eq!(
            rt.state.walkthrough_ui.writing_label,
            Some(format!("{stage} section 2 of 3…"))
        );
        let (left, right) = span(&rt, "wt-cancel-writeup-btn");
        assert!(left >= 0.0 && right <= 420.5, "stop at {left}–{right}");
    }
    send(&mut rt, "walkthrough:writing", Value::Null);
    assert!(!rt.state.walkthrough_writing);
    assert!(rt.state.wt_deep.writing_job.is_none());
}

#[test]
fn live_recording_hints_only_advertise_bound_shortcuts() {
    use pages::walkthrough::live_shortcuts;
    assert!(live_shortcuts("", " ").contains("Take screenshot"));
    assert_eq!(live_shortcuts(" F5 ", ""), "Finish with F5");
    assert_eq!(live_shortcuts("", "F6"), "Screenshot with F6");
    assert_eq!(
        live_shortcuts("F5", "F6"),
        "Finish with F5 · Screenshot with F6"
    );
}

#[test]
fn narrow_walkthrough_keeps_recording_actions_and_review_above_options() {
    for (w, h) in [(420.0, 520.0), (740.0, 570.0)] {
        let mut rt = scene("walkthrough-writeup", (w, h));
        let [_, top, _, _] = place(&rt, "wt-rev-header");
        assert!(top < h, "review starts at {top}");
        send(
            &mut rt,
            "walkthrough:updated",
            json!({"walkthroughId":"test","status":"capturing"}),
        );
        for shots in [false, true] {
            if shots {
                rt.update(|s, _| {
                    let guide = s.selected_walkthrough.as_ref().unwrap();
                    s.active_walkthrough
                        .as_mut()
                        .unwrap()
                        .shots
                        .clone_from(&guide.shots);
                });
            }
            rt.frame(1.1);
            rt.frame(1.4);
            for key in [
                "wt-snap-btn",
                "wt-pause-btn",
                "wt-pop-column",
                "wt-finish-btn",
                "wt-cancel-btn",
            ] {
                let [x, y, width, height] = place(&rt, key);
                assert!(
                    x >= 0.0 && x + width <= w + 0.5 && y >= 0.0 && y + height <= h + 0.5,
                    "{key} in {w}x{h} with shots={shots} at {x},{y} ({width}x{height})"
                );
            }
        }
    }
}

#[test]
fn finish_keeps_only_the_current_guides_snap_and_waits_for_an_ongoing_save() {
    let mut rt = desktop((900.0, 680.0));
    send(
        &mut rt,
        "walkthrough:updated",
        json!({"walkthroughId":"live","status":"capturing"}),
    );
    rt.update(|s, tx| {
        s.snap_session = Some(SnapSessionState::new(
            SnapDestination::WalkthroughShot {
                walkthrough_id: "live".into(),
                shot_id: None,
            },
            make_demo_screenshot(0, 320, 200),
            true,
        ));
        assert!(!windows::snap::keep_for_guide(s, "other", tx));
        assert!(s.snap_session.is_some());
        assert!(windows::snap::keep_for_guide(s, "live", tx));
        assert!(s.snap_session.is_none());
        assert!(s.media.contains("shot-new"));

        s.wt_deep.saving_snap_for = Some("live".into());
        s.wt_deep.finishing = true;
        assert!(windows::snap::keep_for_guide(s, "live", tx));
        windows::snap::saved(s, "other", true);
        assert!(s.wt_deep.finishing);
        windows::snap::saved(s, "live", false);
        assert!(!s.wt_deep.finishing);
        assert!(s.is_recording_walkthrough("live"));
    });
}

#[test]
fn discard_closes_only_the_matching_picker_and_all_snap_modes_round_trip() {
    use ow_core::WalkthroughSnapMode::*;
    for mode in [Region, Window, Screen, Delayed] {
        let key = format!("{mode:?}").to_ascii_lowercase();
        assert_eq!(crate::state_walkthrough::parse_snap_mode(&key), mode);
    }
    let mut rt = desktop((900.0, 680.0));
    send(
        &mut rt,
        "walkthrough:updated",
        json!({"walkthroughId":"a","status":"capturing"}),
    );
    rt.update(|s, _| {
        s.snap_session = Some(SnapSessionState::new(
            SnapDestination::WalkthroughShot {
                walkthrough_id: "a".into(),
                shot_id: None,
            },
            make_demo_screenshot(0, 320, 200),
            false,
        ));
    });
    send(&mut rt, "walkthrough:removed", json!({"ids":["b"]}));
    assert!(rt.state.snap_session.is_some());
    send(&mut rt, "walkthrough:removed", json!({"ids":["a"]}));
    assert!(rt.state.snap_session.is_none());
}

/// The microphone reports its level 30 times a second. During a walkthrough that must not redraw
/// the windows, because the one behind a capture region covers a whole display.
#[test]
fn microphone_levels_redraw_only_the_windows_that_show_them() {
    let mut s = default_offline_state();
    let redraws = |s: &mut AppState, name: &str| {
        let value = json!({"level": 0.5, "source": "mic"});
        apply_backend_event(s, name, &value, &mut rune::Tx::default())
    };
    s.walkthrough_recording = true;
    assert!(!redraws(&mut s, "audio:level"));
    assert!((s.live_audio_level - 0.5).abs() < f32::EPSILON);
    assert!(redraws(&mut s, "walkthrough:note"));
    s.meeting_recording = true;
    assert!(redraws(&mut s, "audio:level"));
    s.meeting_recording = false;
    s.mic_test_active = true;
    assert!(redraws(&mut s, "audio:level"));
}

#[test]
fn walkthrough_storyboard_drag_animates_card_neighbors_drop_slot_and_settle() {
    let mut rt = scene("walkthrough-spoken", (1167.0, 860.0));
    let id0 = rt.state.wt_deep.draft_shots[0].shot.id.clone();
    let id1 = rt.state.wt_deep.draft_shots[1].shot.id.clone();
    let card0_key = format!("wt-shot-card-{id0}");
    let card1_key = format!("wt-shot-card-{id1}");
    let grip0_key = format!("{card0_key}-grip");

    let rect0_before = rt
        .presented(&card0_key)
        .expect("card 0 presented before drag")
        .0;
    let rect1_before = rt
        .presented(&card1_key)
        .expect("card 1 presented before drag")
        .0;
    let (gx, gy) = rt.find(&grip0_key).expect("grip 0 position");

    // Pressing the grip starts a drag and measures exact card heights from layout.
    rt.pointer_move(gx, gy);
    rt.pointer_down(gx, gy);
    rt.frame(1.0 / 60.0);
    {
        let drag = rt
            .state
            .wt_deep
            .storyboard_drag
            .as_ref()
            .expect("storyboard drag started on grip press");
        assert_eq!(drag.from, 0);
        assert!(!drag.active);
        assert!((drag.height(0) - rect0_before[3]).abs() < 1.5);
        assert!((drag.height(1) - rect1_before[3]).abs() < 1.5);
    }

    // Dragging down past card 1's midpoint lifts card 0, mounts the drop-slot placeholder,
    // moves card 0 immediately with the cursor, and springs card 1 upward into slot 0.
    let travel = rect1_before[3] * 0.72 + 12.0;
    rt.pointer_move(gx, gy + travel);
    rt.frame(1.0 / 60.0);
    {
        let drag = rt
            .state
            .wt_deep
            .storyboard_drag
            .as_ref()
            .expect("active storyboard drag");
        assert!(drag.active);
        assert_eq!(drag.to, 1);
    }
    assert!(
        rt.find("wt-drag-drop-slot").is_some(),
        "drop-slot indicator should appear while actively dragging"
    );

    let card0_lifted = rt.presented(&card0_key).expect("card 0 while dragging").0;
    assert!(
        (card0_lifted[1] - (rect0_before[1] + travel)).abs() < 2.0,
        "dragged card should track cursor immediately: before={}, lifted={}, travel={travel}",
        rect0_before[1],
        card0_lifted[1]
    );

    // Mid-spring check: card 1 should be animating upward (not teleported and not stuck).
    rt.frame(1.0 / 60.0);
    let card1_mid = rt.presented(&card1_key).expect("card 1 mid-spring").0;
    assert!(
        card1_mid[1] < rect1_before[1] - 2.0 && card1_mid[1] > rect0_before[1] + 2.0,
        "neighbor card should animate smoothly upward: before={}, mid={}, target={}",
        rect1_before[1],
        card1_mid[1],
        rect0_before[1]
    );

    // Let neighbor spring finish settling into slot 0 while drag is still held.
    for _ in 0..45 {
        rt.frame(1.0 / 60.0);
    }
    let card1_shifted = rt.presented(&card1_key).expect("card 1 shifted").0;
    assert!(
        (card1_shifted[1] - rect0_before[1]).abs() < 1.5,
        "neighbor card should arrive at slot 0: got {}, expected {}",
        card1_shifted[1],
        rect0_before[1]
    );

    // Releasing commits the reorder and smoothly settles card 0 from its release point
    // without jumping away from where it was released.
    let card0_at_release = rt.presented(&card0_key).expect("card 0 before release").0;
    rt.pointer_up(gx, gy + travel);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.wt_deep.storyboard_drag.is_none());
    assert_eq!(rt.state.wt_deep.draft_shots[0].shot.id, id1);
    assert_eq!(rt.state.wt_deep.draft_shots[1].shot.id, id0);
    assert_eq!(
        rt.state.wt_deep.last_reordered_row_key.as_deref(),
        Some(card0_key.as_str())
    );
    let expected_card0_rest = rect0_before[1] + rect1_before[3] + 12.0;
    let card0_after_one_frame = rt.presented(&card0_key).expect("card 0 settling frame 1").0;
    let lo = card0_at_release[1].min(expected_card0_rest) - 2.0;
    let hi = card0_at_release[1].max(expected_card0_rest) + 2.0;
    assert!(
        (lo..=hi).contains(&card0_after_one_frame[1]),
        "dropped card should glide smoothly without jumping: release={}, frame1={}, target={expected_card0_rest}",
        card0_at_release[1],
        card0_after_one_frame[1]
    );

    // After settling, both cards rest cleanly at their reordered positions.
    for _ in 0..45 {
        rt.frame(1.0 / 60.0);
    }
    let card0_settled = rt.presented(&card0_key).expect("card 0 settled").0;
    let card1_settled = rt.presented(&card1_key).expect("card 1 settled").0;
    assert!((card1_settled[1] - rect0_before[1]).abs() < 1.5);
    assert!((card0_settled[1] - expected_card0_rest).abs() < 1.5);
    assert!(rt.find("wt-drag-drop-slot").is_none());

    // Dragging slot 1 back up into slot 0 restores the original order cleanly.
    let (gx_back, gy_back) = rt
        .find(&format!("{card0_key}-grip"))
        .expect("reordered slot 1 grip");
    rt.pointer_move(gx_back, gy_back);
    rt.pointer_down(gx_back, gy_back);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(gx_back, gy_back - travel);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state
            .wt_deep
            .storyboard_drag
            .as_ref()
            .map(|d| (d.from, d.to)),
        Some((1, 0))
    );
    rt.pointer_up(gx_back, gy_back - travel);
    for _ in 0..45 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.wt_deep.storyboard_drag.is_none());
    assert_eq!(rt.state.wt_deep.draft_shots[0].shot.id, id0);
    assert_eq!(rt.state.wt_deep.draft_shots[1].shot.id, id1);

    // Pressing Escape mid-drag cancels without changing order and restores positions.
    // Also send multiple pointer_move events inside a single frame (simulating high-polling-rate mice)
    // to verify the drag never cancels prematurely while the button is still pressed.
    let (gx1, gy1) = rt
        .find(&format!("{card0_key}-grip"))
        .expect("restored slot 0 grip");
    rt.pointer_move(gx1, gy1);
    rt.pointer_down(gx1, gy1);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(gx1, gy1 + travel * 0.35);
    rt.pointer_move(gx1, gy1 + travel * 0.70);
    rt.pointer_move(gx1, gy1 + travel);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.wt_deep.storyboard_drag.as_ref().map(|d| d.to),
        Some(1)
    );
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Default::default(),
    });
    rt.pointer_up(gx1, gy1 + travel);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.wt_deep.storyboard_drag.is_none());
    assert_eq!(
        rt.state.wt_deep.draft_shots[0].shot.id, id0,
        "Escape should cancel the drag without reordering"
    );
    for _ in 0..45 {
        rt.frame(1.0 / 60.0);
    }
    let card0_after_escape = rt.presented(&card0_key).expect("card 0 after Escape").0;
    assert!((card0_after_escape[1] - rect0_before[1]).abs() < 1.5);

    // Unmounting the dragged card mid-drag cleanly clears drag state via on_unmount / cancel_drag.
    rt.pointer_move(gx1, gy1);
    rt.pointer_down(gx1, gy1);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(gx1, gy1 + travel);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.wt_deep.storyboard_drag.is_some());
    rt.update(|s, _| s.selected_walkthrough = None);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.wt_deep.storyboard_drag.is_none(),
        "unmounting the storyboard mid-drag should clear active drag state"
    );
}

#[test]
fn walkthrough_writeup_storyboard_drag_animates_and_reorders() {
    let mut rt = scene("walkthrough-writeup", (1167.0, 860.0));
    rt.update(|s, _| {
        let md = "Open settings.\n\n![Settings](shot-1.png)\n\nPick CUDA.\n\n![CUDA](shot-2.png)";
        if let Some(detail) = &mut s.selected_walkthrough {
            detail.writeup_markdown = md.into();
            if let Some(v) = detail.writeup_versions.last_mut() {
                v.markdown = md.into();
            }
            let detail = detail.clone();
            s.wt_deep.sync_from_detail(&detail, true);
            s.wt_deep
                .set_writeup_view_mode(crate::state_walkthrough::WriteupDisplayMode::Storyboard);
        }
    });
    rt.frame(0.25);

    assert!(rt.state.wt_deep.draft_writeup_rows.len() >= 2);
    let key0 = rt.state.wt_deep.draft_writeup_rows[0].key;
    let key1 = rt.state.wt_deep.draft_writeup_rows[1].key;
    let row0 = format!("wu-row-{key0}");
    let row1 = format!("wu-row-{key1}");
    let rect0 = rt.presented(&row0).expect("writeup row 0").0;
    let rect1 = rt.presented(&row1).expect("writeup row 1").0;
    let (gx, gy) = rt.find(&format!("{row0}-grip")).expect("writeup grip 0");

    rt.pointer_move(gx, gy);
    rt.pointer_down(gx, gy);
    rt.frame(1.0 / 60.0);
    let travel = rect1[3] * 0.75 + 12.0;
    rt.pointer_move(gx, gy + travel);
    rt.frame(1.0 / 60.0);

    assert!(rt.find("wt-drag-drop-slot").is_some());
    let lifted = rt.presented(&row0).expect("lifted writeup row 0").0;
    assert!((lifted[1] - (rect0[1] + travel)).abs() < 2.0);

    rt.pointer_up(gx, gy + travel);
    for _ in 0..45 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.wt_deep.storyboard_drag.is_none());
    assert_eq!(rt.state.wt_deep.draft_writeup_rows[0].key, key1);
    assert_eq!(rt.state.wt_deep.draft_writeup_rows[1].key, key0);
}

#[test]
fn walkthrough_library_modal_drag_animates_independently_of_background_stage() {
    let mut rt = scene("pop-walkthrough-library", (1167.0, 860.0));
    rt.update(|s, _| {
        s.wt_deep.review_mode = crate::state_walkthrough::ReviewViewMode::Spoken;
    });
    rt.frame(0.25);

    let id0 = rt.state.wt_deep.draft_shots[0].shot.id.clone();
    let id1 = rt.state.wt_deep.draft_shots[1].shot.id.clone();
    let card0_path = format!("wt-lib-review-scroll/wt-spoken-body/wt-shot-card-{id0}");
    let card1_path = format!("wt-lib-review-scroll/wt-spoken-body/wt-shot-card-{id1}");
    let grip0_path = format!("{card0_path}/wt-shot-card-{id0}-grip");

    let rect0 = rt.presented(&card0_path).expect("library card 0").0;
    let rect1 = rt.presented(&card1_path).expect("library card 1").0;
    let (gx, gy) = rt.find(&grip0_path).expect("library grip 0");

    rt.pointer_move(gx, gy);
    rt.pointer_down(gx, gy);
    rt.frame(1.0 / 60.0);
    let drag = rt
        .state
        .wt_deep
        .storyboard_drag
        .as_ref()
        .expect("library drag started");
    assert!(drag.scope.in_library);
    assert!((drag.height(0) - rect0[3]).abs() < 1.5);
    assert!((drag.height(1) - rect1[3]).abs() < 1.5);

    let travel = rect1[3] * 0.72 + 12.0;
    rt.pointer_move(gx, gy + travel);
    rt.frame(1.0 / 60.0);
    let lifted = rt.presented(&card0_path).expect("library lifted card 0").0;
    assert!((lifted[1] - (rect0[1] + travel)).abs() < 2.0);
    assert!(
        rt.find("wt-lib-review-scroll/wt-spoken-body/wt-drag-drop-slot")
            .is_some()
    );
    assert!(
        rt.find("wt-storyboard-scroll/wt-spoken-body/wt-drag-drop-slot")
            .is_none(),
        "background stage should not show a drop slot during a library modal drag"
    );

    rt.pointer_up(gx, gy + travel);
    for _ in 0..45 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.wt_deep.storyboard_drag.is_none());
    assert_eq!(rt.state.wt_deep.draft_shots[0].shot.id, id1);
    assert_eq!(rt.state.wt_deep.draft_shots[1].shot.id, id0);
}

#[test]
fn quick_record_remote_model_card_renders_all_states_and_sleeps_when_idle() {
    // Local backend should keep the compact summary without the remote link diagram.
    let local = desktop((1220.0, 820.0));
    assert!(local.find("qr-engine-summary").is_some());
    assert!(local.find("qr-remote-link").is_none());

    // Connected idle over Tailscale renders the diagram & compute row and sleeps at 0 CPU.
    let mut idle = scene("quick-remote", (1220.0, 820.0));
    assert!(idle.find("qr-remote-link").is_some());
    assert!(idle.find("qr-remote-wire").is_some());
    assert!(idle.find("qr-remote-hw").is_some());
    assert!(!idle.state.remote_link_animating());

    // A heartbeat increment triggers a brief return pulse that decays back to idle.
    idle.update(|s, _| {
        let mut next = s.remote_status.clone().unwrap();
        next.link_beat += 1;
        s.set_remote_status(next);
    });
    assert!(idle.state.remote_link_animating());
    assert!(idle.state.rem_deep.link_beat_anim > 0.9);
    for _ in 0..65 {
        idle.state.step(1.0 / 60.0);
    }
    assert_eq!(idle.state.rem_deep.link_beat_anim, 0.0);
    assert!(!idle.state.remote_link_animating());

    // Model Change dropdown still opens cleanly from the remote card.
    press(&mut idle, "qr-model-change");
    assert!(idle.find("model-more").is_some());

    // Active streaming animates smoothly and advances link_pulse_phase.
    let mut streaming = scene("quick-remote-streaming", (1220.0, 820.0));
    assert!(streaming.find("qr-remote-wire").is_some());
    assert!(streaming.state.remote_link_animating());
    let before = streaming.state.rem_deep.link_pulse_phase;
    assert!(streaming.state.step(0.1));
    assert_ne!(streaming.state.rem_deep.link_pulse_phase, before);

    // CUDA host renders hardware rows cleanly.
    let cuda = scene("quick-remote-cuda", (1220.0, 820.0));
    assert!(cuda.find("qr-remote-link").is_some());
    assert!(cuda.find("qr-remote-hw").is_some());

    // Reconnecting animates probes and counts down retry seconds.
    let mut reconn = scene("quick-remote-reconnecting", (1220.0, 820.0));
    assert!(reconn.find("qr-remote-link").is_some());
    assert!(reconn.find("qr-remote-wire").is_some());
    assert!(reconn.find("qr-remote-hw").is_none());
    assert!(reconn.state.remote_link_animating());
    assert!(reconn.state.step(1.1));
    assert!(reconn.state.rem_deep.retry_remaining_secs < 3.0);
}

#[test]
fn hybrid_walkthrough_sidebar_hides_mode_chips_gates_discard_behind_pause_and_folds_older_steps() {
    let mut state = default_offline_state();
    state.walkthrough_recording = true;
    state.walkthrough_ui.auto_mode = true;
    state.walkthrough_ui.elapsed_secs = 42.0;
    if let Some(wt) = state.selected_walkthrough.as_mut() {
        wt.auto_mode = true;
    }
    let ink = crate::live_ink::InkSession::demo("wt-sample-1", true, 2);
    ink.live
        .record_last_region(0, ow_walkthrough::snap::Rect::new(100, 100, 500, 320));
    state.ink_session = Some(ink);
    let mut rt = Runtime::new(
        state,
        |s, cx| {
            windows::walkthrough_column::column_card(s, &theme_for_state(s, cx.system_dark()))
                .w_full()
                .h_full()
        },
        (328.0, 648.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.1);

    // No 4-chip snap mode clutter at the bottom; Pause lives in header; Discard hidden until paused.
    assert!(rt.find("wt-col-mode-region").is_none());
    assert!(rt.find("wt-col-pause").is_some());
    assert!(rt.find("wt-col-cancel").is_none());
    assert!(rt.find("wt-col-hold-auto").is_some());
    assert!(rt.find("wt-col-finish").is_some());
    assert!(rt.find("wt-col-done-menu").is_some());
    // Latest step carries Repeat Area + Undo directly on the card.
    assert!(rt.find("wt-col-repeat-area").is_some());
    assert!(rt.find("wt-col-undo-shot").is_some());

    // Toggling Hold Auto pauses click-capture without pausing the whole walkthrough.
    press(&mut rt, "wt-col-hold-auto");
    assert!(rt.state.ink_session.as_ref().unwrap().live.auto_held());
    assert!(!rt.state.walkthrough_paused);
    press(&mut rt, "wt-col-hold-auto");
    assert!(!rt.state.ink_session.as_ref().unwrap().live.auto_held());

    // Older steps are folded (no thumbnail) while the newest step is expanded with a clickable thumbnail.
    let shots = rt
        .state
        .selected_walkthrough
        .as_ref()
        .expect("demo walkthrough")
        .shots
        .clone();
    assert!(shots.len() >= 2);
    let first_id = &shots[0].id;
    let last_id = &shots[shots.len() - 1].id;
    assert!(rt.find(&format!("wt-col-thumb-{first_id}")).is_none());
    assert!(rt.find(&format!("wt-col-thumb-{last_id}")).is_some());

    // Clicking an older folded step expands it.
    press(&mut rt, &format!("wt-col-shot-{first_id}"));
    assert!(rt.find(&format!("wt-col-thumb-{first_id}")).is_some());

    // Pausing reveals Discard safely in the Paused banner with Keep/Discard confirmation.
    press(&mut rt, "wt-col-pause");
    assert!(rt.state.walkthrough_paused);
    assert!(rt.find("wt-col-cancel").is_some());
    press(&mut rt, "wt-col-cancel");
    assert!(rt.find("wt-col-keep").is_some());
    assert!(rt.find("wt-col-discard").is_some());
    press(&mut rt, "wt-col-keep");
    assert!(!rt.state.walkthrough_ui.cancel_confirming);

    // Done split arrow opens inline delivery drawer.
    press(&mut rt, "wt-col-done-menu");
    assert!(rt.find("wt-col-done-drawer").is_some());
    assert!(rt.find("wt-col-dest-default").is_some());
}

#[test]
fn hybrid_toolbar_sub_row_adapts_contextually_and_delay_cycles_inline() {
    let mut state = default_offline_state();
    state.ink_session = Some(crate::live_ink::InkSession::demo("wt-sample-1", true, 0));
    let mut rt = Runtime::new(
        state,
        |s, cx| {
            windows::ink::bar_preview(
                s,
                &theme_for_state(s, cx.system_dark()),
                cx.window_size().into(),
            )
        },
        (1280.0, 260.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.1);
    assert!(rt.find("ink-sub-bar").is_none());
    assert!(rt.find("ink-infill").is_none());
    assert!(rt.find("ink-redact-blur").is_none());

    // Normal click on Delay cycles Instant -> 1s -> 2s -> 3s without opening popup picker.
    press(&mut rt, "ink-delay");
    assert_eq!(rt.state.walkthrough_ui.capture_delay_secs, 1);
    assert!(rt.find("ink-delay-picker").is_none());
    press(&mut rt, "ink-delay");
    assert_eq!(rt.state.walkthrough_ui.capture_delay_secs, 2);

    // Selecting Box reveals contextual sub-row with Colors + Infill (no Redact styles).
    press(&mut rt, "ink-tool-box");
    assert!(rt.find("ink-sub-bar").is_some());
    assert!(rt.find("ink-color-0").is_some());
    assert!(rt.find("ink-infill").is_some());
    assert!(rt.find("ink-redact-blur").is_none());

    // Selecting Redact swaps Colors & Infill for Blackout/Blur/Pixelate.
    press(&mut rt, "ink-tool-redact");
    assert!(rt.find("ink-sub-bar").is_some());
    assert!(rt.find("ink-redact-blur").is_some());
    assert!(rt.find("ink-color-0").is_none());
    assert!(rt.find("ink-infill").is_none());
}

#[test]
fn hybrid_snap_corner_pill_start_presets_and_ready_pinned_delivery() {
    // 1. Snap corner pill & direct Arrow markup entry
    let mut snap_state = default_offline_state();
    let mut sn = SnapSessionState::new(
        SnapDestination::Standalone,
        make_demo_screenshot(0, 1280, 800),
        false,
    );
    sn.has_selection = true;
    sn.selection = [0.14, 0.14, 0.72, 0.68];
    snap_state.snap_session = Some(sn);
    let mut snap_rt = Runtime::new(
        snap_state,
        |s, cx| {
            windows::snap::snap_surface(
                s,
                &theme_for_state(s, cx.system_dark()),
                cx.window_size().into(),
            )
        },
        (1280.0, 800.0),
        Env::new(true, 1.0),
    );
    snap_rt.frame(0.1);
    assert!(snap_rt.find("snap-corner-pill").is_some());
    assert!(snap_rt.find("snap-corner-keep").is_some());
    assert!(snap_rt.find("snap-corner-mark").is_some());
    press(&mut snap_rt, "snap-corner-mark");
    let sn = snap_rt.state.snap_session.as_ref().unwrap();
    assert!(sn.editing_markup);
    assert_eq!(sn.tool, SnapTool::Arrow);

    // 2. Start presets & collapsible Options on Walkthrough page
    let mut wt_rt = desktop((1220.0, 820.0));
    wt_rt.update(|s, _| s.apply_page_switch(Page::Walkthrough));
    wt_rt.frame(0.1);
    assert!(wt_rt.find("wt-preset-bug").is_some());
    assert!(wt_rt.find("wt-preset-howto").is_some());
    assert!(wt_rt.find("wt-preset-spoken").is_some());
    assert!(wt_rt.find("wt-copy-field").is_none());
    press(&mut wt_rt, "wt-preset-bug");
    assert_eq!(
        wt_rt.state.settings.walkthrough_default_export,
        "agent_task"
    );
    assert!(wt_rt.state.settings.walkthrough_ai_writeup);
    press(&mut wt_rt, "wt-options-toggle");
    assert!(wt_rt.find("wt-copy-field").is_some());

    // 3. Ready Card pinned 1-click Send & non-duplicated More drawer
    let mut rd_state = default_offline_state();
    rd_state.walkthrough_ready = Some(crate::app_models::WalkthroughReadyUiState::from_card(
        ow_app::controller::WalkthroughReady::preview_sample(
            "wt-sample-1".into(),
            "Configure GPU".into(),
            Some("W-007".into()),
            3,
            95,
        ),
    ));
    rd_state.wt_deep.last_sent_target = Some(crate::state_walkthrough::PinnedDeliveryTarget {
        label: "T3 · openwhisper-rs".into(),
        display_name: "T3 Code".into(),
        destination: ow_automation::actions::walkthrough::Destination {
            target: "t3".into(),
            folder: "D:/coding/openwhisper-rs".into(),
            thread_id: "thr-1".into(),
            thread_title: "Walkthrough UX".into(),
            remember: false,
        },
    });
    let mut rd_rt = Runtime::new(
        rd_state,
        |s, cx| windows::walkthrough_ready::ready_card(s, &theme_for_state(s, cx.system_dark())),
        (444.0, 420.0),
        Env::new(true, 1.0),
    );
    rd_rt.frame(0.1);
    assert!(rd_rt.find("wt-ready-send-pinned").is_some());
    press(&mut rd_rt, "wt-ready-more");
    assert!(rd_rt.find("wt-ready-more-reveal").is_some());
    assert!(rd_rt.find("wt-ready-more-pdf").is_none());
}
