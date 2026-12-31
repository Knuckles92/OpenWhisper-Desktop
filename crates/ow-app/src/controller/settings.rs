//! Reading, changing and publishing settings.

use super::*;

pub(crate) fn meeting_mode_notice(s: &AppSettings) -> Option<ow_core::settings::MeetingModeNotice> {
    #[cfg(target_os = "macos")]
    let major = {
        use ow_audio::backend::{DefaultMacOsLoopbackProbe, MacOsLoopbackProbe};
        static VERSION: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
        *VERSION.get_or_init(|| DefaultMacOsLoopbackProbe.macos_major_version())
    };
    #[cfg(not(target_os = "macos"))]
    let major = None;
    s.meeting_mode_notice(std::env::consts::OS, std::env::consts::ARCH, major)
}

pub(super) fn core_settings_to_ui(s: &AppSettings, languages: DictationLanguages) -> UiAppSettings {
    let retention_mode = match s.audio.recording_retention_mode {
        RecordingRetentionMode::KeepAll => "unlimited",
        RecordingRetentionMode::Custom => "count",
        RecordingRetentionMode::SizeLimit => "size",
    }
    .to_owned();

    let (audio_input_device_id, audio_input_priority) = input_preferences(s).selection();

    let selected_backend = map_core_backend_to_ui(&s.speech.selected_model).to_owned();
    let (endpoint, api_model) =
        ow_core::speech_endpoints::current(&s.speech, &chrono::Utc::now().date_naive().to_string());
    let selected_model_id = match selected_backend.as_str() {
        "openai_api" => api_model,
        "remote" => "remote".to_owned(),
        _ => catalog::selected_model_for_backend(s, &s.speech.selected_model)
            .unwrap_or_else(|_| "parakeet-v3".to_owned()),
    };
    let compute_device = catalog::selected_device_for_backend(s, &s.speech.selected_model);

    let hf_access_policy = match s.speech.hf_access_policy {
        HfAccessPolicy::Ask => "ask",
        HfAccessPolicy::Always => "always",
        HfAccessPolicy::Never => "offline",
    }
    .to_owned();

    let hotkeys = s.resolved_hotkeys(ow_core::TargetOs::current());
    let shortcut = |id: &str| hotkeys.get(id).cloned().unwrap_or_default();
    let record_toggle_hotkey = shortcut("record_toggle");
    let command_mode_hotkey = shortcut("command_mode");
    let meeting_toggle_hotkey = shortcut("meeting_toggle");
    let walkthrough_hotkey = shortcut("walkthrough");
    // Early Rust builds used walkthrough_capture only to take a screenshot.
    // Never turn that saved shortcut into a microphone toggle.
    let screenshot_hotkey = s
        .hotkeys
        .hotkeys
        .as_ref()
        .and_then(|keys| {
            keys.get("screenshot")
                .or_else(|| keys.get("walkthrough_capture"))
        })
        .cloned()
        .unwrap_or_else(|| shortcut("screenshot"));

    let record_mode = match s.audio.recording_trigger_mode {
        RecordingTriggerMode::Toggle => "toggle",
        RecordingTriggerMode::PushHold => "hold",
    }
    .to_owned();

    let theme_mode = match ow_platform::desktop_theme::effective(&s.appearance) {
        UiTheme::Light => "light",
        UiTheme::System => "system",
        UiTheme::Dark => "dark",
        UiTheme::Omarchy => "omarchy",
    }
    .to_owned();

    let accent_color = s
        .extra
        .get("ui_accent_color")
        .and_then(Value::as_str)
        .unwrap_or("blue")
        .to_owned();

    let overlay_visible_look = visible_overlay_look(s).to_owned();
    let overlay_look = overlay_look(s).to_owned();

    let overlay_label_parts = Some(UiOverlayLabelParts {
        dot: s.appearance.recording_overlay_dot,
        status: s.appearance.recording_overlay_text,
        timer: s.appearance.recording_overlay_clock,
    });

    let preview_layout = match s.appearance.streaming_overlay_layout {
        StreamingOverlayLayout::Footer => "bottom_bar".to_owned(),
        StreamingOverlayLayout::Header => "floating_card".to_owned(),
    };

    let cleanup_preset = cleanup_level_str(s.ai.transcript_cleanup_level).to_owned();
    let cleanup_custom_prompt = ai_prompts::custom_prompt(s);
    let cleanup_level = if cleanup_custom_prompt.is_empty() {
        cleanup_preset.clone()
    } else {
        "custom".to_owned()
    };

    let meeting_dashboard_bind = match s.meetings.meeting_server_bind {
        MeetingServerBind::Localhost => "localhost",
        MeetingServerBind::Lan => "lan",
    }
    .to_owned();

    let walkthrough_default_export =
        walkthrough_format_to_ui(s.walkthroughs.walkthrough_copy_format).to_owned();

    let remote_paired_host = s
        .remote
        .remote_engine_client
        .as_ref()
        .and_then(ow_remote::pairing::saved_host_name);
    let remote_host_address = s
        .remote
        .remote_engine_client
        .as_ref()
        .and_then(ow_remote::pairing::saved_address)
        .unwrap_or_default();

    UiAppSettings {
        auto_paste: s.paste.auto_paste,
        copy_to_clipboard: s.paste.copy_clipboard,
        restore_clipboard: s.paste.restore_clipboard,
        minimize_to_tray: s.general.minimize_tray,
        launch_at_login: s
            .extra
            .get("launch_at_login")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        retention_mode,
        retention_max_count: s.audio.max_saved_recordings,
        retention_max_mb: s.audio.max_saved_recordings_mb,

        audio_input_device_id,
        audio_input_priority,
        echo_cancellation: s.audio.audio_echo_cancellation,
        noise_suppression: s
            .extra
            .get("noise_suppression")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        vad_enabled: s
            .extra
            .get("vad_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true),

        selected_backend,
        selected_model_id,
        speech_destination: ow_core::speech_endpoints::audio_destination_sentence(&endpoint),
        speech_service_name: ow_core::speech_endpoints::destination(&endpoint),
        speech_service_local: endpoint.is_local(),
        speech_endpoint_id: endpoint.id,
        compute_device,
        language: languages.current().to_owned(),
        engine_language: languages.engine,
        language_options: languages.accepted,
        dictation_languages: languages.chosen,
        active_language: languages.active.unwrap_or_default(),
        streaming_enabled: s.audio.streaming_enabled,
        hf_access_policy,

        record_toggle_hotkey,
        global_hotkeys_enabled: s
            .extra
            .get("hotkeys_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        hands_free_latch: s.audio.recording_hands_free_latch,
        cancel_hotkey: shortcut("cancel"),
        toggle_hotkey: shortcut("enable_disable"),
        minimize_tray_hotkey: shortcut("minimize_tray"),
        scratchpad_hotkey: shortcut("scratchpad_toggle"),
        route_by_voice_hotkey: shortcut("route_record"),
        paste_original_hotkey: shortcut("paste_last_original"),
        switch_language_hotkey: shortcut("cycle_language"),
        screenshot_hotkey,
        record_mode,
        meeting_toggle_hotkey,
        walkthrough_hotkey,
        paste_walkthrough_hotkey: shortcut("paste_walkthrough"),
        command_mode_hotkey,

        theme_mode,
        accent_color,
        accent_pinned: s.extra.get("ui_accent_color").is_some_and(Value::is_string),
        font_scale: s.appearance.ui_font_scale,
        last_tab_index: s.saved_tab(),
        desktop_mode: s.general.desktop_mode(),
        host_view: s.host_view(),
        scratchpad_always_on_top: s.general.scratchpad_always_on_top,
        guided_setup_state: s.general.setup_state(),
        whats_new_seen: s.general.whats_new_seen.clone(),
        macos_accessibility_intro_seen: s.paste.macos_accessibility_intro_seen,
        macos_accessibility_granted: s.paste.macos_accessibility_granted,
        macos_signing_notice_seen: s.paste.macos_signing_notice_seen,
        update_restart_prompt_enabled: s.updates.update_restart_prompt_enabled,
        walkthrough_intro_seen: s.walkthroughs.walkthrough_intro_seen,
        walkthrough_closed: s.walkthroughs.walkthrough_closed.clone(),
        meeting_mode_notice: meeting_mode_notice(s),
        overlay_look,
        overlay_visible_look,
        overlay_show_labels: s.appearance.recording_overlay_text
            || s.appearance.recording_overlay_dot
            || s.appearance.recording_overlay_clock,
        overlay_label_parts,
        preview_layout,
        preview_font_size_pt: s.appearance.streaming_overlay_font_size,

        cleanup_enabled: s.ai.transcript_cleanup_enabled,
        cleanup_level,
        cleanup_preset,
        cleanup_provider: s.ai.transcript_cleanup_provider.clone(),
        cleanup_model: s.ai.transcript_cleanup_model.clone(),
        cleanup_model_sort: s.ai.transcript_cleanup_model_sort.clone(),
        cleanup_agent_offer_pending: s.cleanup_agent_offer_pending(),
        cleanup_endpoint_provider: s.ai.cleanup_endpoint_provider.clone(),
        cleanup_installed_agent_id: s
            .extra
            .get("cleanup_installed_agent_id")
            .and_then(Value::as_str)
            .map(str::to_owned),
        cleanup_model_memory: s
            .ai
            .cleanup_model_memory
            .iter()
            .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
            .collect(),
        cleanup_custom_prompt,

        meeting_setup_complete: s.meetings.meeting_setup_complete,
        meeting_mode_intro_seen: s.meetings.meeting_mode_intro_seen,
        meeting_separate_engine: s.meetings.meeting_speech_separate,
        meeting_resolved_model: catalog::resolve_meeting_speech(s).model_key,
        meeting_auto_notes: s.meetings.meeting_end_report,
        meeting_insights_enabled: s.privacy.meeting_cloud_last_enabled,
        meeting_past_recall_enabled: s.meetings.meeting_past_recall_enabled,
        meeting_dashboard_bind,
        meeting_dashboard_port: s.meetings.meeting_server_port,
        meeting_builtin_available: s.meetings.builtin_note_taker().is_some(),
        meeting_llm_provider: s.meetings.meeting_llm_provider.clone(),
        meeting_llm_model: s.meetings.meeting_llm_model.clone(),
        meeting_model_memory: s
            .meetings
            .meeting_model_memory
            .iter()
            .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
            .collect(),

        walkthrough_default_export,
        walkthrough_ai_writeup: s.walkthroughs.walkthrough_write_up,

        mcp_session_active: s.automation.mcp_enabled,
        mcp_port: s.automation.mcp_port,
        mcp_allow_write_tools: s.automation.mcp_settings_access,

        remote_paired_host,
        remote_host_address,
        remote_connected: false,

        check_for_updates: s.updates.update_check_enabled,
        notify_updates: s.updates.update_notify_enabled,
        beta_channel: s.updates.update_beta_track_enabled,
        developer_mode: s.general.developer_mode,
    }
}

fn visible_overlay_look(s: &AppSettings) -> &str {
    // The Python-compatible fields remain authoritative after profile import.
    s.extra
        .get("ui_overlay_look")
        .and_then(Value::as_str)
        .filter(|v| {
            !v.is_empty()
                && *v != "hidden"
                && parse_recording_overlay_look(v) == s.appearance.recording_overlay_look
        })
        .unwrap_or_else(|| recording_overlay_look_to_ui(s.appearance.recording_overlay_look))
}

/// Progress callbacks outlive the settings snapshot taken at the start of a job.
pub(super) fn show_transcription_progress(settings: &RwLock<AppSettings>) -> bool {
    settings
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .appearance
        .show_transcription_progress
}

pub(super) fn overlay_look(s: &AppSettings) -> &str {
    if s.extra
        .get("ui_overlay_hidden")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        "hidden"
    } else {
        visible_overlay_look(s)
    }
}

fn recording_overlay_look_to_ui(look: RecordingOverlayLook) -> &'static str {
    match look {
        RecordingOverlayLook::Ribbon => "ribbon",
        RecordingOverlayLook::Bars => "bars",
        RecordingOverlayLook::Wave => "wave",
        RecordingOverlayLook::Aurora => "aurora",
        RecordingOverlayLook::Pulse => "pulse",
        RecordingOverlayLook::Dots => "dots",
        RecordingOverlayLook::Baitball => "bait_ball",
        RecordingOverlayLook::Fish => "real_fish",
        RecordingOverlayLook::Glow => "glow",
        RecordingOverlayLook::Fizz => "fizz",
        RecordingOverlayLook::Legacy => "classic",
    }
}

