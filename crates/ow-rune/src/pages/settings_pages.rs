//! What each Settings page holds. The Meeting Mode pages are in `settings_meeting`, and the
//! bigger editors (words, snippets, actions, backups and so on) in `settings` and
//! `settings_automate`.

use crate::icons;
use crate::looks::BAND_H;
use crate::pages::settings_kit::{Kit, core_list};
use crate::pages::{remote_panels, settings, settings_automate, settings_meeting};
use crate::state::{AppState, OVERLAY_PILL_W, SettingsPage, ToastTone};
use crate::theme::{Theme, blend, font};
use crate::widgets::{
    badge, icon_button, link_button, pill_button, single_line_input, small_switch,
};
use ow_app::controller::{UiAppSettings, UiAppSettingsPatch, UiOverlayLabelParts};
use rune::{Color, Cursor, El, TextEdit, Tx, canvas_live, col, el, icon, row, text, text_input};

/// Saves the named app settings.
macro_rules! save {
    ($s:expr, $($field:ident: $value:expr),+) => {
        $s.dispatch_patch_settings(UiAppSettingsPatch {
            $($field: Some($value),)+
            ..Default::default()
        })
    };
}
pub(super) use save;

#[must_use]
pub fn page(kit: &Kit, page: SettingsPage) -> El {
    let (s, t, wide) = (kit.s, kit.t, kit.wide);
    match page {
        SettingsPage::Home => home(kit),
        SettingsPage::Recording => recording(kit),
        SettingsPage::VoiceModel => voice_model(kit),
        SettingsPage::Cleanup => cleanup(kit),
        SettingsPage::RemoteEngine => col()
            .child(settings::remote_roles(s, t))
            .children(remote_panels::settings_extra_cards(s, t)),
        SettingsPage::Walkthroughs => walkthroughs(kit),
        SettingsPage::Dictionary => dictionary(kit),
        SettingsPage::Snippets => col()
            .child(
                kit.core_toggle(
                    "snippets_enabled",
                    &icons::TEXT_PLUS,
                    [
                        "Expand snippets as you dictate",
                        "Say a trigger phrase alone or mid-sentence to insert a snippet without AI. Live dictation only.",
                    ],
                )
                .el(),
            )
            .child(settings::snippets_tab_view(s, t)),
        SettingsPage::Styles => styles(kit),
        SettingsPage::Rules => col()
            .children((!s.settings.cleanup_enabled).then(|| {
                cleanup_off(kit, "Learned rules only apply when AI cleanup runs.")
            }))
            .child(settings::cleanup_rules_tab_view(s, t)),
        SettingsPage::Profiles => col().child(settings::profiles_manager_card(s, t)).child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    kit.note(format!(
                        "Profiles are written by {}, your AI cleanup choice. Recording with one always uses it, even when Start uses plain dictation.",
                        writer_name(s)
                    ))
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(
                    link_button(t, "set-profiles-model", "Change model").on_press(
                        |s: &mut AppState| settings::open_page(s, SettingsPage::Cleanup),
                    ),
                ),
        ),
        SettingsPage::Commands => commands(kit),
        SettingsPage::Actions => actions(kit),
        SettingsPage::Hooks => settings_automate::hooks_tab_view(s, t),
        SettingsPage::Plugins => settings_automate::plugins_tab_view(s, t),
        SettingsPage::Mcp => col()
            .child(settings_automate::mcp_tab_view(s, t, wide))
            .child(writable_preferences(kit)),
        SettingsPage::MeetingVoice => settings_meeting::voice(kit),
        SettingsPage::MeetingCalls => settings_meeting::calls(kit),
        SettingsPage::MeetingInsights => settings_meeting::insights(kit),
        SettingsPage::MeetingJudge => settings_meeting::judge(kit),
        SettingsPage::MeetingAfter => settings_meeting::after(kit),
        SettingsPage::MeetingDashboard => settings_meeting::dashboard(kit),
        SettingsPage::Models => models(kit),
        SettingsPage::Folders => settings_automate::save_folders_card(s, t),
        SettingsPage::HostMode => host_mode(kit),
        SettingsPage::Backup => col()
            .child(settings_automate::create_backup_card(s, t))
            .child(settings_automate::backup_schedule_card(s, t, wide))
            .child(settings_automate::inspect_restore_card(s, t))
            .child(settings_automate::profile_import_card(s, t)),
        SettingsPage::General => general(kit),
        SettingsPage::Appearance => appearance(kit),
        SettingsPage::Hotkeys => hotkeys(kit),
        SettingsPage::ApiKeys => settings::api_keys_card(s, t),
        SettingsPage::About => col()
            .child(settings::about_diagnostics_card(s, t))
            .child(settings_automate::logs_and_reset_card(t)),
        SettingsPage::Developer => developer(kit),
    }
}

// -----------------------------------------------------------------------------
// Names the rail and the pages share
// -----------------------------------------------------------------------------

#[must_use]
pub fn microphone_name(s: &AppState) -> String {
    let Some(id) = &s.settings.audio_input_device_id else {
        return "System default".into();
    };
    device_name(s, id)
}

fn device_name(s: &AppState, id: &str) -> String {
    s.devices
        .iter()
        .find(|device| device.id == id)
        .map_or_else(|| id.to_owned(), |device| device.name.clone())
}

fn level(st: &UiAppSettings) -> &str {
    if st.cleanup_custom_prompt.trim().is_empty() {
        &st.cleanup_level
    } else {
        "custom"
    }
}

#[must_use]
pub fn level_name(st: &UiAppSettings) -> &'static str {
    match level(st) {
        "light" => "Light",
        "high" => "High",
        "custom" => "Custom",
        _ => "Medium",
    }
}

#[must_use]
pub fn theme_name(st: &UiAppSettings) -> &'static str {
    match st.theme_mode.as_str() {
        "light" => "Light",
        "system" => "Match system",
        "omarchy" => "Omarchy",
        _ => "Dark",
    }
}

/// Who rewrites dictations: a coding agent, or a provider's model.
fn writer_name(s: &AppState) -> String {
    let st = &s.settings;
    if let Some(agent) = &st.cleanup_installed_agent_id {
        return agent_name(agent).to_owned();
    }
    PROVIDERS
        .iter()
        .find(|(id, _)| st.cleanup_provider.eq_ignore_ascii_case(id))
        .map_or_else(
            || st.cleanup_provider.clone(),
            |(_, name)| (*name).to_owned(),
        )
}

#[must_use]
pub fn agent_name(id: &str) -> &str {
    match id {
        "claude_code" => "Claude Code",
        "codex" => "Codex",
        "opencode_cli" => "OpenCode",
        "remote_host" => "The paired computer",
        other => other,
    }
}

/// An amber tile with the way to turn cleanup on.
fn cleanup_off(kit: &Kit, why: &str) -> El {
    kit.warning("AI cleanup is off", why)
        .below(
            row().child(
                pill_button(kit.t, "set-turn-on-cleanup", "Turn on", None, true)
                    .on_press(|s: &mut AppState| save!(s, cleanup_enabled: true)),
            ),
        )
        .el()
}

/// A box for several lines of words.
#[must_use]
pub fn text_box(
    t: &Theme,
    key: &'static str,
    label: &'static str,
    hint: &'static str,
    edit: &TextEdit,
    height: f32,
    lens: fn(&mut AppState) -> &mut TextEdit,
) -> El {
    col()
        .w_full()
        .min_h(height)
        .px(12.0)
        .py(9.0)
        .radius(9.0)
        .fill(t.field)
        .border(1.0, t.border_strong)
        .focus_within_ring(2.0, -1.0, t.focus_ring_color())
        .child(
            text_input(edit, font(13.0, 440.0).lh(19.0))
                .key(key)
                .label(label)
                .no_focus_ring()
                .w_full()
                .grow(1.0)
                .color(t.text)
                .placeholder(hint, t.faint)
                .on_edit(lens),
        )
}

// -----------------------------------------------------------------------------
// Dictation
// -----------------------------------------------------------------------------

fn recording(kit: &Kit) -> El {
    let (s, t, st) = (kit.s, kit.t, &kit.s.settings);
    let mut inputs = vec![(String::new(), "System default".to_owned())];
    inputs.extend(s.devices.iter().map(|d| (d.id.clone(), d.name.clone())));
    let chosen = st.audio_input_device_id.clone().unwrap_or_default();
    let microphone = kit
        .tile(
            &icons::MIC,
            "Preferred microphone",
            "Used for dictation and meetings. Choose one to set backups for when it's unplugged.",
        )
        .below(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    kit.choice_of("set-mic", "Preferred microphone", inputs, &chosen, true, |s, id| {
                        save!(s, audio_input_device_id: (!id.is_empty()).then(|| id.to_owned()));
                    })
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(kit.button("set-mic-refresh", "Refresh", |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.refresh_models_and_runtime();
                    }
                })),
        )
        .el();

    let heard = if s.mic_test_active {
        s.live_audio_level.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let check = kit
        .tile(
            &icons::AUDIO_LINES,
            "Microphone test",
            "Speak and watch the level to check the microphone is heard.",
        )
        .side(kit.button(
            "set-mic-test",
            if s.mic_test_active {
                "Stop test"
            } else {
                "Test"
            },
            |s, _| s.toggle_mic_test(),
        ));
    let check = if s.mic_test_active {
        check.below(
            row()
                .w_full()
                .h(6.0)
                .radius(3.0)
                .clip_rounded(3.0)
                .fill(t.field)
                .child(el().h_full().grow(heard.max(0.001)).fill(t.green))
                .child(el().h_full().grow((1.0 - heard).max(0.001))),
        )
    } else {
        check
    };

    let mut keep = kit
        .tile(
            &icons::HARD_DRIVE,
            "Keep recordings",
            "Limit saved audio by count or folder size. Failed recordings use space first until retried or discarded. The oldest other files expire automatically. History keeps the text even when there's no room for new audio.",
        )
        .below(kit.choice(
            "set-retention",
            "Keep recordings",
            &[("unlimited", "Keep all"), ("count", "By count"), ("size", "By folder size")],
            &st.retention_mode,
            true,
            |s, mode| save!(s, retention_mode: mode.to_owned()),
        ));
    let named = |name: &str, on: bool, control: El| {
        row()
            .gap(16.0)
            .center_y()
            .child(
                text(name)
                    .font(font(13.0, 450.0).lh(18.0))
                    .color(if on { t.text } else { t.faint })
                    .w(140.0),
            )
            .child(control)
    };
    let (by_count, by_size) = (st.retention_mode == "count", st.retention_mode == "size");
    keep = keep
        .below(named(
            "Number to keep",
            by_count,
            kit.number(
                "set-ret-count",
                "Number to keep",
                st.retention_max_count,
                (1..=1000, 1),
                by_count,
                |s, n| save!(s, retention_max_count: n),
            ),
        ))
        .below(named(
            "Folder size limit (MB)",
            by_size,
            kit.number(
                "set-ret-mb",
                "Folder size limit in megabytes",
                st.retention_max_mb,
                (10..=1_048_576, 256),
                by_size,
                |s, n| save!(s, retention_max_mb: n),
            ),
        ))
        .below(
            row().child(
                link_button(t, "set-rec-folders", "Change where they are saved")
                    .on_press(|s: &mut AppState| settings::open_page(s, SettingsPage::Folders)),
            ),
        );

    col()
        .child(kit.group("Microphone", ""))
        .child(microphone)
        .children((!chosen.is_empty()).then(|| backup_microphones(kit)))
        .child(check.el())
        .child(kit.group("During recording", ""))
        .child(kit.pair(
            kit.toggle(
                "set-stream",
                &icons::TYPE_TEXT,
                [
                    "Real-time transcription preview",
                    "Shows text as you speak on the near-cursor overlay. The final transcript uses your selected model and follows the General paste and clipboard settings. Its text size is under Appearance.",
                ],
                st.streaming_enabled,
                |s, on| save!(s, streaming_enabled: on),
            ),
            kit.toggle(
                "set-echo",
                &icons::MIC_OFF,
                [
                    "Cancel system audio",
                    "Removes speakers (shows, videos, music) from the recording after you stop, using the system audio captured alongside your microphone. Pauses the live preview. On macOS, requires System Audio Recording permission.",
                ],
                st.echo_cancellation,
                |s, on| save!(s, echo_cancellation: on),
            ),
        ))
        .child(kit.pair(
            kit.toggle(
                "set-vad",
                &icons::AUDIO_LINES,
                [
                    "Skip silence",
                    "Trims silence from the start and end, so transcribing takes less time.",
                ],
                st.vad_enabled,
                |s, on| save!(s, vad_enabled: on),
            ),
            kit.toggle(
                "set-noise",
                &icons::SHIELD,
                [
                    "Microphone hum filter",
                    "Removes a constant offset from the microphone before recognition.",
                ],
                st.noise_suppression,
                |s, on| save!(s, noise_suppression: on),
            ),
        ))
        .child(
            kit.core_toggle(
                "recording_sounds",
                &icons::VOLUME,
                [
                    "Recording sounds",
                    "Play a sound when you start, stop, or cancel a recording. Silent during meetings.",
                ],
            )
            .el(),
        )
        .child(kit.group("Saved recordings", ""))
        .child(keep.el())
        .child(
            kit.core_toggle(
                "confirm_history_entry_delete",
                &icons::HISTORY,
                [
                    "Ask before deleting from History",
                    "Without asking, an entry's saved recording stays on disk.",
                ],
            )
            .el(),
        )
}

