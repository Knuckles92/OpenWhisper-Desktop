//! Pop-ups and a well-used profile for the headless previews (`--scene`), so screens can be
//! checked with long names and full lists. Only the preview tooling reads these.

use crate::pages::meeting_setup::open_agent_connection;
use crate::state::{AppState, LogEntryRow, Page, SettingsPage};
use crate::state_meeting::{MeetingReaderEditorState, ReaderEditorMode};
use crate::state_remote::{HostFolderEditorState, RenameModalState};
use crate::state_settings::{
    ActionEditModalState, BindingHotkeyModalState, CleanupRunnerConsent, HookEditorState,
    PendingFolderChange, ProfileTrialState,
};
use crate::state_walkthrough::{PendingLibraryAction, PromptModalMode, ZoomShotState};
use ow_ai::text::profiles::CleanupProfile;
use ow_app::controller::{
    UiAppStyleRule, UiCleanupRule, UiDictionaryEntry, UiMeetingSpeakerSegment, UiSnippetEntry,
    UiUploadJob,
};
use ow_app::controller_hooks::HookKind;
use ow_app::phase8_dtos::{InstalledAgentInfo, RecoverableMeeting, RemotePendingApproval};
use ow_core::meeting_screenshots::MeetingScreenshot;
use rune::TextEdit;

fn show_writeup(s: &mut AppState, display: crate::state_walkthrough::WriteupDisplayMode) {
    s.page = Page::Walkthrough;
    if let Some(detail) = &mut s.selected_walkthrough {
        detail.writeup_versions = ["As spoken", "Walkthrough", "Step-by-step guide"]
            .into_iter()
            .enumerate()
            .map(
                |(i, style)| ow_walkthrough::desktop::UiWalkthroughWriteupVersion {
                    version: i as u32 + 1,
                    style: style.into(),
                    created_at: detail.created_at.clone(),
                    markdown: detail.writeup_markdown.clone(),
                },
            )
            .collect();
        detail.active_writeup_version = Some(3);
        s.wt_deep.sync_from_detail(detail, true);
        s.wt_deep.set_writeup_view_mode(display);
    }
}