pub fn parse_recording_overlay_look(raw: &str) -> RecordingOverlayLook {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ribbon" | "live" | "waveform" => RecordingOverlayLook::Ribbon,
        "wave" | "mirror_wave" | "waveform_line" | "ocean_wave" => RecordingOverlayLook::Wave,
        "aurora" | "arc" | "tidal" => RecordingOverlayLook::Aurora,
        "pulse" | "orb" | "rings" | "pill" | "circle" => RecordingOverlayLook::Pulse,
        "dots" | "minimal" | "dot_matrix" => RecordingOverlayLook::Dots,
        "baitball" | "bait_ball" | "bubbles" | "ocean" => RecordingOverlayLook::Baitball,
        "fish" | "real_fish" => RecordingOverlayLook::Fish,
        "glow" | "deep_sea_glow" | "jellyfish" => RecordingOverlayLook::Glow,
        "fizz" | "kelp" => RecordingOverlayLook::Fizz,
        "classic" | "legacy" => RecordingOverlayLook::Legacy,
        _ => RecordingOverlayLook::Bars,
    }
}

fn apply_ui_patch(s: &mut AppSettings, p: UiAppSettingsPatch) {
    if let Some(v) = p.auto_paste {
        s.paste.auto_paste = v;
    }
    if let Some(v) = p.copy_to_clipboard {
        s.paste.copy_clipboard = v;
    }
    if let Some(v) = p.restore_clipboard {
        s.paste.restore_clipboard = v;
    }
    if let Some(v) = p.minimize_to_tray {
        s.general.minimize_tray = v;
    }
    if let Some(v) = p.launch_at_login {
        s.extra.insert("launch_at_login".to_owned(), json!(v));
    }
    if let Some(v) = p.retention_mode {
        s.audio.recording_retention_mode = match v.as_str() {
            "unlimited" => RecordingRetentionMode::KeepAll,
            "size" => RecordingRetentionMode::SizeLimit,
            _ => RecordingRetentionMode::Custom,
        };
    }
    if let Some(v) = p.retention_max_count {
        s.audio.max_saved_recordings = v;
    }
    if let Some(v) = p.retention_max_mb {
        s.audio.max_saved_recordings_mb = v;
    }
    if p.audio_input_device_id.is_some() || p.audio_input_priority.is_some() {
        let mut preferences = input_preferences(s);
        preferences.update(p.audio_input_device_id, p.audio_input_priority);
        s.audio.audio_input_device = None;
        s.audio.audio_input_priority = preferences.saved();
    }
    if let Some(v) = p.echo_cancellation {
        s.audio.audio_echo_cancellation = v;
    }
    if let Some(v) = p.noise_suppression {
        s.extra.insert("noise_suppression".to_owned(), json!(v));
    }
    if let Some(v) = p.vad_enabled {
        s.extra.insert("vad_enabled".to_owned(), json!(v));
    }
    if let Some(v) = p.selected_backend {
        s.select_dictation_backend(if v == "openai_api" { "api" } else { &v });
    }
    if let Some(v) = p.selected_model_id {
        let backend = s.speech.selected_model.clone();
        let key = runtime_discovery::normalize_component_id(&v);
        if catalog::is_local_backend(&backend)
            && let Some(model) = ow_core::custom_speech::descriptor(s, key)
        {
            s.speech.selected_model = model.backend.to_owned();
        }
        s.speech
            .local_asr_models
            .insert(s.speech.selected_model.clone(), key.to_owned());
    }
    if let Some(v) = p.compute_device {
        let backend = s.speech.selected_model.clone();
        s.speech.local_asr_devices.insert(backend, v);
    }
    if let Some(v) = p.language {
        s.speech.dictation_active_language.clear();
        s.speech.local_asr_language = v;
    }
    if let Some(v) = p.streaming_enabled {
        s.audio.streaming_enabled = v;
    }
    if let Some(v) = p.hf_access_policy {
        s.speech.hf_access_policy = match v.as_str() {
            "always" => HfAccessPolicy::Always,
            "offline" | "never" => HfAccessPolicy::Never,
            _ => HfAccessPolicy::Ask,
        };
    }
    if let Some(enabled) = p.global_hotkeys_enabled {
        s.extra
            .insert("hotkeys_enabled".into(), Value::Bool(enabled));
    }
    if let Some(latch) = p.hands_free_latch {
        s.audio.recording_hands_free_latch = latch;
    }
    if p.screenshot_hotkey.is_some()
        && let Some(saved) = &mut s.hotkeys.hotkeys
    {
        saved.remove("walkthrough_capture");
    }
    for (action, key) in [
        ("record_toggle", p.record_toggle_hotkey),
        ("command_mode", p.command_mode_hotkey),
        ("meeting_toggle", p.meeting_toggle_hotkey),
        ("walkthrough", p.walkthrough_hotkey),
        ("paste_walkthrough", p.paste_walkthrough_hotkey),
        ("cancel", p.cancel_hotkey),
        ("enable_disable", p.toggle_hotkey),
        ("minimize_tray", p.minimize_tray_hotkey),
        ("scratchpad_toggle", p.scratchpad_hotkey),
        ("route_record", p.route_by_voice_hotkey),
        ("paste_last_original", p.paste_original_hotkey),
        ("cycle_language", p.switch_language_hotkey),
        ("screenshot", p.screenshot_hotkey),
    ] {
        if let Some(value) = key {
            s.hotkeys
                .hotkeys
                .get_or_insert_with(Default::default)
                .insert(action.into(), value);
        }
    }
    if let Some(v) = p.record_mode {
        s.audio.recording_trigger_mode = match v.as_str() {
            "hold" | "push_hold" => RecordingTriggerMode::PushHold,
            _ => RecordingTriggerMode::Toggle,
        };
    }
    if let Some(v) = p.theme_mode {
        s.appearance.ui_theme_inherited = false;
        s.appearance.ui_theme = match v.as_str() {
            "light" => UiTheme::Light,
            "system" => UiTheme::System,
            "omarchy" => UiTheme::Omarchy,
            _ => UiTheme::Dark,
        };
    }
    if let Some(v) = p.accent_color {
        s.extra.insert("ui_accent_color".to_owned(), json!(v));
    }
    if let Some(id @ (0 | 2 | 3)) = p.last_tab_index {
        s.general.last_tab_index = Some(json!(id));
    }
    if let Some(mode) = p.desktop_mode {
        s.general.set_desktop_mode(mode);
    }
    if let Some(view) = p.host_view {
        s.set_host_view(view);
    }
    if let Some(pin) = p.scratchpad_always_on_top {
        s.general.scratchpad_always_on_top = pin;
    }
    if let Some(state) = p.guided_setup_state {
        s.general.set_setup_progress(state);
    }
    if let Some(value) = p.whats_new_seen {
        s.general.whats_new_seen = value;
    }
    if let Some(value) = p.macos_accessibility_granted {
        s.paste.macos_accessibility_granted = Some(value);
    }
    if let Some(value) = p.macos_accessibility_intro_seen {
        s.paste.macos_accessibility_intro_seen = value;
    }
    if let Some(value) = p.macos_signing_notice_seen {
        s.paste.macos_signing_notice_seen = value;
    }
    if let Some(value) = p.update_restart_prompt_enabled {
        s.updates.update_restart_prompt_enabled = value;
    }
    if let Some(value) = p.walkthrough_intro_seen {
        s.walkthroughs.walkthrough_intro_seen = value;
    }
    if let Some(value) = p.walkthrough_closed {
        s.walkthroughs.walkthrough_closed = value;
    }
    if let Some(notice) = p.acknowledge_meeting_mode
        && meeting_mode_notice(s) == Some(notice)
    {
        s.acknowledge_meeting_mode(notice);
    }
    if let Some(v) = p.font_scale {
        s.appearance.ui_font_scale = v;
    }
    if let Some(v) = p.overlay_look {
        let trimmed = v.trim().to_owned();
        let is_hidden = trimmed.eq_ignore_ascii_case("hidden");
        s.extra
            .insert("ui_overlay_hidden".to_owned(), json!(is_hidden));
        if !is_hidden && !trimmed.is_empty() {
            s.appearance.recording_overlay_look = parse_recording_overlay_look(&trimmed);
            s.extra
                .insert("ui_overlay_look".to_owned(), Value::String(trimmed));
        }
    }
    if let Some(parts) = p.overlay_label_parts {
        s.appearance.recording_overlay_dot = parts.dot;
        s.appearance.recording_overlay_text = parts.status;
        s.appearance.recording_overlay_clock = parts.timer;
    } else if let Some(v) = p.overlay_show_labels {
        s.appearance.recording_overlay_dot = v;
        s.appearance.recording_overlay_text = v;
        s.appearance.recording_overlay_clock = v;
    }
    if let Some(v) = p.preview_layout {
        s.appearance.streaming_overlay_layout = match v.as_str() {
            "bottom_bar" => StreamingOverlayLayout::Footer,
            _ => StreamingOverlayLayout::Header,
        };
        s.extra.remove("ui_preview_layout");
    }
    if let Some(v) = p.preview_font_size_pt {
        s.appearance.streaming_overlay_font_size = v;
    }
    if let Some(v) = p.cleanup_enabled {
        s.ai.transcript_cleanup_enabled = v;
    }
    if p.cleanup_level.is_some() || p.cleanup_custom_prompt.is_some() {
        s.extra.remove("ui_cleanup_custom");
    }
    if let Some(v) = p
        .cleanup_level
        .filter(|v| matches!(v.as_str(), "light" | "medium" | "high"))
    {
        s.ai.transcript_cleanup_prompt.clear();
        s.ai.transcript_cleanup_level = match v.as_str() {
            "light" => CleanupLevel::Light,
            "high" => CleanupLevel::High,
            _ => CleanupLevel::Medium,
        };
    }
    if let Some(v) = p.cleanup_provider {
        s.ai.transcript_cleanup_provider = v;
        s.ai.cleanup_agent_offer_answered = true;
    }
    if let Some(v) = p.cleanup_model_sort {
        s.ai.transcript_cleanup_model_sort = v;
    }
    if let Some(true) = p.cleanup_agent_offer_answered {
        s.ai.cleanup_agent_offer_answered = true;
    }
    if let Some(v) = p.cleanup_model {
        s.ai.transcript_cleanup_model = v;
    }
    if let Some(v) = p.cleanup_custom_prompt {
        s.ai.transcript_cleanup_prompt = v;
        // A copy of a built-in prompt is not a custom one.
        s.ai.transcript_cleanup_prompt = ai_prompts::custom_prompt(s);
    }
    if let Some(v) = p.meeting_mode_intro_seen {
        s.meetings.meeting_mode_intro_seen = v;
    }
    if let Some(v) = p.meeting_separate_engine {
        s.meetings.meeting_speech_separate = v;
    }
    if let Some(v) = p.meeting_auto_notes {
        s.meetings.meeting_end_report = v;
    }
    if let Some(v) = p.meeting_insights_enabled {
        // Stored for UI display only; never authorizes cloud insights without per-meeting consent.
        s.privacy.meeting_cloud_last_enabled = v;
    }
    if let Some(v) = p.meeting_past_recall_enabled {
        s.meetings.meeting_past_recall_enabled = v;
    }
    if let Some(v) = p.meeting_dashboard_bind {
        s.meetings.meeting_server_bind = match v.as_str() {
            "lan" => MeetingServerBind::Lan,
            _ => MeetingServerBind::Localhost,
        };
    }
    if let Some(v) = p.meeting_dashboard_port {
        s.meetings.meeting_server_port = v;
    }
    if p.meeting_llm_provider.is_some() || p.meeting_llm_model.is_some() {
        ow_ai::llm::profiles::select_meeting_model(
            &mut s.meetings,
            p.meeting_llm_provider,
            p.meeting_llm_model,
        );
    }
    if let Some(v) = p.walkthrough_default_export {
        s.walkthroughs.walkthrough_copy_format = match v.as_str() {
            "docx" | "word" => WalkthroughCopyFormat::Word,
            "markdown" | "md" | "agent" => WalkthroughCopyFormat::Agent,
            "agent_task" => WalkthroughCopyFormat::AgentTask,
            "both" => WalkthroughCopyFormat::Both,
            _ => WalkthroughCopyFormat::Pdf,
        };
    }
    if let Some(v) = p.walkthrough_ai_writeup {
        s.walkthroughs.walkthrough_write_up = v;
    }
    if let Some(v) = p.mcp_session_active {
        s.automation.mcp_enabled = v;
    }
    if let Some(v) = p.mcp_port {
        s.automation.mcp_port = v;
    }
    if let Some(v) = p.mcp_allow_write_tools {
        s.automation.mcp_settings_access = v;
    }
    if p.remote_paired_host.is_some() || p.remote_host_address.is_some() {
        let map = s
            .remote
            .remote_engine_client
            .get_or_insert_with(Default::default);
        if let Some(host) = p.remote_paired_host {
            match host {
                Some(name) => {
                    map.insert("host_name".to_owned(), Value::String(name));
                }
                None => {
                    map.remove("host_name");
                }
            }
        }
        if let Some(addr) = p.remote_host_address {
            map.insert("address".to_owned(), Value::String(addr));
        }
    }
    if let Some(v) = p.check_for_updates {
        s.updates.update_check_enabled = v;
    }
    if let Some(v) = p.notify_updates {
        s.updates.update_notify_enabled = v;
    }
    if let Some(v) = p.beta_channel {
        set_beta_track(&mut s.updates, v);
    }
    if let Some(v) = p.developer_mode {
        s.general.developer_mode = v;
    }
}