/// The microphones to try in turn when the preferred one isn't connected.
fn backup_microphones(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let order = &s.settings.audio_input_priority;
    let mut tile = kit.tile(
        &icons::LIST,
        "If it's unplugged, use",
        "RustyWhisper moves down this list, even in the middle of a dictation. System default is always last.",
    );
    for (at, id) in order.iter().enumerate() {
        let name = device_name(s, id);
        let mv = |word: &str, mark, to: Option<usize>| {
            let order = order.clone();
            icon_button(
                t,
                format!("set-mic-{word}-{at}"),
                format!("Move {name} {word}"),
                mark,
                if to.is_some() { t.muted } else { t.border },
                26.0,
            )
            .on_press(move |s: &mut AppState| {
                if let Some(to) = to {
                    let mut next = order.clone();
                    next.swap(at, to);
                    save!(s, audio_input_priority: next);
                }
            })
        };
        let rest: Vec<String> = order.iter().filter(|other| *other != id).cloned().collect();
        tile = tile.below(
            row()
                .w_full()
                .gap(4.0)
                .center_y()
                .child(
                    text(format!("{}.  {name}", at + 1))
                        .font(font(13.0, 500.0).lh(18.0))
                        .color(t.text)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(mv("up", &icons::ARROW_UP, at.checked_sub(1)))
                .child(mv(
                    "down",
                    &icons::ARROW_DOWN,
                    (at + 1 < order.len()).then_some(at + 1),
                ))
                .child(
                    icon_button(
                        t,
                        format!("set-mic-drop-{at}"),
                        format!("Remove {name}"),
                        &icons::X,
                        t.muted,
                        26.0,
                    )
                    .on_press(move |s: &mut AppState| save!(s, audio_input_priority: rest.clone())),
                ),
        );
    }
    let preferred = s.settings.audio_input_device_id.as_deref();
    let mut others = vec![(String::new(), "Add a microphone…".to_owned())];
    others.extend(
        s.devices
            .iter()
            .filter(|d| preferred != Some(d.id.as_str()) && !order.contains(&d.id))
            .map(|d| (d.id.clone(), d.name.clone())),
    );
    let order = order.clone();
    tile.below(kit.choice_of(
        "set-mic-add",
        "Add a backup",
        others,
        "",
        true,
        move |s, id| {
            if !id.is_empty() {
                let mut next = order.clone();
                next.push(id.to_owned());
                save!(s, audio_input_priority: next);
            }
        },
    ))
    .el()
}

const ENGINES: [(&str, &str); 9] = [
    ("parakeet", "Parakeet"),
    ("parakeet_unified", "Parakeet Unified"),
    ("local_whisper", "Local Whisper"),
    ("cohere_transcribe", "Cohere Transcribe"),
    ("qwen_asr", "Qwen3-ASR"),
    ("nemotron", "Nemotron Streaming"),
    ("moonshine", "Moonshine"),
    ("openai_api", "API"),
    ("remote", "Remote computer"),
];

fn voice_model(kit: &Kit) -> El {
    let (s, st) = (kit.s, &kit.s.settings);
    let backend = st.selected_backend.as_str();
    let api = backend == "openai_api";
    let remote = backend == "remote";
    let about = if api {
        format!("Audio is sent to {}.", st.speech_service_name)
    } else if remote {
        match &st.remote_paired_host {
            Some(host) => format!("Audio is transcribed by {host}."),
            None => "Pair a computer under Remote engine first.".into(),
        }
    } else {
        "Audio is transcribed on this computer.".into()
    };
    let mut engine = kit
        .tile(&icons::MIC, "Recording engine", about)
        .below(kit.choice(
            "set-engine",
            "Recording engine",
            &ENGINES,
            backend,
            true,
            |s, id| save!(s, selected_backend: id.to_owned()),
        ));
    if api {
        let services = ow_core::speech_endpoints::SPEECH_ENDPOINT_IDS
            .iter()
            .map(|id| {
                let service =
                    ow_core::speech_endpoints::configured_endpoint(id, &serde_json::Value::Null);
                ((*id).to_owned(), service.name)
            })
            .collect();
        engine = engine
            .below(kit.field(
                "Service",
                kit.choice_of(
                    "set-speech-service",
                    "Service",
                    services,
                    &st.speech_endpoint_id,
                    true,
                    |s, id| save!(s, speech_endpoint_id: id.to_owned()),
                ),
            ))
            .below(kit.note(format!("Model: {}", st.selected_model_id)))
            .below(row().child(kit.go("set-speech-keys", "API keys", SettingsPage::ApiKeys)));
    } else if remote {
        engine = engine.below(row().child(kit.go(
            "set-open-remote",
            "Open Remote engine",
            SettingsPage::RemoteEngine,
        )));
    } else {
        engine = engine.below(engine_fields(kit));
    }

    let of_engine = || s.models.iter().filter(|m| m.backend == backend);
    let ready = &s.runtime_status;
    let local = (!api && !remote).then(|| {
        kit.tile(
            &icons::HARD_DRIVE,
            format!(
                "{} of {} models on this computer",
                of_engine().filter(|m| m.installed).count(),
                of_engine().count()
            ),
            format!(
                "{} · {}. {}",
                ready.runtime_name, ready.device_active, ready.message
            ),
        )
        .side(kit.go(
            "set-get-models",
            "Get models and engines",
            SettingsPage::Models,
        ))
        .el()
    });
    let style = (backend == "cohere_transcribe").then(|| {
        kit.tile(
            &icons::FILE_TEXT,
            "Transcript",
            "Whether filler words such as “um” stay in.",
        )
        .below(kit.core_choice(
            "transcript_style",
            "Transcript",
            &[
                ("clean", "Clean: leaves out filler words"),
                ("verbatim", "Verbatim: every word as spoken"),
            ],
            true,
        ))
        .el()
    });

    col()
        .child(kit.group("Engine", ""))
        .child(engine.el())
        .children(style)
        .child(languages(kit))
        .children(local.is_some().then(|| kit.group("On this computer", "")))
        .children(local)
        .child(kit.note("Live preview: engines that stream show words as you speak; the others transcribe short sections as you go. The final transcript always uses the model above."))
}

fn engine_fields(kit: &Kit) -> El {
    let st = &kit.s.settings;
    let backend = st.selected_backend.as_str();
    let models = kit
        .s
        .models
        .iter()
        .filter(|m| m.backend == backend)
        .map(|m| {
            let name = if m.installed {
                m.name.clone()
            } else {
                format!("{} ({} MB)", m.name, m.size_mb)
            };
            (m.id.clone(), name)
        })
        .collect();
    let mut devices = vec![("auto", "Auto")];
    if matches!(backend, "parakeet" | "nemotron") {
        devices.push(("cuda", "NVIDIA CUDA"));
    }
    devices.extend([("vulkan", "GPU (Vulkan)"), ("cpu", "CPU")]);
    let fields = if kit.wide { row() } else { col() };
    fields
        .w_full()
        .gap(12.0)
        .child(kit.field(
            "Model",
            kit.choice_of(
                "set-model",
                "Model",
                models,
                &st.selected_model_id,
                true,
                |s, id| {
                    save!(s, selected_model_id: id.to_owned());
                },
            ),
        ))
        .child(kit.field(
            "Device",
            kit.choice(
                "set-compute",
                "Device",
                &devices,
                &st.compute_device,
                true,
                |s, id| {
                    save!(s, compute_device: id.to_owned());
                },
            ),
        ))
}

fn languages(kit: &Kit) -> El {
    let (t, st) = (kit.t, &kit.s.settings);
    let name = |code: &str| {
        if code == "auto" {
            "Detect automatically".to_owned()
        } else {
            ow_core::catalog::language_label(code)
        }
    };
    let mut chips = row().w_full().gap(6.0).flex_wrap();
    for code in &st.dictation_languages {
        let rest: Vec<String> = st
            .dictation_languages
            .iter()
            .filter(|other| *other != code)
            .cloned()
            .collect();
        let now = st.active_language == *code;
        let pick = code.clone();
        chips = chips.child(
            row()
                .h(30.0)
                .pl(12.0)
                .pr(4.0)
                .gap(4.0)
                .center_y()
                .radius(15.0)
                .fill(if now { t.tint } else { t.field })
                .border(1.0, if now { t.accent } else { t.border_strong })
                .child(
                    text(name(code))
                        .key(format!("set-lang-{code}"))
                        .role("radio")
                        .checked(now)
                        .focusable(true)
                        .cursor(Cursor::Pointer)
                        .font(font(12.0, 600.0).lh(16.0))
                        .color(if now { t.accent_soft } else { t.body })
                        .on_press(move |s: &mut AppState| {
                            save!(s, active_language: pick.clone());
                        }),
                )
                .child(
                    icon_button(
                        t,
                        format!("set-lang-drop-{code}"),
                        format!("Remove {}", name(code)),
                        &icons::X,
                        t.muted,
                        20.0,
                    )
                    .on_press(move |s: &mut AppState| {
                        save!(s, dictation_languages: rest.clone());
                    }),
                ),
        );
    }
    let mut more = vec![(String::new(), "Add a language…".to_owned())];
    more.extend(
        st.language_options
            .iter()
            .filter(|code| *code != "auto" && !st.dictation_languages.contains(code))
            .map(|code| (code.clone(), name(code))),
    );
    let tile = kit.tile(
        &icons::GLOBE,
        "Languages I dictate in",
        if more.len() == 1 && st.dictation_languages.is_empty() {
            "This engine works in one language."
        } else {
            "The one in blue is in use. Switch between them from the overlay or with the Switch language shortcut."
        },
    );
    let tile = if st.dictation_languages.is_empty() {
        tile
    } else {
        tile.below(chips)
    };
    if more.len() > 1 {
        tile.below(kit.choice_of(
            "set-lang-add",
            "Add a language",
            more,
            "",
            true,
            |s, code| {
                if !code.is_empty() {
                    save!(s, add_dictation_language: code.to_owned());
                }
            },
        ))
        .el()
    } else {
        tile.el()
    }
}

const PROVIDERS: [(&str, &str); 14] = [
    ("openai", "OpenAI"),
    ("openrouter", "OpenRouter"),
    ("anthropic", "Anthropic"),
    ("gemini", "Google Gemini"),
    ("ollama", "Ollama"),
    ("lmstudio", "LM Studio"),
    ("vllm", "vLLM"),
    ("llamacpp", "llama.cpp"),
    ("localai", "LocalAI"),
    ("groq", "Groq"),
    ("opencode-go", "OpenCode Go"),
    ("opencode-zen", "OpenCode Zen"),
    ("typesafe", "TypeSafe"),
    ("local-llm", "Local model"),
];

fn cleanup(kit: &Kit) -> El {
    let (s, t, st) = (kit.s, kit.t, &kit.s.settings);
    let on = st.cleanup_enabled;
    let now = level(st).to_owned();
    let explained = match now.as_str() {
        "light" => "Fixes punctuation and capitals, and drops fillers such as “um”.",
        "high" => "Also tightens wording, on top of everything Medium does.",
        "custom" => "Follows the custom prompt below instead of a level.",
        _ => {
            "Also keeps just the fix when you correct yourself (“at 2, actually 3” becomes “at 3”), turns spoken lists into lists, and adds paragraph breaks."
        }
    };
    let levels = kit
        .tile(
            &icons::WAND_SPARKLES,
            "Cleanup level",
            "How much the AI changes your words. Every level keeps the language you spoke and never adds anything you didn't say.",
        )
        .enabled(on)
        .below(kit.options(
            "set-ai-level",
            &[
                ("light", "Light", "Punctuation & fillers"),
                ("medium", "Medium", "+ corrections & lists"),
                ("high", "High", "+ tighter wording"),
                ("custom", "Custom", "Your own prompt"),
            ],
            &now,
            on,
            |s, level, tx| {
                let prompt = s.custom_prompt_input.text.trim().to_owned();
                match (level, prompt.is_empty()) {
                    ("custom", true) => tx.focus_when_shown_and_reveal("set-custom-prompt", true),
                    ("custom", false) => save!(s, cleanup_custom_prompt: prompt),
                    // The prompt's words stay in the box below, ready to use again.
                    _ => save!(s, cleanup_level: level.to_owned(), cleanup_custom_prompt: String::new()),
                }
            },
        ))
        .below(kit.note(explained))
        .el();

    let thinking = s
        .set_deep
        .core_str("transcript_cleanup_reasoning")
        .to_owned();
    let mut efforts = vec![
        ("off", "Off"),
        ("low", "Low"),
        ("medium", "Medium"),
        ("high", "High"),
    ];
    match thinking.as_str() {
        "minimal" => efforts.insert(1, ("minimal", "Minimal")),
        "xhigh" => efforts.push(("xhigh", "Extra high")),
        "max" => efforts.push(("max", "Max")),
        "ultra" => efforts.push(("ultra", "Ultra")),
        _ => {}
    }

    let typed = s.custom_prompt_input.text.trim();
    let prompt = kit
        .tile(
            &icons::EDIT,
            "Custom prompt (optional)",
            "Replaces the level's instructions with your own. Learned rules still apply.",
        )
        .below(text_box(
            t,
            "set-custom-prompt",
            "Custom cleanup prompt",
            "Write your custom cleanup instructions…",
            &s.custom_prompt_input,
            96.0,
            |s| &mut s.custom_prompt_input,
        ))
        .below(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    pill_button(
                        t,
                        "set-prompt-save",
                        "Use this prompt",
                        None,
                        !typed.is_empty() && typed != st.cleanup_custom_prompt.trim(),
                    )
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        let prompt = s.custom_prompt_input.text.trim().to_owned();
                        save!(s, cleanup_custom_prompt: prompt);
                        s.toast("Saved cleanup prompt", ToastTone::Success, tx);
                    }),
                )
                .children((!st.cleanup_custom_prompt.trim().is_empty()).then(|| {
                    kit.button("set-prompt-remove", "Remove custom prompt", |s, _| {
                        save!(s, cleanup_custom_prompt: String::new());
                    })
                }))
                .child(
                    kit.note(if typed.is_empty() {
                        ""
                    } else if typed == st.cleanup_custom_prompt.trim() {
                        "In use."
                    } else {
                        "Not in use yet."
                    })
                    .grow(1.0)
                    .min_w(0.0),
                ),
        )
        .el();

    col()
        .child(
            kit.toggle(
                "set-ai-enable",
                &icons::SPARKLES,
                [
                    "Clean up transcripts with AI",
                    "Runs the selected language model on each dictated transcript after transcription, together with your learned rules. This is Standard cleanup on Quick Record. The provider's key lives under API keys.",
                ],
                on,
                |s, on| save!(s, cleanup_enabled: on),
            )
            .el(),
        )
        .child(levels)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_end()
                .child(
                    kit.group("Who runs AI cleanup", &agents_found(s))
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(kit.button("set-agents-look", "Look again", |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.action_library();
                    }
                })),
        )
        .child(writers(kit))
        .children(st.cleanup_installed_agent_id.is_none().then(|| cleanup_model(kit)))
        .child(
            kit.tile(
                &icons::SPARKLES,
                "Thinking level",
                "How much the model reasons before it rewrites. Higher is slower. Models without a matching level use the closest one they have.",
            )
            .below(kit.core_choice(
                "transcript_cleanup_reasoning",
                "Thinking level",
                &efforts,
                true,
            ))
            .el(),
        )
        .child(prompt)
        .child(settings::text_endpoints_card(s, t))
}