type Scene = (&'static str, fn(&mut AppState));

/// Set to `busy` to fill the preview profile with long names and full lists.
const DATA_VARIABLE: &str = "OPENWHISPER_PREVIEW_DATA";

const LONG: &str = "Follow up with the hardware team about the replacement microphones, confirm the shipping address for the second office, and make sure the quarterly planning notes are shared with everyone who could not join the call this morning.";

const TITLES: [&str; 6] = [
    "Replacement microphones and the second office",
    "Reply to Priya",
    "Quarterly planning notes for everyone who could not join the call this morning",
    "Bug report: the preview stays on the wrong monitor after sleep",
    "Groceries",
    "Draft introduction for the onboarding walkthrough",
];

fn settings(s: &mut AppState, page: SettingsPage) {
    s.settings_open = true;
    crate::pages::settings::open_page(s, page);
}

/// Fill the sample profile when the preview asks for one that has been used for a while.
pub(crate) fn seed_from_environment(s: &mut AppState) {
    if std::env::var(DATA_VARIABLE).is_ok_and(|v| v == "busy") {
        seed_busy(s);
    }
}

pub(crate) fn seed_busy(s: &mut AppState) {
    if let Some(sample) = s.history.first().cloned() {
        s.history = (0..60_usize)
            .map(|i| {
                let mut e = sample.clone();
                let words = if i % 3 == 0 { LONG } else { TITLES[i % 6] };
                e.id = format!("busy-{i}");
                e.reference = Some(format!("R-{}", 1240 - i));
                e.title = TITLES[i % 6].into();
                e.text = words.into();
                e.raw_text = words.to_lowercase();
                e.created_at = format!("2026-12-{:02}T{:02}:15:00Z", 30 - i / 4, 9 + i % 9);
                e.duration_ms = 4_000 + i as i64 * 7_300;
                e.word_count = words.split(' ').count() as i64;
                e.starred = i % 5 == 0;
                e.cleaned_up = i % 2 == 0;
                e.app_context = (i % 4 != 0).then(|| "Microsoft Visual Studio Code".into());
                e
            })
            .collect();
        s.retry_queue = s.history.iter().take(2).cloned().collect();
    }
    if let Some(sample) = s.meetings.first().cloned() {
        s.meetings = (0..24_usize)
            .map(|i| {
                let mut m = sample.clone();
                m.id = format!("busy-meeting-{i}");
                m.reference = Some(format!("M-{}", 240 - i));
                m.title = TITLES[i % 6].into();
                m.started_at = format!("2026-12-{:02}T10:00:00Z", 30 - i);
                m.duration_sec = 600 + i as i64 * 911;
                m.word_count = 12_450;
                m
            })
            .collect();
    }
    if let Some(meeting) = &mut s.selected_meeting {
        meeting.title = TITLES[2].into();
        meeting.notes_markdown = format!("- {LONG}\n").repeat(8);
        meeting.segments = (0..40)
            .map(|i| UiMeetingSpeakerSegment {
                id: format!("busy-seg-{i}"),
                speaker_key: Some(format!("speaker-{}", i % 3)),
                channel_label: "System".into(),
                speaker: ["You", "Maya Lin", "Bartholomew Featherstonehaugh"][i % 3].into(),
                speaker_color: ["#0a84ff", "#ff9f0a", "#30d158"][i % 3].into(),
                start_sec: i as f64 * 95.0,
                end_sec: i as f64 * 95.0 + 20.0,
                text: if i % 2 == 0 { LONG } else { "Yes, that works." }.into(),
            })
            .collect();
    }
    if let Some(sample) = s.walkthroughs.first().cloned() {
        s.walkthroughs = (0..24_usize)
            .map(|i| {
                let mut w = sample.clone();
                w.id = format!("busy-walk-{i}");
                w.reference = Some(format!("W-{}", 140 - i));
                w.title = TITLES[i % 6].into();
                w.created_at = format!("2026-12-{:02}T10:00:00Z", 30 - i);
                w.shot_count = 1 + i % 14;
                w
            })
            .collect();
    }
    if let Some(open) = &mut s.selected_walkthrough {
        open.title = TITLES[2].into();
        let shots = open.shots.clone();
        open.shots = (0..9_usize)
            .map(|i| {
                let mut shot = shots[i % shots.len()].clone();
                let key = format!("shot-{}", i + 1);
                if let Some(image) = s.media.get(&shot.id).cloned() {
                    s.media.insert(key.clone(), image);
                }
                shot.id = key;
                shot.step_number = i as u32 + 1;
                shot.title = TITLES[i % 6].into();
                shot.narration = LONG.into();
                shot
            })
            .collect();
        open.shot_count = open.shots.len();
    }
    if let Some(open) = s.selected_walkthrough.clone() {
        s.wt_deep.sync_from_detail(&open, true);
    }
    s.profiles = (0..9_usize)
        .map(|i| CleanupProfile {
            id: format!("busy-profile-{i}"),
            name: TITLES[i % 6].into(),
            instructions: LONG.into(),
            hotkey: if i % 2 == 0 {
                "Ctrl+Alt+Shift+F12".into()
            } else {
                String::new()
            },
            use_learned_rules: true,
            targets: vec!["Slack".into(), "Microsoft Teams".into(), "Outlook".into()],
            color: String::new(),
            icon: String::new(),
        })
        .collect();
    s.dictionary = (0..40_usize)
        .map(|i| UiDictionaryEntry {
            starred: i % 7 == 0,
            learned: i % 3 == 0,
            new: i % 5 == 0,
            protected: false,
            id: format!("busy-word-{i}"),
            phrase: ["rusty whisper", "cooper netties", TITLES[0]][i % 3].into(),
            replacement: ["RustyWhisper", "Kubernetes", "Llanfairpwllgwyngyll"][i % 3].into(),
            case_sensitive: false,
            notes: (i % 2 == 0).then(|| LONG.into()),
        })
        .collect();
    s.snippets = (0..14_usize)
        .map(|i| UiSnippetEntry {
            allow_clipboard: i % 2 == 0,
            formatted: i % 3 == 0,
            id: format!("busy-snippet-{i}"),
            trigger: TITLES[i % 6].into(),
            expansion: LONG.into(),
            category: String::new(),
            enabled: i % 4 != 0,
        })
        .collect();
    s.app_styles = (0..12_usize)
        .map(|i| UiAppStyleRule {
            id: format!("busy-style-{i}"),
            app_name: ["Slack", "Microsoft Outlook (new)", "Visual Studio Code"][i % 3].into(),
            category: "work".into(),
            tone: "formal".into(),
            custom_instruction: if i % 2 == 0 {
                LONG.into()
            } else {
                String::new()
            },
            enabled: i % 3 != 0,
        })
        .collect();
    s.cleanup_rules = (0..12_usize)
        .map(|i| UiCleanupRule {
            id: format!("busy-rule-{i}"),
            name: TITLES[i % 6].into(),
            instruction: LONG.into(),
            source: "learned".into(),
            enabled: i % 3 != 0,
        })
        .collect();
    s.log_lines = (0..120_usize)
        .map(|i| LogEntryRow {
            level: ["INFO", "INFO", "WARNING", "ERROR", "DEBUG"][i % 5].into(),
            line: format!(
                "2026-12-31 11:{:02}:04 {}",
                i % 60,
                if i % 4 == 0 {
                    LONG
                } else {
                    "Speech model ready"
                }
            ),
        })
        .collect();
    s.upload_jobs = ["queued", "transcribing", "completed", "failed"]
        .iter()
        .enumerate()
        .map(|(i, status)| UiUploadJob {
            id: format!("busy-upload-{i}"),
            file_name: "2026-12-30 quarterly planning call with the second office (final).m4a"
                .into(),
            file_size_bytes: 88_400_000,
            duration_sec: Some(3_712.0),
            combined: false,
            raw_transcript: None,
            source_part: None,
            cleanup_applied: false,
            status: (*status).into(),
            progress: 25 * i as u8,
            model_id: "parakeet-tdt-0.6b-v3".into(),
            transcript: (*status == "completed").then(|| LONG.into()),
            error: (*status == "failed")
                .then(|| "The file ended early. Check that it plays, then try again.".into()),
            created_at: "2026-12-30T10:00:00Z".into(),
        })
        .collect();
    s.installed_agents = [
        ("claude", "Claude Code"),
        ("codex", "Codex"),
        ("gemini", "Gemini CLI"),
    ]
    .map(|(id, name)| InstalledAgentInfo {
        id: id.into(),
        name: name.into(),
        available: true,
        signed_in: Some(id != "codex"),
        version: Some("2.4.118".into()),
        models: vec!["default".into()],
    })
    .into();
    let headset = s.devices[1].clone();
    s.devices.extend((0..3).map(|i| {
        let mut device = headset.clone();
        device.id = format!("busy-mic-{i}");
        device.name = format!(
            "Microphone Array ({i}- Intel® Smart Sound Technology for Digital Microphones)"
        );
        device
    }));
}

/// One scene for each pop-up that a page opens, and for the states a page only reaches by use.
pub(crate) const SCENES: &[Scene] = &[
    ("pop-walkthrough-library", |s| {
        s.page = Page::Walkthrough;
        s.wt_deep.library_open = true;
        s.wt_deep.library_selected_id = s.walkthroughs.first().map(|w| w.id.clone());
    }),
    ("pop-walkthrough-delete", |s| {
        s.page = Page::Walkthrough;
        s.wt_deep.delete_confirm_id = s.walkthroughs.first().map(|w| w.id.clone());
    }),
    ("pop-walkthrough-unsaved", |s| {
        s.page = Page::Walkthrough;
        s.wt_deep.pending_library_action = Some(PendingLibraryAction::Close);
    }),
    ("pop-walkthrough-retention", |s| {
        s.page = Page::Walkthrough;
        s.wt_deep.pending_library_action = Some(PendingLibraryAction::Retention {
            days: 30,
            label: "30 days".into(),
        });
    }),
    ("pop-walkthrough-prompt", |s| {
        s.page = Page::Walkthrough;
        s.wt_deep
            .open_prompt_modal(PromptModalMode::Edit, LONG, None);
    }),
    ("pop-walkthrough-prompt-new", |s| {
        s.page = Page::Walkthrough;
        s.wt_deep.open_prompt_modal(PromptModalMode::New, "", None);
    }),
    ("pop-walkthrough-redo", |s| {
        s.page = Page::Walkthrough;
        s.wt_deep
            .open_prompt_modal(PromptModalMode::Redo, LONG, Some("wt-sample-1".into()));
    }),
    ("pop-walkthrough-zoom", |s| {
        s.page = Page::Walkthrough;
        s.wt_deep.zoom_shot = Some(ZoomShotState {
            walkthrough_id: "wt-sample-1".into(),
            version: 1,
            shot_id: "shot-1".into(),
            title: "Open Audio & Speech settings".into(),
            media_key: "shot-1".into(),
            loading: false,
            error: None,
        });
    }),
    ("walkthrough-spoken", |s| {
        s.page = Page::Walkthrough;
        s.wt_deep.review_mode = crate::state_walkthrough::ReviewViewMode::Spoken;
    }),
    ("walkthrough-writeup", |s| {
        show_writeup(s, crate::state_walkthrough::WriteupDisplayMode::Preview);
    }),
    ("walkthrough-writeup-raw", |s| {
        show_writeup(s, crate::state_walkthrough::WriteupDisplayMode::Raw);
    }),
    ("pop-meeting-setup", |s| {
        s.page = Page::Meeting;
        s.mtg_deep.setup.open = true;
    }),
    ("pop-meeting-agent", |s| {
        s.page = Page::Meeting;
        open_agent_connection(s);
    }),
    ("pop-meeting-delete", |s| {
        s.page = Page::Meeting;
        s.mtg_deep.delete_confirm_id = Some("meeting-sample-1".into());
    }),
    ("pop-meeting-recovery", |s| {
        s.page = Page::Meeting;
        s.mtg_deep.recovery.modal_open = true;
        s.mtg_deep.recovery.meetings = (0..3)
            .map(|i| RecoverableMeeting {
                id: format!("recover-{i}"),
                title: TITLES[i].into(),
                started_at: "2026-12-29T11:00:00Z".into(),
                spool_path: "C:\\Users\\Sample\\AppData\\Local\\OpenWhisper\\meetings\\spool"
                    .into(),
                audio_bytes: 48_000_000,
                unavailable: i == 2,
            })
            .collect();
    }),
    ("pop-meeting-edit", |s| {
        s.page = Page::Meeting;
        if let Some(open) = &s.selected_meeting {
            s.mtg_deep.reader_editor =
                Some(MeetingReaderEditorState::open(open, ReaderEditorMode::Edit));
        }
    }),
    ("pop-meeting-agent-notes", |s| {
        s.page = Page::Meeting;
        if let Some(open) = &s.selected_meeting {
            s.mtg_deep.reader_editor = Some(MeetingReaderEditorState::open(
                open,
                ReaderEditorMode::Agent,
            ));
        }
    }),
    ("pop-meeting-gallery", |s| {
        s.page = Page::Meeting;
        let shots = &mut s.mtg_deep.screenshots;
        shots.for_meeting_id = Some("meeting-sample-1".into());
        shots.gallery_open = true;
        shots.shots = (0..9)
            .map(|i| MeetingScreenshot {
                id: format!("shot-{i}"),
                seconds: 18 + i * 431,
            })
            .collect();
        for i in 0..9 {
            s.media.insert(
                crate::bridge_meeting::meeting_shot_media_key(
                    "meeting-sample-1",
                    &format!("shot-{i}"),
                ),
                crate::media::make_demo_screenshot(i % 3, 1280, 800),
            );
        }
    }),
    ("pop-meeting-export", |s| {
        s.page = Page::Meeting;
        s.mtg_deep.archive_export.open = true;
    }),
    ("meeting-live-notes", |s| {
        s.page = Page::Meeting;
        s.meeting_recording = true;
        s.meeting_elapsed_secs = 4_754;
        s.active_meeting_id = s.selected_meeting.as_ref().map(|m| m.id.clone());
        s.mtg_deep.live_workspace_tab = 1;
    }),
    ("meeting-live-ask", |s| {
        s.page = Page::Meeting;
        s.meeting_recording = true;
        s.meeting_elapsed_secs = 4_754;
        s.active_meeting_id = s.selected_meeting.as_ref().map(|m| m.id.clone());
        s.mtg_deep.live_workspace_tab = 2;
    }),
    ("pop-action-gallery", |s| {
        settings(s, SettingsPage::Actions);
        s.set_deep.action_gallery_open = true;
    }),
    ("pop-action-delete", |s| {
        settings(s, SettingsPage::Actions);
        s.set_deep.action_delete_confirm = Some(("a".into(), TITLES[2].into()));
    }),
    ("pop-action-editor", |s| {
        settings(s, SettingsPage::Actions);
        let action = ow_automation::actions::Action {
            id: String::new(),
            name: TITLES[2].into(),
            kind: ow_automation::actions::ActionKind::RunProgram,
            params: std::collections::BTreeMap::from([(
                "args".to_owned(),
                serde_json::json!(["--one", "--two", "--three", "--four", "--five", "--six"]),
            )]),
            hotkey: String::new(),
            shaping: ow_automation::actions::ActionShaping::Cleanup,
            spoken_names: Vec::new(),
            description: LONG.into(),
            enabled: true,
        };
        s.set_deep.action_draft = Some(ActionEditModalState::from_action(action, None));
    }),
    ("pop-hook-webhook", |s| {
        settings(s, SettingsPage::Hooks);
        s.set_deep.hook_editor = Some(HookEditorState::new_blank(HookKind::Webhook));
    }),
    ("pop-hook-program", |s| {
        settings(s, SettingsPage::Hooks);
        s.set_deep.hook_editor = Some(HookEditorState::new_blank(HookKind::Program));
    }),
    ("pop-hook-filter", |s| {
        settings(s, SettingsPage::Hooks);
        s.set_deep.hook_editor = Some(HookEditorState::new_blank(HookKind::Filter));
    }),
    ("pop-plugin-trust", |s| {
        settings(s, SettingsPage::Plugins);
        s.set_deep.plugin_trust_confirm =
            Some(("p".into(), "9f4a7c12e803".repeat(5), TITLES[0].into()));
    }),
    ("pop-plugin-remove", |s| {
        settings(s, SettingsPage::Plugins);
        s.set_deep.plugin_remove_confirm =
            Some(("p".into(), "9f4a7c12e803".into(), TITLES[0].into()));
    }),
    ("pop-mcp-start", |s| {
        settings(s, SettingsPage::Mcp);
        s.set_deep.mcp_confirm_start_open = true;
    }),
    ("pop-cleanup-consent", |s| {
        settings(s, SettingsPage::Cleanup);
        s.set_deep.cleanup_runner_consent = Some(CleanupRunnerConsent {
            destination_label: "OpenRouter (openrouter.ai)".into(),
            provider: "openrouter".into(),
            model: "openrouter/free".into(),
            agent_id: None,
        });
    }),
    ("pop-profile-try", |s| {
        settings(s, SettingsPage::Profiles);
        if let Some(profile) = s.profiles.first().cloned() {
            let mut trial = ProfileTrialState::new(profile);
            trial.output = Some(LONG.into());
            s.set_deep.profile_trial = Some(trial);
        }
    }),
    ("pop-binding-hotkey", |s| {
        settings(s, SettingsPage::Commands);
        s.set_deep.binding_hotkey_modal = Some(BindingHotkeyModalState {
            kind: ow_platform::hotkeys::ConflictKind::Transform,
            id: "polish".into(),
            label: "Polish".into(),
            input: TextEdit::new("Ctrl+Shift+P"),
            error: Some("That shortcut is already used by Record hotkey.".into()),
            saving: false,
        });
    }),
    ("pop-folder-move", |s| {
        settings(s, SettingsPage::Folders);
        s.set_deep.pending_folder_change = Some(PendingFolderChange {
            kind: "recordings".into(),
            label: "Recordings".into(),
            path: "D:\\Archive\\Shared drive\\RustyWhisper\\Recordings from the second office"
                .into(),
        });
    }),
    ("pop-backup-restore", |s| {
        settings(s, SettingsPage::Backup);
        s.set_deep.restore_confirm_open = true;
    }),
    ("pop-settings-reset", |s| {
        settings(s, SettingsPage::General);
        s.set_deep.reset_settings_confirm_open = true;
    }),
    ("pop-pair", |s| s.remote_extra.pair_modal_open = true),
    ("pop-pair-host", |s| {
        s.remote_extra.pair_modal_open = true;
        s.rem_deep.pair_modal_tab = crate::state_remote::PairModalTab::Host;
    }),
    ("pop-pair-approve", |s| {
        s.rem_deep.live_pending_approval = Some(RemotePendingApproval {
            request_id: "r".into(),
            client_name: "Travel ThinkPad".into(),
            client_address: "100.64.0.31".into(),
            sas_code: "482-917".into(),
            expires_at: "2026-12-31T20:00:00Z".into(),
        });
    }),
    ("pop-host-rename", |s| {
        s.rem_deep.rename_input = TextEdit::new("Front-desk PC");
        s.rem_deep.rename_modal = Some(RenameModalState {
            client_id: Some("desk".into()),
            original_name: "Front-desk PC".into(),
            busy: false,
            error: None,
        });
    }),
    ("pop-host-folder", |s| {
        s.rem_deep.folder_editor = Some(HostFolderEditorState {
            device_id: Some("desk".into()),
            computer_name: "Front-desk PC".into(),
            reset: false,
            affected_records: 214,
            affected_bytes: 734_000_000,
            busy: false,
            error: None,
        });
    }),
    ("pop-host-recover", |s| s.rem_deep.recover_modal.open = true),
    ("pop-host-models", |s| s.rem_deep.host_models_open = true),
    ("pop-host-mcp", |s| {
        s.rem_deep.mcp_grant_modal_peer = Some("desk".into());
    }),
    ("quick-remote", |s| {
        s.page = Page::QuickRecord;
        s.settings.selected_backend = "remote".into();
        s.settings.remote_paired_host = Some("jed".into());
        s.settings.remote_connected = true;
        s.runtime_status.backend = "remote".into();
        s.runtime_status.ready = true;
        s.runtime_status.device_active = "vulkan".into();
        s.runtime_status.loaded_model_name = Some("Cohere Transcribe 2 Nano".into());
        if let Some(mut r) = s.remote_status.clone() {
            r.paired_host_name = Some("jed".into());
            r.connected = true;
            r.via_tailscale = true;
            r.link_engine = "Cohere Transcribe 2 Nano".into();
            r.link_device = "vulkan".into();
            r.link_compute_type.clear();
            r.link_gpu_name.clear();
            r.link_gpu_memory_mib = 0;
            r.link_latency_ms = Some(2);
            r.reconnecting = false;
            r.retry_after_ms = None;
            s.set_remote_status(r);
        }
    }),
    ("quick-remote-streaming", |s| {
        s.page = Page::QuickRecord;
        s.settings.selected_backend = "remote".into();
        s.settings.remote_paired_host = Some("jed".into());
        s.settings.remote_connected = true;
        s.runtime_status.backend = "remote".into();
        s.runtime_status.ready = true;
        s.runtime_status.device_active = "vulkan".into();
        s.runtime_status.loaded_model_name = Some("Cohere Transcribe 2 Nano".into());
        if let Some(mut r) = s.remote_status.clone() {
            r.paired_host_name = Some("jed".into());
            r.connected = true;
            r.via_tailscale = true;
            r.link_engine = "Cohere Transcribe 2 Nano".into();
            r.link_device = "vulkan".into();
            r.link_compute_type.clear();
            r.link_gpu_name.clear();
            r.link_gpu_memory_mib = 0;
            r.link_latency_ms = Some(2);
            r.link_activity.busy = true;
            r.link_activity.replies = 3;
            r.reconnecting = false;
            r.retry_after_ms = None;
            s.set_remote_status(r);
        }
        s.rem_deep.link_pulse_phase = 0.36;
        s.rem_deep.link_reply_anim = 0.52;
    }),
    ("quick-remote-cuda", |s| {
        s.page = Page::QuickRecord;
        s.settings.selected_backend = "remote".into();
        s.settings.remote_paired_host = Some("jed".into());
        s.settings.remote_connected = true;
        s.runtime_status.backend = "remote".into();
        s.runtime_status.ready = true;
        s.runtime_status.device_active = "cuda".into();
        s.runtime_status.loaded_model_name = Some("Cohere Transcribe 2 Nano".into());
        if let Some(mut r) = s.remote_status.clone() {
            r.paired_host_name = Some("jed".into());
            r.connected = true;
            r.via_tailscale = false;
            r.link_engine = "Cohere Transcribe 2 Nano".into();
            r.link_device = "cuda".into();
            r.link_compute_type = "float16".into();
            r.link_gpu_name = "NVIDIA GeForce RTX 4090".into();
            r.link_gpu_memory_mib = 24576;
            r.link_latency_ms = Some(0);
            r.reconnecting = false;
            r.retry_after_ms = None;
            s.set_remote_status(r);
        }
    }),
    ("quick-remote-reconnecting", |s| {
        s.page = Page::QuickRecord;
        s.settings.selected_backend = "remote".into();
        s.settings.remote_paired_host = Some("jed".into());
        s.settings.remote_connected = false;
        s.runtime_status.backend = "remote".into();
        s.runtime_status.ready = false;
        s.runtime_status.message.clear();
        s.runtime_status.loaded_model_name = Some("Cohere Transcribe 2 Nano".into());
        if let Some(mut r) = s.remote_status.clone() {
            r.paired_host_name = Some("jed".into());
            r.connected = false;
            r.via_tailscale = true;
            r.link_engine = "Cohere Transcribe 2 Nano".into();
            r.reconnecting = true;
            r.retry_after_ms = Some(4000);
            s.set_remote_status(r);
        }
        s.rem_deep.link_pulse_phase = 0.18;
    }),
    ("walkthrough-desktop-auto", |s| {
        s.page = Page::Walkthrough;
        s.walkthrough_recording = true;
        s.walkthrough_ui.auto_mode = true;
        s.walkthrough_ui.elapsed_secs = 42.0;
        s.walkthrough_ui.writing_label = Some("Streaming live narration…".into());
        s.settings.walkthrough_default_export = "pdf".into();
        if let Some(wt) = s.selected_walkthrough.as_mut() {
            wt.auto_mode = true;
        }
        s.wt_deep.last_sent_target = Some(crate::state_walkthrough::PinnedDeliveryTarget {
            label: "T3 · Walkthrough UX".into(),
            display_name: "T3 Code".into(),
            destination: ow_automation::actions::walkthrough::Destination {
                target: "t3".into(),
                folder: "D:/coding/openwhisper-rs".into(),
                thread_id: "thr-walkthrough-ux".into(),
                thread_title: "Walkthrough UX".into(),
                remember: false,
            },
        });
        let ink = crate::live_ink::InkSession::demo("wt-sample-1", true, 0);
        ink.live
            .record_last_region(0, ow_walkthrough::snap::Rect::new(120, 96, 860, 560));
        s.ink_session = Some(ink);
        s.headless_surface_preview = Some("walkthrough-desktop");
        for _ in 0..40 {
            s.step(1.0 / 60.0);
        }
    }),
    ("walkthrough-desktop-manual", |s| {
        s.page = Page::Walkthrough;
        s.walkthrough_recording = true;
        s.walkthrough_ui.auto_mode = false;
        s.walkthrough_ui.elapsed_secs = 28.0;
        s.settings.walkthrough_default_export = "pdf".into();
        if let Some(wt) = s.selected_walkthrough.as_mut() {
            wt.auto_mode = false;
        }
        let ink = crate::live_ink::InkSession::demo("wt-sample-1", false, 0);
        ink.live
            .record_last_region(0, ow_walkthrough::snap::Rect::new(120, 96, 860, 560));
        s.ink_session = Some(ink);
        s.headless_surface_preview = Some("walkthrough-desktop");
        for _ in 0..40 {
            s.step(1.0 / 60.0);
        }
    }),
    ("walkthrough-ready-pinned", |s| {
        s.page = Page::Walkthrough;
        s.wt_deep.done_destination = Some(crate::state_walkthrough::PinnedDeliveryTarget {
            label: "T3 · Walkthrough UX".into(),
            display_name: "T3 Code".into(),
            destination: ow_automation::actions::walkthrough::Destination {
                target: "t3".into(),
                folder: "D:/coding/openwhisper-rs".into(),
                thread_id: "thr-walkthrough-ux".into(),
                thread_title: "Walkthrough UX".into(),
                remember: false,
            },
        });
        s.wt_deep.ready_receipt_label = None;
        s.walkthrough_ready = Some(crate::app_models::WalkthroughReadyUiState::from_card(
            ow_app::controller::WalkthroughReady::preview_sample(
                "wt-sample-1".into(),
                "Configure Parakeet GPU Acceleration".into(),
                Some("W-007".into()),
                3,
                95,
            ),
        ));
        s.headless_surface_preview = Some("walkthrough-ready");
    }),
];