impl AppController {
    pub fn dictation_preferences(&self, s: &AppSettings) -> DictationLanguages {
        let host = if s.speech.selected_model == "remote" {
            self.speech_router.remote_backend().dictation_languages()
        } else {
            None
        };
        DictationLanguages::resolve(s, host.as_ref())
    }

    pub fn cycle_dictation_language(&self) -> String {
        let prefs = self.dictation_preferences(&self.core_settings_snapshot());
        let Some(next) = prefs.next_language() else {
            let message = if prefs.accepted.len() < 2 {
                "Choose a multilingual engine in Settings > Voice model to switch languages."
            } else {
                "Add another language in Settings > Voice model to switch languages."
            };
            self.emit_ui_event("toast", json!({"message": message, "tone": "info"}));
            return prefs.current().to_owned();
        };
        self.set_dictation_language(&next);
        let updated = self.dictation_preferences(&self.core_settings_snapshot());
        if updated.current() == next {
            self.emit_overlay(json!({
                "state":"MomentLanguage", "languageCode":next, "languageName":catalog::language_label(&next)
            }));
            self.emit_ui_event(
                "toast",
                json!({
                    "message": format!("Dictation language: {}", catalog::language_label(&next)),
                    "tone": "info"
                }),
            );
        }
        updated.current().to_owned()
    }