fn agents_found(s: &AppState) -> String {
    match s.installed_agents.iter().filter(|a| a.available).count() {
        0 => "No coding agents found on this computer.".into(),
        1 => "Found 1 coding agent on this computer.".into(),
        n => format!("Found {n} coding agents on this computer."),
    }
}

/// The cards for who rewrites each dictation.
fn writers(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let chosen = s.settings.cleanup_installed_agent_id.as_deref();
    let mut cards = if kit.wide { row() } else { col() }.w_full().gap(12.0);
    for (id, letters, tone) in [
        ("claude_code", "CC", Color::srgb(0xd97757)),
        ("codex", "Cx", t.green),
        ("opencode_cli", "OC", t.purple),
        ("api", "AI", t.accent),
    ] {
        let agent = s.installed_agents.iter().find(|a| a.id == id);
        let api = id == "api";
        let there = api || agent.is_some_and(|a| a.available);
        let signed_out = agent.is_some_and(|a| a.available && a.signed_in == Some(false));
        let on = if api {
            chosen.is_none()
        } else {
            chosen == Some(id)
        };
        let (state, fg, bg) = if api {
            ("Built in", t.accent_soft, t.tint)
        } else if signed_out {
            ("Sign in needed", t.amber_text, t.amber_wash)
        } else if there {
            ("Found", t.green_text, t.green_wash)
        } else {
            ("Not installed", t.muted, t.border)
        };
        let detail = if api {
            "The cleanup model below".to_owned()
        } else if signed_out {
            format!("Open {} once and sign in.", agent_name(id))
        } else if there {
            "Uses its own sign-in.".into()
        } else {
            "Install it, then look again.".into()
        };
        let card = col()
            .key(format!("set-writer-{id}"))
            .role("radio")
            .label(if api {
                "API / local model"
            } else {
                agent_name(id)
            })
            .checked(on)
            .flex_basis(0.0)
            .grow(1.0)
            .min_w(0.0)
            .px(13.0)
            .py(12.0)
            .gap(9.0)
            .radius(12.0)
            .fill(if on {
                blend(t.surface, t.accent, 0.12)
            } else if there {
                t.surface
            } else {
                t.sunken
            })
            .border(
                if on { 2.0 } else { 1.0 },
                if on { t.accent } else { t.border },
            )
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        el().size(32.0, 32.0)
                            .center()
                            .radius(8.0)
                            .fill(blend(t.surface, tone, 0.2))
                            .border(1.0, blend(t.surface, tone, 0.45))
                            .child(text(letters).font(font(13.0, 700.0).lh(17.0)).color(tone)),
                    )
                    .child(badge(state, fg, bg)),
            )
            .child(
                text(if api {
                    "API / local model"
                } else {
                    agent_name(id)
                })
                .font(font(14.0, 650.0).lh(18.0))
                .color(if there { t.text } else { t.muted }),
            )
            .child(
                text(detail)
                    .font(font(12.0, 420.0).lh(16.0))
                    .color(t.muted)
                    .wrap()
                    .w_full(),
            );
        cards = cards.child(if there {
            card.focusable(true)
                .cursor(Cursor::Pointer)
                .hover_border(if on { t.accent } else { t.off })
                .focus_ring(2.0, 1.0, t.focus_ring_color())
                .on_press(move |s: &mut AppState| choose_writer(s, id))
        } else {
            card.disabled(true)
        });
    }
    cards
}

fn choose_writer(s: &mut AppState, id: &'static str) {
    let api = id == "api";
    if api == s.settings.cleanup_installed_agent_id.is_none()
        && (api || s.settings.cleanup_installed_agent_id.as_deref() == Some(id))
    {
        return;
    }
    let provider = if api {
        let last = s.settings.cleanup_endpoint_provider.clone();
        if last.is_empty() {
            "openai".to_owned()
        } else {
            last
        }
    } else {
        "installed-agent".to_owned()
    };
    let model = if api {
        remembered_model(s, &provider)
    } else {
        String::new()
    };
    if let Some(b) = s.backend.clone() {
        s.set_deep.cleanup_runner_busy = true;
        b.apply_cleanup_runner(provider, model, (!api).then(|| id.to_owned()), false);
    } else {
        s.settings.cleanup_installed_agent_id = (!api).then(|| id.to_owned());
    }
}

/// The model last used with `provider`, so going back to it doesn't start over.
fn remembered_model(s: &AppState, provider: &str) -> String {
    let st = &s.settings;
    if st.cleanup_endpoint_provider == provider && !st.cleanup_model.is_empty() {
        return st.cleanup_model.clone();
    }
    st.cleanup_model_memory
        .get(provider)
        .cloned()
        .unwrap_or_default()
}

fn cleanup_model(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let staged = s.set_deep.staged_cleanup_provider.to_lowercase();
    let mut endpoints: Vec<(String, String)> = PROVIDERS
        .iter()
        .map(|(id, name)| ((*id).to_owned(), (*name).to_owned()))
        .collect();
    for own in &s.set_deep.text_endpoints {
        match endpoints.iter_mut().find(|(id, _)| *id == own.id) {
            Some(known) => known.1 = own.name.clone(),
            None => endpoints.push((own.id.clone(), own.name.clone())),
        }
    }
    if !endpoints.iter().any(|(id, _)| *id == staged) {
        endpoints.push((staged.clone(), staged.clone()));
    }
    let keyless = s
        .api_keys
        .iter()
        .find(|key| key.provider.eq_ignore_ascii_case(&staged))
        .is_some_and(|key| !key.configured);
    let changed = staged != s.settings.cleanup_provider.to_lowercase()
        || s.set_deep.staged_cleanup_model.text.trim() != s.settings.cleanup_model;
    let mut tile = kit
        .tile(
            &icons::CPU,
            "Cleanup model",
            "The provider and model that rewrite each dictation. Cleanup profiles use it too. The provider's key lives under API keys.",
        )
        .below(kit.field(
            "Endpoint",
            kit.choice_of("set-cleanup-endpoint", "Endpoint", endpoints, &staged, true, |s, id| {
                let model = remembered_model(s, id);
                s.set_deep.staged_cleanup_provider = id.to_owned();
                s.set_deep.staged_cleanup_agent_id = None;
                s.set_deep.staged_cleanup_model = TextEdit::new(&model);
                s.api_key_provider = id.to_owned();
            }),
        ));
    if keyless {
        tile = tile.below(
            row()
                .w_full()
                .gap(7.0)
                .center_y()
                .child(icon(&icons::WARNING, 14.0).color(t.amber_text))
                .child(
                    text("This provider needs an API key.")
                        .font(font(12.0, 600.0).lh(16.0))
                        .color(t.amber_text),
                )
                .child(
                    link_button(t, "set-cleanup-key", "Add it")
                        .on_press(|s: &mut AppState| settings::open_page(s, SettingsPage::ApiKeys)),
                ),
        );
    }
    tile.below(
        row()
            .w_full()
            .gap(8.0)
            .items_end()
            .child(kit.field(
                "Model",
                single_line_input(
                    t,
                    "cr-model-in",
                    "The model's id, such as gpt-4o-mini",
                    &s.set_deep.staged_cleanup_model,
                    |s| &mut s.set_deep.staged_cleanup_model,
                ),
            ))
            .child(
                pill_button(
                    t,
                    "cr-apply-btn",
                    if s.set_deep.cleanup_runner_busy {
                        "Saving…"
                    } else {
                        "Use"
                    },
                    None,
                    changed,
                )
                .h(36.0)
                .on_press(|s: &mut AppState| {
                    let provider = s.set_deep.staged_cleanup_provider.clone();
                    let model = s.set_deep.staged_cleanup_model.text.trim().to_owned();
                    if let Some(b) = s.backend.clone() {
                        s.set_deep.cleanup_runner_busy = true;
                        b.apply_cleanup_runner(provider, model, None, false);
                    } else {
                        save!(s, cleanup_provider: provider, cleanup_model: model);
                    }
                }),
            ),
    )
    .el()
}

