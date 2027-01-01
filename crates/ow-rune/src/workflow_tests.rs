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
    rt.update(|s, tx| apply_backend_event(s, name, &value, tx));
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
    assert_eq!(rt.state.last_applied_window_mode, None);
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