    pub fn set_dictation_language(&self, language: &str) {
        let saved = self.commit_core_settings(|now| {
            let prefs = self.dictation_preferences(now);
            let mut next = now.clone();
            if !prefs.choices().iter().any(|code| code == language) {
                return Err(ControllerError::InvalidInput(
                    "Choose a language in Voice model first.".into(),
                ));
            }
            next.speech.dictation_active_language = language.to_owned();
            Ok(next)
        });
        if let Err(err) = saved {
            warn!("Could not save the dictation language: {err}");
        }
    }

    /// Apply raw key/value setting updates strictly validated against the MCP/Live API allowlist.
    pub fn apply_raw_settings_changes(
        &self,
        changes: &BTreeMap<String, Value>,
    ) -> ControllerResult<(AppSettings, AppSettings)> {
        let (previous, updated, ui) = {
            let mut guard = self
                .settings
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let updated = ow_core::mcp_preferences::change(&guard, changes)
                .map_err(ControllerError::InvalidInput)?;
            self.check_edition_settings(&guard, &updated)?;
            if self.persist_settings {
                save_settings_atomic(&self.paths.settings_file(), &updated)?;
            }
            let previous = std::mem::replace(&mut *guard, updated.clone());
            let restore_clip = guard.paste.restore_clipboard;
            let mut paste = self
                .dictation
                .auto_paste
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut cfg = paste.config().clone();
            cfg.restore_clipboard = restore_clip;
            paste.set_config(cfg);
            let ui = self.ui_settings(&guard);
            (previous, updated, ui)
        };
        self.sync_speech_route_from_settings(&updated);
        if self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        self.event_emitter.emit(
            "openwhisper://settings-updated",
            serde_json::to_value(&ui).unwrap_or(Value::Null),
        );
        // Layout is independent of the React settings snapshot. Apply the
        // latest saved choice without echoing a second settings write or
        // displacing Host mode if the user switched views during the save.
        if changes.contains_key("compact_mode") {
            let general = &self.core_settings_snapshot().general;
            if !general.host_mode {
                let action = if general.compact_mode {
                    "set_compact_mode"
                } else {
                    "set_normal_mode"
                };
                self.event_emitter.emit(
                    "window:control",
                    json!({ "action": action, "saved": true, "text": "", "tab": "" }),
                );
            }
        }
        Ok((previous, updated))
    }