fn walkthroughs(kit: &Kit) -> El {
    let (s, t, st) = (kit.s, kit.t, &kit.s.settings);
    let writes = st.walkthrough_ai_writeup;
    let writer = s.set_deep.core_str("walkthrough_write_up_agent");
    let agents: Vec<(String, String)> = ["claude_code", "codex", "opencode_cli"]
        .into_iter()
        .map(|id| {
            let there = s.installed_agents.iter().any(|a| a.id == id && a.available);
            let name = agent_name(id);
            let label = if there {
                name.to_owned()
            } else {
                format!("{name} (not installed)")
            };
            (id.to_owned(), label)
        })
        .collect();
    let title = &s.set_deep.walkthrough_title_input;
    let instructions = &s.set_deep.walkthrough_instructions_input;
    let title_changed = title.text.trim() != s.set_deep.core_str("walkthrough_title");
    let told_changed =
        instructions.text.trim() != s.set_deep.core_str("walkthrough_write_up_instructions");
    col()
        .child(kit.group("Shortcuts", ""))
        .child(kit.shortcut_tile(
            &icons::KEYBOARD,
            "pasteWalkthroughHotkey",
            "Paste latest walkthrough",
            "Paste the newest completed walkthrough's PDF, then its agent instructions. Click your chat's message box first. The message stays unsent.",
            &st.paste_walkthrough_hotkey,
        ))
        .child(kit.shortcut_tile(
            &icons::KEYBOARD,
            "walkthroughHotkey",
            "Walkthrough",
            "Talk while you take screenshots. Press again to finish the document and deliver it using your walkthrough copy settings.",
            &st.walkthrough_hotkey,
        ))
        .child(kit.shortcut_tile(
            &icons::KEYBOARD,
            "screenshotHotkey",
            "Screenshot",
            "Freeze the screen and mark it up. During a walkthrough it joins the walkthrough; otherwise it's copied.",
            &st.screenshot_hotkey,
        ))
        .child(kit.group("Copy", ""))
        .child(
            kit.tile(
                &icons::COPY,
                "Default copy",
                "What happens when a walkthrough finishes. PDF copy (the default) copies the file to paste or attach. Agent with Auto-paste on pastes the PDF, then instructions to carry out the work, into your focused chat; the message stays unsent. PDF and Markdown copy puts both on the clipboard; the receiving app chooses which to use.",
            )
            .below(kit.choice(
                "set-walkthrough_copy_format",
                "Default copy",
                &[
                    ("pdf", "PDF copy"),
                    ("agent_task", "Agent (PDF + instructions)"),
                    ("both", "PDF and Markdown copy"),
                    ("agent", "Markdown copy"),
                    ("word", "Word document copy"),
                ],
                copy_format(s),
                true,
                |s, format| save!(s, walkthrough_default_export: format.to_owned()),
            ))
            .el(),
        )
        .child(kit.group(
            "Document",
            "How the PDF and Markdown look. Your words and screenshots are always included; changes apply to the next walkthrough.",
        ))
        .child(kit.pair(
            kit.tile(
                &icons::TYPE_TEXT,
                "Title",
                "The heading at the top of the document. Leave it empty for none.",
            )
            .below(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        single_line_input(t, "set-wt-title", "No title", title, |s| {
                            &mut s.set_deep.walkthrough_title_input
                        })
                        .grow(1.0)
                        .min_w(0.0),
                    )
                    .children(title_changed.then(|| {
                        kit.button("set-wt-title-save", "Save", |s, _| {
                            let title = s.set_deep.walkthrough_title_input.text.trim().to_owned();
                            s.save_core("walkthrough_title", title);
                        })
                        .h(36.0)
                    })),
            ),
            kit.tile(
                &icons::FILE_TEXT,
                "Paper size",
                "The PDF and Word document's page size. The Markdown copy has no pages.",
            )
            .below(kit.core_choice(
                "walkthrough_page_size",
                "Paper size",
                &[
                    ("auto", "Automatic (Letter or A4 for your region)"),
                    ("letter", "Letter"),
                    ("a4", "A4"),
                ],
                true,
            )),
        ))
        .child(kit.pair(
            kit.core_toggle(
                "walkthrough_show_details",
                &icons::CLOCK,
                [
                    "Date, length and screenshot count",
                    "A line under the title, such as “Tue, Oct 20, 2026, 2:32 PM · 2:16 of speech · 3 screenshots”.",
                ],
            ),
            kit.core_toggle(
                "walkthrough_show_about",
                &icons::BOOK,
                [
                    "How to read it",
                    "A note saying the document is spoken notes with screenshots, each screenshot right after the words about it. It helps an agent that reads the document follow it.",
                ],
            ),
        ))
        .child(
            kit.core_toggle(
                "walkthrough_show_captions",
                &icons::CAMERA,
                [
                    "Screenshot captions",
                    "“Screenshot 2 · 1:12” under each screenshot: its number and when you took it.",
                ],
            )
            .el(),
        )
        .child(kit.group("Screenshots", ""))
        .child(kit.pair(
            kit.core_toggle(
                "snap_to_edges",
                &icons::MAGNET,
                ["Snap to edges", "Lines a selection up with the windows and buttons near it."],
            ),
            kit.core_toggle(
                "snap_box_infill",
                &icons::PAINT_BUCKET,
                ["Fill boxes", "Tints the inside of the boxes you draw on a screenshot."],
            ),
        ))
        .child(kit.pair(
            kit.tile(
                &icons::EYE_OFF,
                "Redact with",
                "How the Redact tool covers what's under it. It can't be undone in a saved picture.",
            )
            .below(kit.core_choice(
                "snap_redact_style",
                "Redact with",
                &[("blackout", "Solid black"), ("blur", "Blur"), ("pixelate", "Pixelate")],
                true,
            )),
            kit.core_toggle(
                "walkthrough_minimize_to_tray",
                &icons::TO_TRAY,
                [
                    "Hide the window while capturing",
                    "Tucks RustyWhisper into the tray when a walkthrough starts.",
                ],
            ),
        ))
        .child(kit.group(
            "AI write-up",
            "Optional. Your words and screenshots stay as spoken unless you turn this on.",
        ))
        .child(
            kit.toggle(
                "set-wt-ai",
                &icons::WAND_SPARKLES,
                [
                    "Write it up with an AI agent",
                    "When a walkthrough finishes, your coding agent lays out a cleaner document from your words and screenshots, then delivers it using your walkthrough copy settings. It uses your own plan and usually takes under a minute. The as-spoken PDF is kept beside it.",
                ],
                writes,
                |s, on| save!(s, walkthrough_ai_writeup: on),
            )
            .el(),
        )
        .child(
            kit.tile(
                &icons::TERMINAL,
                "Agent",
                "Claude Code reads the walkthrough's PDF and can open only that folder. Codex and OpenCode open no files: they're sent the words and screenshots, so their model must take images.",
            )
            .enabled(writes)
            .below(kit.choice_of(
                "set-walkthrough_write_up_agent",
                "Agent",
                agents,
                writer,
                writes,
                |s, id| s.save_core("walkthrough_write_up_agent", id),
            ))
            .el(),
        )
        .child({
            let tile = kit
                .tile(
                    &icons::EDIT,
                    "Instructions",
                    "What to make of your words and screenshots. While it's empty, RustyWhisper asks for a simple, good-looking document.",
                )
                .enabled(writes);
            if writes {
                tile.below(text_box(
                    t,
                    "set-wt-instructions",
                    "Write-up instructions",
                    "Such as: Give it a short title. Tidy my wording into clear steps, and put each screenshot where it helps most.",
                    instructions,
                    84.0,
                    |s| &mut s.set_deep.walkthrough_instructions_input,
                ))
                .below(row().child(
                    pill_button(t, "set-wt-instructions-save", "Save instructions", None, told_changed)
                        .on_press(|s: &mut AppState| {
                            let told =
                                s.set_deep.walkthrough_instructions_input.text.trim().to_owned();
                            s.save_core("walkthrough_write_up_instructions", told);
                        }),
                ))
                .el()
            } else {
                tile.el()
            }
        })
        .child(
            kit.core_toggle(
                "walkthrough_write_up_notes",
                &icons::MESSAGE,
                [
                    "Follow notes left for the agent",
                    "While you talk, speak to the agent, such as “note for the agent: make the text purple”. It follows the note instead of writing it into the document. Notes can change only what the write-up says and how it looks.",
                ],
            )
            .enabled(writes)
            .el(),
        )
}

fn copy_format(s: &AppState) -> &str {
    match s.settings.walkthrough_default_export.as_str() {
        "docx" => "word",
        "markdown" => "agent",
        other => other,
    }
}

// -----------------------------------------------------------------------------
// Personalize
// -----------------------------------------------------------------------------

fn dictionary(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    col()
        .children((!s.settings.cleanup_enabled).then(|| {
            cleanup_off(
                kit,
                "Engines that can't listen for your words only get Sounds like spellings fixed. AI cleanup uses your words too.",
            )
        }))
        .child(settings::dictionary_tab_view(s, t))
        .child(kit.group("How your dictionary is used", ""))
        .child(
            kit.core_toggle(
                "dictionary_steer_recognition",
                &icons::MIC,
                [
                    "Steer the speech model",
                    "Sends up to 50 words, starred ones first, as hints to engines that take them.",
                ],
            )
            .el(),
        )
        .child(
            kit.core_toggle(
                "dictionary_learn_enabled",
                &icons::WAND_SPARKLES,
                [
                    "Learn from my corrections",
                    "Picks up the names and spellings you fix after pasting. Needs Read text near the cursor, on Windows for now.",
                ],
            )
            .below(
                row()
                    .gap(8.0)
                    .child(kit.button("dict-keep-learned", "Keep learned words", |s, _| {
                        if let Some(b) = s.backend.clone() {
                            b.keep_dictionary_corrections();
                        }
                    }))
                    .child(kit.button("dict-apply-spelling", "Apply spelling rules", |s, _| {
                        if let Some(b) = s.backend.clone() {
                            b.apply_dictionary_spelling_rules(true);
                        }
                    })),
            )
            .el(),
        )
}

fn styles(kit: &Kit) -> El {
    let (s, t, st) = (kit.s, kit.t, &kit.s.settings);
    let aware = s.set_deep.core_on("app_context_enabled");
    let reads = cfg!(windows) || s.backend.is_none();
    let on = aware && st.cleanup_enabled;
    let tones_on = on && s.set_deep.core_on("app_styles_enabled");
    let tones = s.set_deep.core_value("app_style_tones");
    let tone_tile = |category: &'static str, mark, title: &str, apps: &str, examples: [&str; 3]| {
        let tone = tones
            .get(category)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("formal");
        let example = examples[match tone {
            "casual" => 1,
            "very_casual" => 2,
            _ => 0,
        }];
        kit.tile(mark, title, apps)
            .enabled(tones_on)
            .below(kit.options(
                &format!("set-tone-{category}"),
                &[
                    ("formal", "Formal", ""),
                    ("casual", "Casual", ""),
                    ("very_casual", "Very casual", ""),
                ],
                tone,
                tones_on,
                move |s, tone, _| {
                    let mut tones = s
                        .set_deep
                        .core_value("app_style_tones")
                        .as_object()
                        .cloned()
                        .unwrap_or_default();
                    tones.insert(category.into(), tone.into());
                    s.save_core("app_style_tones", tones);
                },
            ))
            .below(
                el().w_full()
                    .px(12.0)
                    .py(8.0)
                    .radius(8.0)
                    .border(1.0, t.border)
                    .child(
                        text(example.to_owned())
                            .font(font(13.0, 440.0).lh(18.0))
                            .color(if tones_on { t.body } else { t.faint })
                            .wrap()
                            .w_full(),
                    ),
            )
    };
    let skipped = core_list(s, "app_context_excluded_apps");
    let mut chips = row().w_full().gap(6.0).flex_wrap();
    for app in &skipped {
        let rest: Vec<String> = skipped
            .iter()
            .filter(|other| *other != app)
            .cloned()
            .collect();
        chips = chips.child(
            row()
                .h(28.0)
                .pl(11.0)
                .pr(4.0)
                .gap(4.0)
                .center_y()
                .radius(14.0)
                .fill(t.field)
                .border(1.0, t.border_strong)
                .child(
                    text(app.clone())
                        .font(font(12.0, 500.0).lh(16.0))
                        .color(t.body),
                )
                .child(
                    icon_button(
                        t,
                        format!("set-skip-drop-{app}"),
                        format!("Remove {app}"),
                        &icons::X,
                        t.muted,
                        20.0,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.save_core("app_context_excluded_apps", rest.clone());
                    }),
                ),
        );
    }
    col()
        .child(kit.group("App awareness", ""))
        .child(kit.pair(
            kit.core_toggle(
                "app_context_enabled",
                &icons::LAYOUT_GRID,
                [
                    "Know which app I'm dictating into",
                    "Notices the app you're dictating into, like Outlook or Slack, so your style can fit it. Checked on this computer; nothing is sent anywhere.",
                ],
            ),
            kit.core_toggle(
                "app_context_read_text",
                &icons::TYPE_TEXT,
                [
                    "Read text near the cursor",
                    if reads {
                        "Reads a little of the text around your cursor, so dictation continues your sentence and spells names the way they're already written."
                    } else {
                        "Works on Windows for now. Here, RustyWhisper only knows which app you're in."
                    },
                ],
            )
            .enabled(aware && reads),
        ))
        .child(
            kit.tile(
                &icons::SHIELD,
                "Never read from",
                "Apps whose text is never read, not even by Command Mode. Password fields, terminals and RustyWhisper itself are always skipped.",
            )
            .below(if skipped.is_empty() {
                kit.note("No apps excluded.")
            } else {
                chips
            })
            .below(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        single_line_input(
                            t,
                            "set-skip-app",
                            "App to skip",
                            &s.set_deep.excluded_app_input,
                            |s| &mut s.set_deep.excluded_app_input,
                        )
                        .grow(1.0)
                        .min_w(0.0),
                    )
                    .child(
                        kit.button("set-skip-add", "Add", |s, _| {
                            let app = s.set_deep.excluded_app_input.text.trim().to_owned();
                            let mut apps = core_list(s, "app_context_excluded_apps");
                            let known = apps.iter().any(|a| a.eq_ignore_ascii_case(&app));
                            if !app.is_empty() && !known {
                                apps.push(app);
                                s.save_core("app_context_excluded_apps", apps);
                            }
                            s.set_deep.excluded_app_input = TextEdit::new("");
                        })
                        .h(36.0),
                    ),
            )
            .el(),
        )
        .child(kit.group("Styles", ""))
        .children((!st.cleanup_enabled).then(|| {
            cleanup_off(
                kit,
                "Styles change how AI cleanup writes, so they only apply while it's on.",
            )
        }))
        .child(
            kit.core_toggle(
                "app_styles_enabled",
                &icons::PALETTE,
                [
                    "Match tone to each app",
                    "Writes in a tone that fits where you are: polished for email, relaxed for chat. A cleanup profile you pick still comes first.",
                ],
            )
            .enabled(on)
            .el(),
        )
        .child(kit.pair(
            tone_tile(
                "email",
                &icons::MAIL,
                "Email",
                "Outlook, Gmail, Mail, Thunderbird and more.",
                [
                    "Hi Sam, thanks for the notes. I'll send the draft by Friday.",
                    "Hi Sam, thanks for the notes! I'll send the draft by Friday",
                    "hey sam, thanks for the notes, i'll send the draft by friday",
                ],
            ),
            tone_tile(
                "work",
                &icons::LAYOUT_GRID,
                "Work messages",
                "Slack, Teams, Google Chat, Zoom and more.",
                [
                    "The build is fixed. I'll deploy it after lunch.",
                    "The build is fixed, I'll deploy it after lunch",
                    "build's fixed, deploying after lunch",
                ],
            ),
        ))
        .child(kit.pair(
            tone_tile(
                "personal",
                &icons::MESSAGE,
                "Personal messages",
                "WhatsApp, Messages, Telegram, Discord and more.",
                [
                    "Are you free for dinner on Saturday? It's my treat.",
                    "Are you free for dinner on Saturday? My treat",
                    "free for dinner saturday? my treat",
                ],
            ),
            tone_tile(
                "other",
                &icons::FILE_TEXT,
                "Other",
                "Everything else, like Word, Notion, Google Docs and VS Code.",
                [
                    "Remember to water the plants before we leave.",
                    "Remember to water the plants before we leave",
                    "water the plants before we leave",
                ],
            ),
        ))
        .child(settings::app_styles_tab_view(s, t))
}

fn commands(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let mut own = col().w_full().gap(8.0);
    let with_keys = s.profiles.iter().filter(|p| !p.hotkey.is_empty());
    for profile in with_keys.clone() {
        own = own.child(
            kit.tile(&icons::KEYBOARD, profile.name.clone(), "")
                .plain()
                .side(settings::binding_shortcut(
                    kit,
                    settings::Bound::Profile(profile),
                ))
                .el(),
        );
    }
    col()
        .child(kit.pair(
            kit.tile(
                &icons::WAND_SPARKLES,
                "Command Mode",
                "Select text anywhere, use the shortcut, and say how to change it. The rewrite replaces your selection.",
            )
            .below(kit.shortcut(
                "commandModeHotkey",
                "Command Mode",
                &s.settings.command_mode_hotkey,
            ))
            .below(kit.note("Press the shortcut, speak, then press it again.")),
            kit.core_toggle(
                "command_mode_insert_without_selection",
                &icons::TEXT_PLUS,
                [
                    "Write new text when nothing is selected",
                    "Say what to write, like “a short thank-you note”, and it's added at the cursor.",
                ],
            ),
        ))
        .child(kit.note("Text you rewrite goes to your AI cleanup model and is saved in History, with the original kept alongside it."))
        .child(kit.group(
            "Transforms",
            "Saved rewrites for selected text. Give one a shortcut to use it in any app.",
        ))
        .child(settings_automate::transforms_panel(s, t))
        .child(kit.group(
            "Profile shortcuts",
            "Profiles record with their own shortcuts and format what you say.",
        ))
        .child(if with_keys.count() == 0 {
            row()
                .gap(6.0)
                .center_y()
                .child(kit.note("No profile has a shortcut yet.").grow(1.0))
                .child(kit.go("set-open-profiles", "Open Profiles", SettingsPage::Profiles))
        } else {
            own
        })
}

// -----------------------------------------------------------------------------
// Automate
// -----------------------------------------------------------------------------

fn actions(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let routes = s.set_deep.core_on("voice_routing_enabled");
    let state = s
        .quick_extra
        .voice_routing
        .as_ref()
        .map(|r| r.message.as_str())
        .filter(|message| routes && !message.is_empty());
    col()
        .child(settings_automate::actions_tab_view(s, t))
        .child(kit.pair(
            kit.core_toggle(
                "voice_routing_enabled",
                &icons::AUDIO_LINES,
                [
                    "Route by voice",
                    "Say an action's name first, like “Claude, …”, and your words go to it.",
                ],
            ),
            kit.core_toggle(
                "voice_routing_confirm_on_dictation",
                &icons::MIC,
                [
                    "Also listen to normal dictations",
                    "A normal dictation that starts with an action's name offers to go to that action. You confirm before anything is sent.",
                ],
            )
            .enabled(routes),
        ))
        .children(state.map(|message| kit.note(message.to_owned())))
        .child(kit.shortcut_tile(
            &icons::KEYBOARD,
            "routeByVoiceHotkey",
            "Route by voice shortcut",
            "Record, then send your words to the action they name, or paste them as usual.",
            &s.settings.route_by_voice_hotkey,
        ))
        .child(kit.note("Everything you record with the Route by voice shortcut is given to the Fast judgments judge to choose the action."))
}

/// The preferences a connected assistant may change, one switch each.
fn writable_preferences(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let readable = s.set_deep.core_on("mcp_settings_access");
    let granted = s.set_deep.core_value("mcp_writable_settings");
    let mut list = col().w_full().gap(8.0);
    for control in ow_core::mcp_preferences::CONTROLS.iter() {
        let key = control.key.as_str();
        let on = granted
            .get(key)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or_default();
        list = list.child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(
                    text(control.label.clone())
                        .font(font(13.0, 450.0).lh(18.0))
                        .color(if readable { t.text } else { t.faint })
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(small_switch(
                    t,
                    format!("set-mcp-write-{key}"),
                    control.label.clone(),
                    on,
                    move |s, _| {
                        let change = serde_json::json!({ key: !on });
                        // Only this one is sent, so a permission removed elsewhere stays removed.
                        if let Some(b) = s.backend.clone() {
                            b.patch_core(serde_json::Map::from_iter([(
                                "mcp_writable_settings".to_owned(),
                                change,
                            )]));
                        } else {
                            s.save_core("mcp_writable_settings", change);
                        }
                    },
                )),
        );
    }
    kit.tile(
        &icons::SLIDERS_HORIZONTAL,
        "Settings an assistant may change",
        "Off for each one until you allow it. Needs Read app preferences above.",
    )
    .enabled(readable)
    .below(list)
    .el()
}

// -----------------------------------------------------------------------------
// Models & storage
// -----------------------------------------------------------------------------

fn models(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let installed: Vec<_> = s.models.iter().filter(|m| m.installed).collect();
    let mb: u64 = installed.iter().map(|m| m.size_mb).sum();
    col()
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    kit.note(format!(
                        "{} of {} speech models · {:.1} GB used",
                        installed.len(),
                        s.models.len(),
                        mb as f64 / 1024.0
                    ))
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(kit.button("set-reload-rt", "Reload engine", |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.reload_runtime();
                    }
                }))
                .child(kit.button("set-models-folder", "Open folder", |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.open_models_folder();
                    }
                })),
        )
        .child(settings::speech_models_card(s, t))
        .child(settings::custom_speech_models_card(s, t))
        .child(settings::components_manager_card(s, t))
        .child(
            kit.tile(
                &icons::DOWNLOAD,
                "When a model is missing from this computer",
                "RustyWhisper downloads models from Hugging Face.",
            )
            .below(kit.choice(
                "set-hf-policy",
                "When a model is missing",
                &[
                    ("ask", "Ask before downloading"),
                    ("always", "Always allow downloads"),
                    ("offline", "Never connect (fully offline)"),
                ],
                &s.settings.hf_access_policy,
                true,
                |s, policy| save!(s, hf_access_policy: policy.to_owned()),
            ))
            .el(),
        )
}

fn host_mode(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    if s.client_only {
        return col().child(
            kit.note("This edition uses another computer's engine, so it can't be a host."),
        );
    }
    let sharing = s
        .remote_status
        .as_ref()
        .is_some_and(|remote| remote.host_mode_enabled);
    let clients = s
        .remote_status
        .as_ref()
        .map_or(0, |remote| remote.connected_clients.len());
    col()
        .child(
            kit.toggle(
                "set-remote-host",
                &icons::SERVER,
                [
                    "Share this computer",
                    "Let paired computers use this computer's speech engine and storage.",
                ],
                sharing,
                |s, on| {
                    if let Some(b) = s.backend.clone() {
                        b.set_remote_host_mode(on);
                    }
                },
            )
            .below(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(kit.button("set-host-dashboard", "Host dashboard", |s, _| {
                        s.settings_open = false;
                        s.switch_window_mode(crate::app_models::WindowMode::Host);
                    }))
                    .child(kit.go(
                        "set-host-sharing",
                        "Sharing & AI settings",
                        SettingsPage::RemoteEngine,
                    ))
                    .child(kit.note(match clients {
                        0 => "No computers connected.".to_owned(),
                        1 => "1 computer connected.".to_owned(),
                        n => format!("{n} computers connected."),
                    })),
            )
            .el(),
        )
        .child(
            kit.core_toggle(
                "remote_host_hide_stats_names",
                &icons::EYE_OFF,
                [
                    "Hide device names in shared stats",
                    "Show numbered labels for other devices in Connected host stats. Names stay visible on this host.",
                ],
            )
            .el(),
        )
        .child(remote_panels::host_storage_and_folders_section(s, t, "set-host"))
}

// -----------------------------------------------------------------------------
// App
// -----------------------------------------------------------------------------