    pub(crate) fn ui_settings(&self, s: &AppSettings) -> UiAppSettings {
        let mut ui = core_settings_to_ui(s, self.dictation_preferences(s));
        ui.remote_connected =
            ui.remote_paired_host.is_some() && self.speech_router.remote_backend().connected();
        ui
    }

    #[must_use]
    pub fn get_settings(&self) -> UiAppSettings {
        let guard = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ui_settings(&guard)
    }

    pub fn update_settings(&self, patch: UiAppSettingsPatch) -> ControllerResult<UiAppSettings> {
        self.update_settings_and_routes(patch, None)
    }

    /// Commit a batch of routes under the same capture gate and settings lock
    /// as the main speech chooser. Reload the speech engine at most once.
    pub(crate) fn update_settings_and_routes(
        &self,
        mut patch: UiAppSettingsPatch,
        routing: Option<(&ow_core::host_jobs::RouteChange, &Value)>,
    ) -> ControllerResult<UiAppSettings> {
        if patch.compute_device.is_some() {
            self.require_local_models()?;
        }
        let hotkeys_changed = patch.record_toggle_hotkey.is_some()
            || patch.global_hotkeys_enabled.is_some()
            || patch.cancel_hotkey.is_some()
            || patch.toggle_hotkey.is_some()
            || patch.minimize_tray_hotkey.is_some()
            || patch.scratchpad_hotkey.is_some()
            || patch.route_by_voice_hotkey.is_some()
            || patch.paste_original_hotkey.is_some()
            || patch.switch_language_hotkey.is_some()
            || patch.screenshot_hotkey.is_some()
            || patch.record_mode.is_some()
            || patch.meeting_toggle_hotkey.is_some()
            || patch.walkthrough_hotkey.is_some()
            || patch.paste_walkthrough_hotkey.is_some()
            || patch.command_mode_hotkey.is_some();
        let speech_changed = routing.is_some_and(|(change, _)| change.dictation)
            || patch.selected_backend.is_some()
            || patch.selected_model_id.is_some()
            || patch.speech_endpoint_id.is_some()
            || patch.speech_server.is_some()
            || patch.compute_device.is_some();
        let audio_changed = patch.audio_input_device_id.is_some()
            || patch.audio_input_priority.is_some()
            || patch.echo_cancellation.is_some()
            || patch.noise_suppression.is_some()
            || patch.vad_enabled.is_some();

        let needs_idle =
            speech_changed || audio_changed || routing.is_some_and(|(change, _)| change.meetings);
        let _change = needs_idle.then(|| {
            self.runtime_change
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        if needs_idle {
            self.check_desktop_maintenance()?;
        }
        if needs_idle && self.capture_active() {
            return Err(ControllerError::Busy(
                "Finish recording before changing the microphone or speech engine.".into(),
            ));
        }
        let (ui, core_snapshot, language_changed) = {
            let mut guard = self
                .settings
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut next = match routing {
                Some((change, offers)) => change
                    .apply(&guard, offers, self.client_only())
                    .map_err(ControllerError::InvalidInput)?,
                None => guard.clone(),
            };
            if patch.speech_endpoint_id.is_some()
                || patch.speech_server.is_some()
                || (patch.selected_model_id.is_some()
                    && matches!(
                        patch
                            .selected_backend
                            .as_deref()
                            .unwrap_or(&next.speech.selected_model),
                        "openai_api" | "api"
                    ))
            {
                let id = patch
                    .speech_endpoint_id
                    .take()
                    .unwrap_or_else(|| next.speech.api_transcription_endpoint.clone());
                ow_core::speech_endpoints::apply_choice(
                    &mut next.speech,
                    &id,
                    patch.selected_model_id.take().as_deref(),
                    patch.speech_server.as_ref(),
                    &chrono::Utc::now().date_naive().to_string(),
                )
                .map_err(ControllerError::InvalidInput)?;
            }
            let requested = patch
                .selected_model_id
                .as_deref()
                .map(runtime_discovery::normalize_component_id)
                .map(str::to_owned);
            if requested.is_some() {
                self.require_local_models()?;
            }
            let chosen = patch.dictation_languages.take();
            let add = patch.add_dictation_language.take();
            let active = patch.active_language.take();
            if let (Some(provider), Some(model)) =
                (&patch.meeting_llm_provider, &patch.meeting_llm_model)
            {
                crate::text_endpoints::validate_model(&next, provider, model)?;
            }
            apply_ui_patch(&mut next, patch);
            self.check_edition_settings(&guard, &next)?;
            if let Some(codes) = chosen {
                self.dictation_preferences(&next)
                    .set_chosen(&mut next.speech, &codes);
            }
            if let Some(code) = add
                && !self
                    .dictation_preferences(&next)
                    .add_chosen(&mut next.speech, &code)
            {
                return Err(ControllerError::InvalidInput(format!(
                    "Unsupported dictation language: {code}"
                )));
            }
            if let Some(code) = active
                && !self
                    .dictation_preferences(&next)
                    .select(&mut next.speech, &code)
            {
                return Err(ControllerError::InvalidInput(format!(
                    "Unsupported dictation language: {code}"
                )));
            }
            if speech_changed {
                let backend = next.speech.selected_model.as_str();
                if !catalog::is_local_backend(backend) && !matches!(backend, "remote" | "api") {
                    return Err(ControllerError::InvalidInput(
                        "Unsupported speech provider.".into(),
                    ));
                }
                if catalog::is_local_backend(backend)
                    && let Some(key) = requested
                    && ow_core::custom_speech::descriptor(&next, &key)
                        .is_none_or(|m| m.backend != backend)
                {
                    return Err(ControllerError::InvalidInput(
                        "Incompatible speech model and engine.".into(),
                    ));
                }
                if catalog::uses_transcribe_cpp(backend) {
                    if !catalog::PlatformTag::current().is_some_and(|platform| {
                        catalog::component_is_published(
                            catalog::component_id::ASR_TRANSCRIBE,
                            platform,
                        )
                    }) {
                        return Err(ControllerError::InvalidInput(
                            "This speech engine is unavailable for this platform.".into(),
                        ));
                    }
                    if catalog::selected_device_for_backend(&next, backend) == "metal" {
                        return Err(ControllerError::InvalidInput(
                            "This speech engine needs a CPU or a Vulkan GPU.".into(),
                        ));
                    }
                }
            }
            if self.persist_settings {
                save_settings_atomic(&self.paths.settings_file(), &next)?;
            }
            if guard.updates.update_check_enabled != next.updates.update_check_enabled
                || guard.updates.update_beta_track_enabled != next.updates.update_beta_track_enabled
            {
                self.updates.schedule.preferences_changed();
            }
            let language_changed =
                guard.speech.local_asr_language != next.speech.local_asr_language;
            *guard = next;
            let restore_clip = guard.paste.restore_clipboard;
            let mut paste = self
                .dictation
                .auto_paste
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut cfg = paste.config().clone();
            cfg.restore_clipboard = restore_clip;
            paste.set_config(cfg);
            (self.ui_settings(&guard), guard.clone(), language_changed)
        };
        if language_changed {
            self.servers.remote_defaults_changed();
        }
        if audio_changed {
            self.sync_recorder_device_from_settings(&core_snapshot);
        }
        let ui = if speech_changed {
            self.sync_speech_route_from_settings(&core_snapshot);
            self.reload_runtime_locked(true);
            // The remote model and language list arrive with the ready frame.
            self.get_settings()
        } else {
            ui
        };
        if hotkeys_changed && self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        self.event_emitter.emit(
            "openwhisper://settings-updated",
            serde_json::to_value(&ui).unwrap_or(Value::Null),
        );
        Ok(ui)
    }

    /// Settings that pages edit by their schema key (see `UI_SETTING_KEYS`).
    #[must_use]
    pub fn get_core_settings(&self) -> serde_json::Map<String, Value> {
        self.core_settings_snapshot().ui_values()
    }

    pub fn patch_core_settings(
        &self,
        patch: &serde_json::Map<String, Value>,
    ) -> ControllerResult<serde_json::Map<String, Value>> {
        let style_changed = patch.contains_key("transcript_style");
        let _change = style_changed.then(|| {
            self.runtime_change
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        if style_changed {
            self.check_desktop_maintenance()?;
        }
        self.commit_core_settings(|current| {
            current
                .with_ui_patch(patch)
                .map_err(|err| ControllerError::InvalidInput(err.to_string()))
        })?;
        if patch.contains_key("remote_host_keep_records")
            || patch.contains_key("remote_host_model_management")
            || patch.contains_key("remote_host_tailscale_trust")
        {
            let remote = self.core_settings_snapshot().remote;
            self.servers
                .set_remote_host_keep_records(remote.remote_host_keep_records);
            self.servers
                .set_remote_host_model_management(remote.remote_host_model_management);
            self.servers
                .set_remote_host_tailscale_trust(remote.remote_host_tailscale_trust);
        }
        if style_changed
            && self.speech_router.active_route() == crate::speech_router::ActiveSpeechRoute::Cloud
        {
            // Hosted Cohere takes the style on each request. Update the route
            // snapshot without unloading an unrelated local or shared model.
            self.sync_speech_route_from_settings(&self.core_settings_snapshot());
        } else if style_changed && !self.capture_active() {
            // The model is told its style when it loads.
            let _reload = self.servers.engine_updates.begin_reload();
            if let Err(err) = self.speech_router.local_backend().unload() {
                warn!("Could not reload the speech model: {err}");
            }
            self.reload_runtime_locked(true);
        }
        Ok(self.get_core_settings())
    }

    /// Save an edited copy of the settings under the write lock, then tell the windows.
    pub fn commit_core_settings(
        &self,
        edit: impl FnOnce(&AppSettings) -> ControllerResult<AppSettings>,
    ) -> ControllerResult<()> {
        self.commit_and_publish_settings(edit, false)
    }

    fn commit_and_publish_settings(
        &self,
        edit: impl FnOnce(&AppSettings) -> ControllerResult<AppSettings>,
        refresh_bindings: bool,
    ) -> ControllerResult<()> {
        {
            let mut guard = self
                .settings
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let next = edit(&guard)?;
            self.check_edition_settings(&guard, &next)?;
            if self.persist_settings {
                save_settings_atomic(&self.paths.settings_file(), &next)?;
            }
            *guard = next;
        }
        // Quick Record reads the registered stop shortcut as soon as the
        // settings event arrives, including during an active recording.
        if refresh_bindings && self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        let ui = self.get_settings();
        self.event_emitter.emit(
            "openwhisper://settings-updated",
            serde_json::to_value(&ui).unwrap_or(Value::Null),
        );
        Ok(())
    }

    /// Save an edit made by the `ow-ai` personalization helpers. An error leaves the settings as
    /// they were.
    pub(crate) fn edit_settings(
        &self,
        edit: impl FnOnce(&mut AppSettings) -> Result<(), ow_ai::error::AiError>,
    ) -> ControllerResult<()> {
        self.commit_and_publish_settings(
            |current| {
                let mut next = current.clone();
                edit(&mut next).map_err(|err| ControllerError::InvalidInput(err.to_string()))?;
                Ok(next)
            },
            true,
        )
    }

    pub fn reset_settings(&self) -> ControllerResult<UiAppSettings> {
        let _change = self
            .runtime_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.check_desktop_maintenance()?;
        if self.capture_active() {
            return Err(ControllerError::Busy(
                "Finish recording before resetting settings.".into(),
            ));
        }
        let (ui, core_snapshot) = {
            let mut guard = self
                .settings
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut next = crate::bootstrap::desktop_defaults();
            if self.client_only() {
                next.use_client_edition();
            }
            if self.persist_settings {
                save_settings_atomic(&self.paths.settings_file(), &next)?;
            }
            *guard = next;
            (self.ui_settings(&guard), guard.clone())
        };
        self.updates.schedule.preferences_changed();
        self.sync_recorder_device_from_settings(&core_snapshot);
        self.sync_speech_route_from_settings(&core_snapshot);
        self.reload_runtime_locked(true);
        if self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        self.event_emitter.emit(
            "openwhisper://settings-updated",
            serde_json::to_value(&ui).unwrap_or(Value::Null),
        );
        Ok(ui)
    }
}