fn general(kit: &Kit) -> El {
    let st = &kit.s.settings;
    col()
        .child(kit.group("Output", ""))
        .child(kit.pair(
            kit.toggle(
                "set-autopaste",
                &icons::TEXT_PLUS,
                [
                    "Paste into the active window",
                    "Types a dictated transcript into whichever window has focus, pasting it through the clipboard. Uploaded file results stay in the window with their own Copy buttons.",
                ],
                st.auto_paste,
                |s, on| save!(s, auto_paste: on),
            ),
            kit.toggle(
                "set-restore-clip",
                &icons::UNDO,
                [
                    "Restore the clipboard after pasting",
                    "Puts back what you had copied once a paste lands, including Command Mode rewrites. Turn off to keep the pasted text on the clipboard.",
                ],
                st.restore_clipboard,
                |s, on| save!(s, restore_clipboard: on),
            ),
        ))
        .child(
            kit.toggle(
                "set-copy-clip",
                &icons::COPY,
                [
                    "Copy to the clipboard",
                    "Keeps the transcript on the clipboard when auto-paste is off or unavailable.",
                ],
                st.copy_to_clipboard,
                |s, on| save!(s, copy_to_clipboard: on),
            )
            .el(),
        )
        .child(kit.group("Window", ""))
        .child(kit.pair(
            kit.toggle(
                "set-tray",
                &icons::TO_TRAY,
                [
                    "Minimize to the system tray on close",
                    "Keeps hotkeys available after you close the window.",
                ],
                st.minimize_to_tray,
                |s, on| save!(s, minimize_to_tray: on),
            ),
            kit.toggle(
                "set-login",
                &icons::MONITOR,
                ["Launch at login", "Starts RustyWhisper when you sign in."],
                st.launch_at_login,
                |s, on| save!(s, launch_at_login: on),
            ),
        ))
        .child(kit.group("Updates", ""))
        .child(kit.pair(
            kit.toggle(
                "set-upd-auto",
                &icons::DOWNLOAD,
                [
                    "Check for updates automatically",
                    "Asks GitHub for the latest release when RustyWhisper starts and while it runs. No account or device ID is sent. Nothing is installed without your approval.",
                ],
                st.check_for_updates,
                |s, on| save!(s, check_for_updates: on),
            ),
            kit.toggle(
                "set-upd-notify",
                &icons::MESSAGE,
                [
                    "Notify me about updates",
                    "Shows an Update button when a newer release is found. Requires automatic checks.",
                ],
                st.notify_updates,
                |s, on| save!(s, notify_updates: on),
            )
            .enabled(st.check_for_updates),
        ))
        .child(kit.pair(
            kit.toggle(
                "set-upd-restart",
                &icons::REFRESH,
                [
                    "Ask me to restart after an update",
                    "When RustyWhisper is updated while it is running, offers to restart so the update finishes.",
                ],
                st.update_restart_prompt_enabled,
                |s, on| save!(s, update_restart_prompt_enabled: on),
            ),
            kit.toggle(
                "set-upd-beta",
                &icons::SPARKLES,
                [
                    "Get beta updates",
                    "Also offers test releases before everyone else gets them. Turning this off never downgrades: you keep the beta until a newer regular release is out.",
                ],
                st.beta_channel,
                |s, on| save!(s, beta_channel: on),
            ),
        ))
        .child(
            row()
                .gap(8.0)
                .child(kit.button(
                    "set-check-upd",
                    if kit.s.update_checking { "Checking…" } else { "Check now" },
                    |s, _| s.check_for_updates(),
                ))
                .child(kit.button("set-open-upd-modal", "Update details", |s, _| {
                    s.update_modal.open = true;
                })),
        )
}

/// Each look's line in the picker. `ALL_LOOKS` has the names.
const LOOK_WORDS: [(&str, &str, &str); 11] = [
    ("ribbon", "Ribbon", "A glowing trace of your voice"),
    ("bars", "Bars", "A scrolling level meter"),
    ("wave", "Mirror wave", "Your voice's outline, mirrored"),
    ("aurora", "Aurora", "Flowing waves"),
    ("pulse", "Pulse", "A ring that swells and ripples"),
    ("dots", "Dots", "Dots that ripple as you speak"),
    ("baitball", "Bait ball", "A spinning school lifts the swell"),
    ("fish", "Real fish", "Fish school under the waves"),
    ("glow", "Deep-sea glow", "Glowing fish in the deep"),
    ("fizz", "Fizz", "Glasses filling with fizz"),
    ("legacy", "Classic", "The original particles"),
];

fn appearance(kit: &Kit) -> El {
    let (t, st) = (kit.t, &kit.s.settings);
    let accent = st.accent_color.trim().to_lowercase();
    let mut accents = row().w_full().gap(8.0).flex_wrap();
    for &(key, name, hex) in crate::theme::ACCENT_PRESETS {
        let on = accent == key || (accent.is_empty() && key == "blue");
        accents = accents.child(
            row()
                .key(format!("set-accent-{key}"))
                .role("radio")
                .label(format!("Accent {name}"))
                .checked(on)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .h(32.0)
                .px(11.0)
                .gap(7.0)
                .center_y()
                .radius(8.0)
                .fill(if on { t.tint } else { t.field })
                .border(1.0, if on { t.accent } else { t.border_strong })
                .hover_border(if on { t.accent } else { t.off })
                .focus_ring(2.0, 1.0, t.focus_ring_color())
                .on_press(move |s: &mut AppState| save!(s, accent_color: key.to_owned()))
                .child(el().size(12.0, 12.0).radius(6.0).fill(Color::srgb(hex)))
                .child(text(name).font(font(12.0, 600.0).lh(16.0)).color(if on {
                    t.text
                } else {
                    t.body
                })),
        );
    }
    let size = st.font_scale.to_string();
    let layout = if st.preview_layout == "bottom_bar" {
        "bottom_bar"
    } else {
        "floating_card"
    };
    col()
        .child(kit.group("Theme and text", ""))
        .child(kit.pair(
            kit.tile(
                &icons::PALETTE,
                "Theme",
                "Dark, light, or match your operating system.",
            )
            .below(kit.choice(
                "set-theme",
                "Theme",
                &[
                    ("dark", "Dark"),
                    ("light", "Light"),
                    ("system", "Match system"),
                    ("omarchy", "Omarchy desktop"),
                ],
                &st.theme_mode,
                true,
                |s, mode| save!(s, theme_mode: mode.to_owned()),
            )),
            kit.tile(
                &icons::TYPE_TEXT,
                "Font size",
                "Text size in windows and dialogs. The live preview has its own size below.",
            )
            .below(kit.choice(
                "set-font-scale",
                "Font size",
                &[
                    ("90", "Small"),
                    ("100", "Default"),
                    ("115", "Large"),
                    ("130", "Extra large"),
                ],
                &size,
                true,
                |s, scale| {
                    if let Ok(scale) = scale.parse::<u16>() {
                        s.settings.font_scale = scale;
                        save!(s, font_scale: scale);
                    }
                },
            )),
        ))
        .child(
            kit.tile(
                &icons::PAINT_BUCKET,
                "Accent color",
                "The color of buttons, switches and whatever is selected.",
            )
            .below(accents)
            .el(),
        )
        .child(kit.group("Overlay", ""))
        .child(overlay_tile(kit))
        .child(
            kit.tile(
                &icons::PALETTE,
                "Live preview layout",
                "Where the look goes once your words appear: shrunk into a header above them, or full size under them.",
            )
            .below(kit.options(
                "set-prev-layout",
                &[
                    ("floating_card", "Header", "Clock and a small meter above the words"),
                    ("bottom_bar", "Footer", "The full look under the words"),
                ],
                layout,
                true,
                |s, layout, _| {
                    s.settings.preview_layout = layout.to_owned();
                    save!(s, preview_layout: layout.to_owned());
                },
            ))
            .el(),
        )
        .child(
            kit.tile(
                &icons::TYPE_TEXT,
                "Live preview text size",
                "The words that appear near your pointer as you speak, when Real-time transcription preview is on under Recording.",
            )
            .side(kit.number(
                "set-prev-font",
                "Live preview text size in points",
                st.preview_font_size_pt.into(),
                (10..=48, 1),
                true,
                |s, size| {
                    let size = size as u16;
                    s.settings.preview_font_size_pt = size;
                    save!(s, preview_font_size_pt: size);
                },
            ))
            .el(),
        )
}

fn overlay_tile(kit: &Kit) -> El {
    let (s, t, st) = (kit.s, kit.t, &kit.s.settings);
    let hidden = st.overlay_look == "hidden";
    let now = crate::looks::look_key(s.look);
    let mut looks = col()
        .w_full()
        .padding(3.0)
        .gap(3.0)
        .radius(9.0)
        .fill(t.field)
        .border(1.0, t.border);
    let across = if kit.wide { 4 } else { 2 };
    for line in LOOK_WORDS.chunks(across) {
        let mut cells = row().w_full().gap(3.0);
        for &(key, name, words) in line {
            let on = !hidden && key == now;
            let lit = blend(t.field, t.accent, 0.22);
            cells = cells.child(
                col()
                    .key(format!("look-card-{key}"))
                    .role("radio")
                    .label(name)
                    .checked(on)
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .flex_basis(0.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .h(48.0)
                    .center()
                    .radius(7.0)
                    .fill(if on { lit } else { Color::TRANSPARENT })
                    .border(1.0, if on { t.accent } else { Color::TRANSPARENT })
                    .hover_fill(if on { lit } else { t.hover })
                    .focus_ring(2.0, 0.0, t.focus_ring_color())
                    .on_press(move |s: &mut AppState| {
                        s.look = ow_app::controller::parse_recording_overlay_look(key);
                        save!(s, overlay_look: key.to_owned());
                    })
                    .child(text(name).font(font(13.0, 600.0).lh(17.0)).color(if on {
                        t.accent_soft
                    } else {
                        t.text
                    }))
                    .child(
                        text(words)
                            .font(font(12.0, 420.0).lh(15.0))
                            .color(t.muted)
                            .truncate(),
                    ),
            );
        }
        for _ in line.len()..across {
            cells = cells.child(el().flex_basis(0.0).grow(1.0));
        }
        looks = looks.child(cells);
    }

    let labels = st.overlay_show_labels;
    let parts = st.overlay_label_parts.unwrap_or(UiOverlayLabelParts {
        dot: true,
        status: true,
        timer: true,
    });
    let part = |key: &'static str,
                name: &'static str,
                on: bool,
                flip: fn(&mut UiOverlayLabelParts)| {
        let on = labels && on;
        row()
            .w_full()
            .h(34.0)
            .gap(18.0)
            .center_y()
            .justify_between()
            .child(text(name).font(font(13.0, 450.0).lh(18.0)).color(t.text))
            .child(crate::widgets::switch(t, key, name, on, move |s, _| {
                let mut next = if labels {
                    parts
                } else {
                    // They were all hidden, so only the one switched on comes back.
                    UiOverlayLabelParts { dot: false, status: false, timer: false }
                };
                flip(&mut next);
                save!(s, overlay_label_parts: next, overlay_show_labels: next.dot || next.status || next.timer);
            }))
    };
    let mut under = row().gap(7.0).h(24.0).center();
    if labels {
        under = under
            .children(
                parts
                    .dot
                    .then(|| el().size(8.0, 8.0).radius(4.0).fill(t.red)),
            )
            .children(parts.status.then(|| {
                text("Recording")
                    .font(font(13.0, 650.0).lh(18.0))
                    .color(t.text)
            }))
            .children(
                parts
                    .timer
                    .then(|| text("0:04").font(font(13.0, 450.0).lh(18.0)).color(t.muted)),
            );
    }
    let preview = row()
        .w_full()
        .gap(24.0)
        .center_y()
        .child(
            col().grow(1.0).min_w(0.0).items_center().child(
                col()
                    .w(OVERLAY_PILL_W)
                    .py(6.0)
                    .items_center()
                    .radius(12.0)
                    .fill(t.bg)
                    .border(1.0, t.border_strong)
                    .opacity(if hidden { 0.35 } else { 1.0 })
                    .child(
                        canvas_live(&s.demo_band)
                            .key("set-demo-band")
                            .size(OVERLAY_PILL_W, BAND_H)
                            .a11y_hidden(),
                    )
                    .child(under),
            ),
        )
        .child(
            col()
                .w(176.0)
                .child(
                    text("Show on the overlay")
                        .font(font(13.0, 440.0).lh(20.0))
                        .color(t.body),
                )
                .child(part("set-ov-dot", "Live dot", parts.dot, |p| {
                    p.dot = !p.dot
                }))
                .child(part(
                    "set-ov-status",
                    "“Recording” label",
                    parts.status,
                    |p| {
                        p.status = !p.status;
                    },
                ))
                .child(part("set-ov-timer", "Elapsed time", parts.timer, |p| {
                    p.timer = !p.timer;
                })),
        );
    kit.tile(
        &icons::PALETTE,
        "Recording overlay",
        "How the overlay near your pointer looks while you speak. Every look but Classic moves with your voice; Classic is the original particles.",
    )
    .below(looks)
    .below(preview)
    .below(
        row()
            .w_full()
            .gap(12.0)
            .center_y()
            .justify_between()
            .child(
                kit.note(if hidden {
                    "The overlay is hidden while you record."
                } else {
                    "Playing a sample voice."
                })
                .grow(1.0)
                .min_w(0.0),
            )
            .child(kit.button(
                "set-ov-hidden",
                if hidden { "Show the overlay" } else { "Hide the overlay" },
                move |s, _| {
                    let look = match (hidden, s.settings.overlay_visible_look.as_str()) {
                        (false, _) => "hidden",
                        (true, "") => "bars",
                        (true, last) => last,
                    };
                    let look = look.to_owned();
                    save!(s, overlay_look: look);
                },
            )),
    )
    .el()
}

fn hotkeys(kit: &Kit) -> El {
    let (s, st) = (kit.s, &kit.s.settings);
    let key = |field, name, detail: &str, keys: &str| {
        kit.shortcut_tile(&icons::KEYBOARD, field, name, detail, keys)
    };
    let mode = if st.record_mode == "toggle" {
        "toggle"
    } else {
        "hold"
    };
    let own = |title: &str, about: &str, page, go: &'static str, rows: Vec<El>| {
        let empty = rows.is_empty();
        col()
            .w_full()
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_end()
                    .child(kit.group(title, about).grow(1.0).min_w(0.0))
                    .child(
                        link_button(kit.t, format!("set-hk-{go}"), go)
                            .on_press(move |s: &mut AppState| settings::open_page(s, page)),
                    ),
            )
            .children(empty.then(|| kit.note("None yet.").px(4.0)))
            .children(rows)
    };
    let bound = |name: &str, about: &str, item| {
        kit.tile(&icons::KEYBOARD, name.to_owned(), first_words(about))
            .plain()
            .side(settings::binding_shortcut(kit, item))
            .el()
    };
    col()
        .child(
            kit.toggle(
                "set-hotkeys",
                &icons::KEYBOARD,
                [
                    "Enable global hotkeys",
                    "Listen for shortcuts while using other apps. Turn off to stop RustyWhisper from installing a keyboard hook; you can still record from the main window or tray.",
                ],
                st.global_hotkeys_enabled,
                |s, on| save!(s, global_hotkeys_enabled: on),
            )
            .el(),
        )
        .child(
            row()
                .w_full()
                .px(15.0)
                .py(10.0)
                .gap(13.0)
                .center_y()
                .radius(12.0)
                .fill(kit.t.sunken)
                .border(1.0, kit.t.border)
                .child(icon(&icons::KEYBOARD, 16.0).color(kit.t.icon_blue))
                .child(kit.note("Click a shortcut, hold Ctrl, Alt, Shift, or Super, then press the desired key. Use Clear to turn off any shortcut.").grow(1.0).min_w(0.0)),
        )
        .child(kit.group("Recording", ""))
        .child(key(
            "recordToggleHotkey",
            "Record hotkey",
            "Start recording when idle; stop and transcribe while recording.",
            &st.record_toggle_hotkey,
        ))
        .child(
            kit.tile(
                &icons::KEYBOARD,
                "How the record hotkey activates",
                "Toggle starts and stops with each press. Push and hold records while the key is down.",
            )
            .plain()
            .side(
                kit.choice(
                    "set-record-mode",
                    "How the record hotkey activates",
                    &[
                        ("toggle", "Toggle — press to start and stop"),
                        ("hold", "Push and hold — release to stop"),
                    ],
                    mode,
                    true,
                    |s, mode| save!(s, record_mode: mode.to_owned()),
                )
                .w(272.0),
            )
            .el(),
        )
        .children((mode == "hold").then(|| {
            kit.toggle(
                "set-hf-latch",
                &icons::KEYBOARD,
                [
                    "Lock recording hands-free",
                    "Double-tap the key, or press Space while holding it, to keep recording after you let go.",
                ],
                st.hands_free_latch,
                |s, on| save!(s, hands_free_latch: on),
            )
            .plain()
            .el()
        }))
        .child(key(
            "commandModeHotkey",
            "Command Mode",
            "Say how to rewrite the selected text, or what to write at the cursor. Works like the record hotkey.",
            &st.command_mode_hotkey,
        ))
        .child(key(
            "routeByVoiceHotkey",
            "Route by voice",
            "Record, then send your words to the action they name, such as “Ask Claude…”. Turn on Route by voice on the Actions page.",
            &st.route_by_voice_hotkey,
        ))
        .child(key(
            "cancelHotkey",
            "Cancel",
            "Discard an active recording or interrupt transcription.",
            &st.cancel_hotkey,
        ))
        .child(key(
            "meetingToggleHotkey",
            "Meeting Mode",
            "Start or end Meeting Mode. Leave empty to disable this shortcut.",
            &st.meeting_toggle_hotkey,
        ))
        .child(kit.group("Dictation tools", ""))
        .child(key(
            "scratchpadHotkey",
            "Scratchpad",
            "Show or hide the floating Scratchpad.",
            &st.scratchpad_hotkey,
        ))
        .child(key(
            "switchLanguageHotkey",
            "Switch language",
            "Move to the next language you dictate in.",
            &st.switch_language_hotkey,
        ))
        .child(key(
            "pasteOriginalHotkey",
            "Paste original of last dictation",
            "Paste your last dictation as you said it, before AI cleanup.",
            &st.paste_original_hotkey,
        ))
        .child(kit.group("Walkthroughs", ""))
        .child(key(
            "pasteWalkthroughHotkey",
            "Paste latest walkthrough",
            "Paste the newest completed walkthrough's PDF, then its agent instructions. The message stays unsent.",
            &st.paste_walkthrough_hotkey,
        ))
        .child(key(
            "walkthroughHotkey",
            "Walkthrough",
            "Talk while you take screenshots. Press again to finish the document and deliver it.",
            &st.walkthrough_hotkey,
        ))
        .child(key(
            "screenshotHotkey",
            "Screenshot",
            "Freeze the screen and mark it up. During a walkthrough it joins the walkthrough; otherwise it's copied.",
            &st.screenshot_hotkey,
        ))
        .child(kit.group("RustyWhisper", ""))
        .child(key(
            "toggleHotkey",
            "Enable or disable hotkeys",
            "Temporarily enable or disable every RustyWhisper hotkey.",
            &st.toggle_hotkey,
        ))
        .child(key(
            "minimizeTrayHotkey",
            "Minimize to tray",
            "Hide the main window in the system tray.",
            &st.minimize_tray_hotkey,
        ))
        .child(
            row()
                .gap(8.0)
                .child(kit.button("set-hk-check", "Check the record hotkey", |s, tx| {
                    if let Some(b) = s.backend.clone() {
                        b.check_record_shortcut();
                        s.toast(
                            "Press your record hotkey now. Listening for 10 seconds.",
                            ToastTone::Info,
                            tx,
                        );
                    }
                }))
                .child(kit.button("set-hk-reset", "Reset to defaults", |s, tx| {
                    if let Some(b) = s.backend.clone() {
                        b.reset_hotkeys_to_defaults();
                        s.toast("Reset shortcuts to defaults", ToastTone::Info, tx);
                    }
                })),
        )
        .child(own(
            "Profiles",
            "Press a profile's shortcut to record and again to stop; what you say comes out in its format.",
            SettingsPage::Profiles,
            "Open Profiles",
            s.profiles
                .iter()
                .map(|p| bound(&p.name, &p.instructions, settings::Bound::Profile(p)))
                .collect(),
        ))
        .child(own(
            "Transforms",
            "Select text in any app, then press a transform's shortcut to rewrite it.",
            SettingsPage::Commands,
            "Open Commands",
            s.set_deep
                .transforms
                .iter()
                .map(|x| bound(&x.name, &x.instruction, settings::Bound::Transform(x)))
                .collect(),
        ))
        .child(own(
            "Actions",
            "Send what you say to a chat, your agent or your own tools.",
            SettingsPage::Actions,
            "Open Actions",
            s.automation_actions
                .iter()
                .map(|a| bound(&a.name, "", settings::Bound::Action(a)))
                .collect(),
        ))
}

/// The start of a longer text, short enough for a tile.
fn first_words(all: &str) -> String {
    let line = all.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= 90 {
        return line;
    }
    let cut: String = line.chars().take(88).collect();
    format!("{}…", cut.trim_end())
}

fn developer(kit: &Kit) -> El {
    let (s, st) = (kit.s, &kit.s.settings);
    let dev = st.developer_mode;
    let mut tools = col().w_full().gap(12.0).child(
        kit.toggle(
            "set-dev-mode",
            &icons::BUG,
            [
                "Developer mode",
                "Shows the options below, runtime diagnostics, and a demo meeting on the Meeting page.",
            ],
            dev,
            |s, on| save!(s, developer_mode: on),
        )
        .el(),
    );
    if dev {
        tools = tools.child(
            kit.toggle(
                "set-dev-capture-own",
                &icons::CAMERA,
                [
                    "Capture RustyWhisper's own windows",
                    "Walkthroughs and Snap treat this app like any other window. The capture controls stay out of the picture.",
                ],
                s.captures_own_windows(),
                |s, on| s.save_core("developer_capture_own_windows", on),
            )
            .el(),
        );
    }
    col()
        .child(kit.group("Meeting re-transcription", ""))
        .child(
            kit.toggle(
                "set-dev-redecode-guard",
                &icons::FILE_TEXT,
                [
                    "Keep the live transcript if re-transcription is much shorter",
                    "Reject a re-transcription with fewer than 80% of the live transcript's words. Word count does not measure accuracy. Applies after End and when retrying saved meetings. Off by default.",
                ],
                s.set_deep.core_on("meeting_redecode_coverage_guard"),
                |s, on| s.save_core("meeting_redecode_coverage_guard", on),
            )
            .el(),
        )
        .child(kit.group("Developer", ""))
        .child(tools)
        .children(
            (dev && s.diagnostics.is_some()).then(|| settings::diagnostics_card(s, kit.t)),
        )
}

// -----------------------------------------------------------------------------
// Home
// -----------------------------------------------------------------------------

fn home(kit: &Kit) -> El {
    let (s, t, st) = (kit.s, kit.t, &kit.s.settings);
    let mut stays = Vec::new();
    let mut leaves = Vec::new();
    match st.selected_backend.as_str() {
        "openai_api" if !st.speech_service_local => {
            leaves.push(format!("Dictation voice ({})", st.speech_service_name));
        }
        "remote" => leaves.push("Dictation voice (paired computer)".into()),
        _ => stays.push("Dictation voice".to_owned()),
    }
    stays.extend([
        format!(
            "Text near the cursor ({})",
            if s.set_deep.core_on("app_context_read_text") {
                "on"
            } else {
                "off"
            }
        ),
        "Learned rules".into(),
        "Recordings".into(),
    ]);
    leaves.push(format!(
        "AI cleanup ({})",
        if st.cleanup_enabled {
            writer_name(s)
        } else {
            "off".into()
        }
    ));
    leaves.push("Meeting intelligence (transcript text, when enabled)".into());
    let place = |tone, title: &'static str, what: Vec<String>| {
        row()
            .flex_basis(0.0)
            .grow(1.0)
            .min_w(0.0)
            .px(16.0)
            .py(12.0)
            .gap(11.0)
            .child(el().size(8.0, 8.0).mt(5.0).radius(4.0).fill(tone))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(text(title).font(font(13.0, 600.0).lh(17.0)).color(t.text))
                    .child(kit.note(what.join(" · "))),
            )
    };
    let news = (!s.set_deep.whats_new_dismissed).then(|| {
        row()
            .w_full()
            .px(15.0)
            .py(12.0)
            .gap(13.0)
            .radius(12.0)
            .fill(blend(t.bg, t.accent, 0.14))
            .border(1.0, blend(t.bg, t.accent, 0.6))
            .child(icon(&icons::WAND_SPARKLES, 18.0).color(t.icon_purple))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text("Get started with RustyWhisper")
                            .font(font(13.0, 600.0).lh(17.0))
                            .color(t.text),
                    )
                    .child(kit.note(
                        "Guided setup helps you choose a microphone and a speech model, then try your recording shortcut.",
                    )),
            )
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .shrink_by(0.0)
                    .child(kit.button("home-guided-setup", "Guided setup", |s, _| {
                        s.settings_open = false;
                        s.setup_wizard_open = true;
                    }))
                    .child(kit.button("home-dismiss-new", "Got it", |s, _| {
                        s.set_deep.whats_new_dismissed = true;
                    })),
            )
    });
    let columns = if kit.wide { row() } else { col() };
    let column = |cards: Vec<El>| {
        let column = col().gap(12.0).min_w(0.0).children(cards);
        if kit.wide {
            column.flex_basis(0.0).grow(1.0)
        } else {
            column.w_full()
        }
    };
    col()
        .children(news)
        .child(
            if kit.wide { row() } else { col() }
                .w_full()
                .radius(12.0)
                .border(1.0, t.border)
                .fill(t.sunken)
                .child(place(t.green, "Stays on this computer", stays))
                .child(el().w(1.0).h_full().fill(t.border))
                .child(place(
                    t.amber,
                    "Leaves this computer, only when used",
                    leaves,
                )),
        )
        .child(
            columns
                .w_full()
                .gap(12.0)
                .child(column(vec![home_dictation(kit), home_app(kit)]))
                .child(column(vec![
                    home_personalize(kit),
                    home_meetings(kit),
                    home_storage(kit),
                ])),
        )
        .child(kit.note(format!(
            "API keys: {} of {} set  ·  Runtime: {}  ·  Missing models: {}",
            s.api_keys.iter().filter(|k| k.configured).count(),
            s.api_keys.len(),
            s.runtime_status.device_active,
            match st.hf_access_policy.as_str() {
                "always" => "download",
                "offline" => "stay offline",
                _ => "ask first",
            }
        )))
}

/// One of Home's cards.
fn home_card(kit: &Kit, mark: &'static rune::Icon, title: &str, rows: Vec<El>) -> El {
    let t = kit.t;
    col()
        .w_full()
        .px(18.0)
        .py(13.0)
        .gap(14.0)
        .radius(12.0)
        .fill(t.surface)
        .border(1.0, t.border)
        .child(
            row()
                .gap(9.0)
                .center_y()
                .child(icon(mark, 17.0).color(icons::tint(t, mark, t.muted)))
                .child(text(title).font(font(15.0, 650.0).lh(20.0)).color(t.text)),
        )
        .children(rows)
}

fn home_row(kit: &Kit, title: &str, about: impl Into<String>, control: El) -> El {
    row()
        .w_full()
        .gap(14.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(title)
                        .font(font(13.0, 500.0).lh(17.0))
                        .color(kit.t.text)
                        .wrap()
                        .w_full(),
                )
                .child(kit.note(about)),
        )
        .child(control)
}

fn home_switch(
    kit: &Kit,
    key: &'static str,
    [title, about]: [&'static str; 2],
    on: bool,
    flip: fn(&mut AppState, bool),
) -> El {
    let control = crate::widgets::switch(kit.t, key, title, on, move |s, _| flip(s, !on));
    home_row(kit, title, about, control)
}

fn home_more(kit: &Kit, key: &'static str, label: &'static str, page: SettingsPage) -> El {
    row().child(
        link_button(kit.t, key, format!("{label}  →"))
            .on_press(move |s: &mut AppState| settings::open_page(s, page)),
    )
}

fn home_dictation(kit: &Kit) -> El {
    let (s, st) = (kit.s, &kit.s.settings);
    let mut inputs = vec![(String::new(), "System default".to_owned())];
    inputs.extend(s.devices.iter().map(|d| (d.id.clone(), d.name.clone())));
    let chosen = st.audio_input_device_id.clone().unwrap_or_default();
    home_card(
        kit,
        &icons::MIC,
        "Dictation",
        vec![
            home_row(
                kit,
                "Microphone",
                "Used for dictation and meetings.",
                kit.choice_of("home-mic", "Microphone", inputs, &chosen, true, |s, id| {
                    save!(s, audio_input_device_id: (!id.is_empty()).then(|| id.to_owned()));
                })
                .w(220.0),
            ),
            home_row(
                kit,
                "Recording shortcut",
                "Press to start or stop dictation.",
                kit.shortcut(
                    "recordToggleHotkey",
                    "Record hotkey",
                    &st.record_toggle_hotkey,
                ),
            ),
            home_row(
                kit,
                "Voice model",
                if st.selected_backend == "remote" {
                    "Audio goes to the paired computer."
                } else if st.selected_backend == "openai_api" {
                    "Audio goes to the chosen service."
                } else {
                    "Audio is transcribed on this computer."
                },
                kit.choice(
                    "home-engine",
                    "Voice model",
                    &ENGINES,
                    &st.selected_backend,
                    true,
                    |s, id| save!(s, selected_backend: id.to_owned()),
                )
                .w(190.0),
            ),
            home_switch(
                kit,
                "home-sw-clean",
                [
                    "Clean up my dictation",
                    "Fix punctuation and formatting after recording.",
                ],
                st.cleanup_enabled,
                |s, on| save!(s, cleanup_enabled: on),
            ),
            home_row(
                kit,
                "Cleanup level",
                format!("{} rewrites it when cleanup is on.", writer_name(s)),
                kit.go("home-level", level_name(st), SettingsPage::Cleanup),
            ),
            home_switch(
                kit,
                "home-sw-paste",
                [
                    "Paste text automatically",
                    "Insert the transcript into the active window.",
                ],
                st.auto_paste,
                |s, on| save!(s, auto_paste: on),
            ),
            home_switch(
                kit,
                "home-sw-live",
                ["Show live transcript", "See words appear while you speak."],
                st.streaming_enabled,
                |s, on| save!(s, streaming_enabled: on),
            ),
            home_switch(
                kit,
                "home-sw-echo",
                [
                    "Cancel system audio",
                    "Filter out speaker audio like videos or music while recording.",
                ],
                st.echo_cancellation,
                |s, on| save!(s, echo_cancellation: on),
            ),
            home_more(
                kit,
                "home-go-audio",
                "Recording & dictation settings",
                SettingsPage::Recording,
            ),
        ],
    )
}

fn home_personalize(kit: &Kit) -> El {
    let (s, st) = (kit.s, &kit.s.settings);
    home_card(
        kit,
        &icons::WAND_SPARKLES,
        "Personalize",
        vec![
            home_row(
                kit,
                "Dictionary",
                match s.dictionary.len() {
                    0 => "Names and terms to get right.".to_owned(),
                    n => format!("{n} saved. Names and terms to get right."),
                },
                kit.go("home-words", "Add word", SettingsPage::Dictionary),
            ),
            home_row(
                kit,
                "Snippets",
                match s.snippets.len() {
                    0 => "None yet. Say a phrase to insert text you use often.".to_owned(),
                    n => format!("{n} saved. Say a phrase to insert text you use often."),
                },
                kit.go("home-snippets", "Add", SettingsPage::Snippets),
            ),
            home_switch(
                kit,
                "home-sw-tone",
                ["Match tone to each app", "Styles need AI cleanup."],
                s.set_deep.core_on("app_styles_enabled"),
                |s, on| s.save_core("app_styles_enabled", on),
            ),
            home_row(
                kit,
                "Command Mode shortcut",
                "Rewrite selected text by voice.",
                kit.shortcut("commandModeHotkey", "Command Mode", &st.command_mode_hotkey),
            ),
            home_more(
                kit,
                "home-go-pers",
                "Dictionary, rules, profiles, styles and commands",
                SettingsPage::Rules,
            ),
        ],
    )
}

fn home_meetings(kit: &Kit) -> El {
    let s = kit.s;
    home_card(
        kit,
        &icons::USERS,
        "Meetings",
        vec![
            home_row(
                kit,
                "Voice & speakers",
                "The speech engine, spoken language and speaker labels.",
                kit.go("home-voice", "Change", SettingsPage::MeetingVoice),
            ),
            home_switch(
                kit,
                "home-sw-polish",
                [
                    "Clean up the transcript",
                    "Improve readability after the meeting. Requires AI insights.",
                ],
                s.set_deep.core_on("meeting_end_polish"),
                |s, on| s.save_core("meeting_end_polish", on),
            ),
            home_switch(
                kit,
                "home-sw-report",
                [
                    "Write a final report",
                    "Create a summary and action items. Requires AI insights.",
                ],
                s.set_deep.core_on("meeting_end_report"),
                |s, on| s.save_core("meeting_end_report", on),
            ),
            home_row(
                kit,
                "AI insights",
                format!(
                    "{}. Turn it on for each meeting when you start it.",
                    settings_meeting::note_taker_name(s)
                ),
                kit.go("home-insights", "Set up", SettingsPage::MeetingInsights),
            ),
            home_more(
                kit,
                "home-go-mtg",
                "All meeting settings",
                SettingsPage::MeetingVoice,
            ),
        ],
    )
}

fn home_storage(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let installed: Vec<_> = s.models.iter().filter(|m| m.installed).collect();
    let mb: u64 = installed.iter().map(|m| m.size_mb).sum();
    let mut bar = row()
        .w_full()
        .h(8.0)
        .gap(2.0)
        .radius(4.0)
        .clip_rounded(4.0)
        .fill(t.border);
    for (at, model) in installed.iter().enumerate() {
        bar = bar.child(
            el().h_full()
                .grow(model.size_mb.max(1) as f32)
                .fill([t.accent, t.green, t.purple, t.amber][at % 4]),
        );
    }
    home_card(
        kit,
        &icons::DOWNLOAD,
        "Storage",
        vec![
            col()
                .w_full()
                .gap(7.0)
                .child(
                    text(if installed.is_empty() {
                        "No speech models downloaded yet".to_owned()
                    } else {
                        format!("{:.1} GB of speech models", mb as f64 / 1024.0)
                    })
                    .font(font(13.0, 500.0).lh(17.0))
                    .color(t.text),
                )
                .child(bar)
                .child(kit.note(format!(
                    "{} of {} downloaded",
                    installed.len(),
                    s.models.len()
                ))),
            home_more(
                kit,
                "home-go-storage",
                "Models & engines",
                SettingsPage::Models,
            ),
        ],
    )
}

fn home_app(kit: &Kit) -> El {
    let st = &kit.s.settings;
    let size = st.font_scale.to_string();
    home_card(
        kit,
        &icons::SLIDERS_HORIZONTAL,
        "App",
        vec![
            home_row(
                kit,
                "Theme",
                "Dark, light, or match your operating system.",
                kit.choice(
                    "home-theme",
                    "Theme",
                    &[
                        ("dark", "Dark"),
                        ("light", "Light"),
                        ("system", "Match system"),
                        ("omarchy", "Omarchy desktop"),
                    ],
                    &st.theme_mode,
                    true,
                    |s, mode| save!(s, theme_mode: mode.to_owned()),
                )
                .w(170.0),
            ),
            home_row(
                kit,
                "Font size",
                "Text size in windows and dialogs.",
                kit.choice(
                    "home-size",
                    "Font size",
                    &[
                        ("90", "Small"),
                        ("100", "Default"),
                        ("115", "Large"),
                        ("130", "Extra large"),
                    ],
                    &size,
                    true,
                    |s, scale| {
                        if let Ok(scale) = scale.parse::<u16>() {
                            s.settings.font_scale = scale;
                            save!(s, font_scale: scale);
                        }
                    },
                )
                .w(170.0),
            ),
            home_switch(
                kit,
                "home-sw-tray",
                [
                    "Keep running when I close the window",
                    "Keep hotkeys available in the system tray.",
                ],
                st.minimize_to_tray,
                |s, on| save!(s, minimize_to_tray: on),
            ),
            home_switch(
                kit,
                "home-sw-updates",
                [
                    "Check for updates automatically",
                    "Ask GitHub for the latest release at launch and while running. Sends no IDs.",
                ],
                st.check_for_updates,
                |s, on| save!(s, check_for_updates: on),
            ),
            home_switch(
                kit,
                "home-sw-notify",
                [
                    "Notify me about updates",
                    "Show an Update button when a new version is available.",
                ],
                st.notify_updates,
                |s, on| save!(s, notify_updates: on),
            ),
            home_more(
                kit,
                "home-go-look",
                "Appearance, overlay and app settings",
                SettingsPage::Appearance,
            ),
        ],
    )
}
