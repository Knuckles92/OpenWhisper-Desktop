//! The six Meeting Mode pages of Settings.

use crate::bridge_meeting::meeting_agent_levels_sync;
use crate::icons;
use crate::pages::settings::{open_page, text_endpoints_card};
use crate::pages::settings_kit::{Kit, Tile, core_number};
use crate::pages::settings_pages::{agent_name, save};
use crate::state::{AppState, SettingsPage};
use crate::state_settings::FolderPickTarget;
use crate::theme::font;
use crate::widgets::{badge, pill_button, single_line_input};
use ow_ai::llm::catalog::{nearest_level, thinking_label};
use ow_app::controller::{UiAppSettingsPatch, UiSpeechModelInfo};
use ow_core::settings::ReasoningEffort;
use rune::{El, TextEdit, col, row, text};
use serde_json::{Value, json};

const AGENTS: [&str; 3] = ["claude_code", "codex", "opencode_cli"];
/// What the user agreed to when they let a model review insights.
const REVIEW_CONSENT: &str = "typesafe-text-v1";

/// Whoever takes the notes in meetings, in a word or two.
#[must_use]
pub fn note_taker_name(s: &AppState) -> String {
    match s.set_deep.core_str("meeting_agent_core") {
        "none" | "external_mcp" => "Off".into(),
        "remote_host" => "Paired computer".into(),
        agent if AGENTS.contains(&agent) => agent_name(agent).into(),
        _ => provider_name(&s.settings.meeting_llm_provider),
    }
}

fn provider_name(id: &str) -> String {
    PROVIDERS
        .iter()
        .find(|(known, _)| *known == id)
        .map_or_else(|| id.to_owned(), |(_, name)| (*name).to_owned())
}

// -----------------------------------------------------------------------------
// Voice & speakers
// -----------------------------------------------------------------------------

fn meeting_models(s: &AppState) -> Vec<&UiSpeechModelInfo> {
    let mut models: Vec<&UiSpeechModelInfo> =
        s.models.iter().filter(|m| m.meeting_supported).collect();
    models.sort_by(|a, b| a.name.cmp(&b.name));
    models
}

#[must_use]
pub fn voice(kit: &Kit) -> El {
    let s = kit.s;
    let host = s.settings.remote_paired_host.as_deref();
    let separate = s.set_deep.core_on("meeting_speech_separate");
    let source = s.set_deep.core_str("meeting_asr_source");
    let on_host = separate && source == "remote";
    let model = s.set_deep.core_str("meeting_asr_model");
    let models = meeting_models(s);
    let shared = models.iter().find(|m| m.id == s.settings.selected_model_id);
    let about = if on_host {
        format!(
            "You'll confirm before sending meeting audio to {}.",
            host.unwrap_or("the paired computer")
        )
    } else if !separate || model.is_empty() {
        match shared {
            Some(m) => format!(
                "Meetings use {}, the same as dictation. Change the dictation engine on Dictation → Voice model.",
                m.name
            ),
            None => "Meetings use a compatible local model on this computer.".into(),
        }
    } else {
        match models.iter().find(|m| m.id == model) {
            Some(m) => format!(
                "Meetings use {} on this computer. Your dictation model stays separate.",
                m.name
            ),
            None => "The saved model is unavailable for meetings. Choose another model.".into(),
        }
    };
    let mut engine = kit
        .tile(&icons::MIC, "Speech engine", about)
        .below(kit.choice(
            "set-meeting_speech_separate",
            "Speech engine",
            &[("same", "Same as dictation"), ("own", "A different engine")],
            if separate { "own" } else { "same" },
            true,
            |s, pick| s.save_core("meeting_speech_separate", pick == "own"),
        ));
    if separate {
        let mut fields = row().w_full().gap(12.0).child(kit.field(
            "Runs on",
            kit.choice_of(
                "set-meeting_asr_source",
                "Runs on",
                vec![
                    ("local".into(), "This computer".into()),
                    (
                        "remote".into(),
                        host.unwrap_or("Remote computer (not paired)").to_owned(),
                    ),
                ],
                source,
                true,
                |s, source| {
                    // Without a paired computer there is nothing to send audio to yet.
                    if source == "remote" && s.settings.remote_paired_host.is_none() {
                        open_page(s, SettingsPage::RemoteEngine);
                    } else {
                        s.save_core("meeting_asr_source", source);
                    }
                },
            ),
        ));
        if !on_host {
            let mut picks = vec![(String::new(), "Same as dictation".to_owned())];
            picks.extend(models.iter().map(|m| {
                let label = if m.installed {
                    m.name.clone()
                } else {
                    format!("{} · Download needed", m.name)
                };
                (m.id.clone(), label)
            }));
            fields = fields.child(kit.field(
                "Meeting speech model",
                kit.choice_of(
                    "set-meeting_asr_model",
                    "Meeting speech model",
                    picks,
                    model,
                    true,
                    |s, id| s.save_core("meeting_asr_model", id),
                ),
            ));
        }
        engine = engine.below(fields).below(row().child(if on_host {
            kit.go(
                "set-mtg-remote",
                "Configure remote engine",
                SettingsPage::RemoteEngine,
            )
        } else {
            kit.go(
                "set-mtg-models",
                "Download or add a model",
                SettingsPage::Models,
            )
        }));
    }
    let connection = (on_host && host.is_some()).then(|| {
        let testing = s.mtg_deep.connection_testing;
        let tile = kit
            .tile(
                &icons::SERVER,
                "Meeting connection",
                "Check the paired computer's speech engine without sending audio.",
            )
            .side(kit.button(
                "set-mtg-connection",
                if testing {
                    "Testing…"
                } else {
                    "Test connection"
                },
                |s, _| {
                    if let Some(b) = s.backend.clone() {
                        s.mtg_deep.connection_testing = true;
                        b.test_meeting_connection();
                    }
                },
            ));
        match &s.mtg_deep.connection_test_result {
            Some(result) if !testing => tile.below(kit.note(result.clone())),
            _ => tile,
        }
        .el()
    });
    let languages = ow_core::catalog::LANGUAGES
        .iter()
        .map(|l| (l.code.to_owned(), l.name.to_owned()))
        .collect();
    let backend = s.set_deep.core_str("meeting_speaker_id_backend");
    // The OpenAI service it once offered ran after End; this computer does the same work.
    let backend = if backend == "openai" {
        "local"
    } else {
        backend
    };
    let mut speakers = vec![("off", "Off (Me / Others channel labels only)")];
    if !s.client_only {
        speakers.push(("local", "On-device (WeSpeaker · Speaker 1, Speaker 2, …)"));
    }
    if host.is_some() || backend == "remote_host" {
        speakers.push((
            "remote_host",
            if backend == "remote_host" {
                "On the paired computer"
            } else {
                "Choose a paired computer…"
            },
        ));
    }
    col()
        .child(kit.group("Speech", ""))
        .child(engine.el())
        .children(connection)
        .child(
            kit.tile(
                &icons::GLOBE,
                "Spoken language",
                "For your next meeting, or for transcribing saved audio again. Choosing one can help with short phrases and strong accents.",
            )
            .below(kit.choice_of(
                "set-meeting_language",
                "Spoken language",
                languages,
                s.set_deep.core_str("meeting_language"),
                true,
                |s, code| s.save_core("meeting_language", code),
            ))
            .el(),
        )
        .child(
            kit.tile(
                &icons::MIC_OFF,
                "Quick Record during meetings",
                "Applies to your next Quick Record, even in a meeting already underway. Private silences your mic in the meeting recording and transcript while you dictate. System audio continues. Mute yourself in the call app separately. Your usual dictation history and cloud settings still apply.",
            )
            .below(kit.core_choice(
                "meeting_quick_record",
                "Quick Record during meetings",
                &[
                    ("private", "Private · Exclude mic from meeting"),
                    ("shared", "Shared · Include mic in meeting"),
                ],
                true,
            ))
            .el(),
        )
        .child(kit.group("Speakers", ""))
        .child(
            speaker_files(
                kit,
                backend,
                kit.tile(
                    &icons::USERS,
                    "Speaker identification",
                    "Your microphone is always “Me”. This tells the other people apart, from system audio only.",
                )
                .below(kit.choice(
                    "set-meeting_speaker_id_backend",
                    "Speaker identification",
                    &speakers,
                    backend,
                    true,
                    |s, pick| {
                        // Remote engine shows which services the paired computer shares.
                        if pick == "remote_host" {
                            open_page(s, SettingsPage::RemoteEngine);
                        } else {
                            s.save_core("meeting_speaker_id_backend", pick);
                        }
                    },
                )),
            )
            .el(),
        )
}

/// Whether the on-device speaker model is here, and the button that gets it.
fn speaker_files<'a>(kit: &Kit<'a>, backend: &str, tile: Tile<'a>) -> Tile<'a> {
    let setup = &kit.s.mtg_deep.setup;
    if backend != "local" {
        return tile;
    }
    let Some(found) = &setup.speaker_setup else {
        return tile;
    };
    if let Some(blocked) = &found.blocked {
        return tile.below(kit.note(blocked.clone()));
    }
    if found.model_ready && found.runtime_ready {
        return tile.below(kit.note(
            "WeSpeaker and ONNX Runtime are installed. Saved audio is processed on this computer.",
        ));
    }
    if let Some(percent) = setup.speaker_progress_pct {
        return tile.below(kit.note(format!("Installing… {percent}%")));
    }
    let mb = found.download_bytes.div_ceil(1_000_000);
    let parts = match (found.model_ready, found.runtime_ready) {
        (false, false) => "WeSpeaker from Hugging Face and ONNX Runtime from Microsoft",
        (false, true) => "WeSpeaker from Hugging Face",
        _ => "ONNX Runtime from Microsoft",
    };
    tile.below(kit.note(format!(
        "Needs {parts} (about {mb} MB). No meeting audio is sent. Until then, new voices appear as Others."
    )))
    .below(row().child(kit.button("set-speaker-install", "Download now", |s, _| {
        if let Some(b) = s.backend.clone() {
            s.mtg_deep.setup.speaker_progress_pct = Some(0);
            // The tile just named what is downloaded and from where.
            b.install_speaker_model(true);
        }
    })))
}

// -----------------------------------------------------------------------------
// Call detection
// -----------------------------------------------------------------------------

const POLICIES: [(&str, &str); 3] = [
    ("ask", "Ask each time"),
    ("always_record", "Record automatically"),
    ("dont_offer", "Don't offer"),
];

#[must_use]
pub fn calls(kit: &Kit) -> El {
    let s = kit.s;
    let every = [
        0, 30, 60, 90, 120, 150, 180, 210, 240, 300, 360, 420, 480, 540, 720,
    ]
    .into_iter()
    .map(|minutes: u32| {
        let label = match minutes {
            0 => "Off".to_owned(),
            30 => "30 minutes".to_owned(),
            60 => "1 hour".to_owned(),
            m if m % 60 == 0 => format!("{} hours", m / 60),
            m => format!("{}.5 hours", m / 60),
        };
        (minutes.to_string(), label)
    })
    .collect();
    let mut rules: Vec<(&str, &str)> = vec![("default", "Use default")];
    rules.extend(POLICIES);
    let mut apps = col().w_full().gap(8.0);
    for app in &s.call_app_rules {
        let key = app.key.clone();
        apps = apps.child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(
                    text(app.label.clone())
                        .font(font(13.0, 600.0).lh(18.0))
                        .color(kit.t.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    kit.choice(
                        format!("set-call-{}", app.key),
                        &app.label,
                        &rules,
                        &app.policy,
                        true,
                        move |s, policy| {
                            if let Some(b) = s.backend.clone() {
                                b.set_call_app_rule(key.clone(), policy.to_owned());
                            } else if let Some(rule) =
                                s.call_app_rules.iter_mut().find(|rule| rule.key == key)
                            {
                                rule.policy = policy.to_owned();
                            }
                        },
                    )
                    .w(210.0),
                ),
        );
    }
    col()
        .child(kit.group("Automatic call detection", ""))
        .child(kit.pair(
            kit.tile(
                &icons::PHONE,
                "When a call is detected",
                "Detects when a call app or browser tab starts using your microphone. No audio is read until you record.",
            )
            .below(kit.core_choice(
                "meeting_call_detection_policy",
                "When a call is detected",
                &POLICIES,
                true,
            )),
            kit.core_toggle(
                "meeting_call_auto_stop",
                &icons::PHONE,
                [
                    "Stop recording automatically after calls",
                    "A 30-second countdown starts when the call app releases the mic and stops playing audio. Choose Keep recording or close the notification to cancel auto-stop.",
                ],
            ),
        ))
        .child(kit.group("All meetings", ""))
        .child(
            kit.tile(
                &icons::CLOCK,
                "Meeting check-in",
                "Get a reminder to keep recording or end the meeting. Pauses don't count. Recording continues if you don't respond.",
            )
            .side(
                kit.choice_of(
                    "set-meeting_check_in_minutes",
                    "Meeting check-in",
                    every,
                    &core_number(s, "meeting_check_in_minutes").to_string(),
                    true,
                    |s, minutes| {
                        if let Ok(minutes) = minutes.parse::<u32>() {
                            s.save_core("meeting_check_in_minutes", minutes);
                        }
                    },
                )
                .w(170.0),
            )
            .el(),
        )
        .child(kit.group(
            "Apps & call sites",
            "Override the default behavior for individual call apps or websites. Apps detected on this computer are added here automatically.",
        ))
        .child(if s.call_app_rules.is_empty() {
            kit.note("No call apps yet.").px(4.0)
        } else {
            apps.padding(15.0)
                .radius(12.0)
                .fill(kit.t.surface)
                .border(1.0, kit.t.border)
        })
}

// -----------------------------------------------------------------------------
// Intelligence
// -----------------------------------------------------------------------------

const PROVIDERS: [(&str, &str); 13] = [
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
];

/// The model saved for `agent`; empty means the agent's own default.
fn agent_model(s: &AppState, agent: &str) -> String {
    s.set_deep
        .core_value("meeting_agent_models")
        .get(agent)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Fills the model boxes with what is saved.
pub fn load_models(s: &mut AppState) {
    let taker = s.set_deep.core_str("meeting_agent_core").to_owned();
    let backup = s.set_deep.core_str("meeting_backup_agent").to_owned();
    s.set_deep.meeting_model_input = TextEdit::new(&s.settings.meeting_llm_model);
    s.set_deep.meeting_agent_model_input = TextEdit::new(agent_model(s, &taker));
    s.set_deep.meeting_backup_model_input = TextEdit::new(agent_model(s, &backup));
}

fn choose_taker(s: &mut AppState, id: &str) {
    let mut changes = vec![("meeting_agent_core", json!(id))];
    if s.set_deep.core_str("meeting_backup_agent") == id {
        changes.push(("meeting_backup_agent", json!("")));
    }
    s.save_core_all(changes);
    load_models(s);
}

fn save_agent_model(s: &mut AppState, agent: &str, model: &str) {
    let mut models = s
        .set_deep
        .core_value("meeting_agent_models")
        .as_object()
        .cloned()
        .unwrap_or_default();
    models.insert(agent.to_owned(), json!(model.trim()));
    s.save_core("meeting_agent_models", models);
}

/// The installed agents to choose from, `without` one of them.
fn agent_picks(s: &AppState, without: &str) -> Vec<(String, String)> {
    AGENTS
        .into_iter()
        .filter(|id| *id != without)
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
        .collect()
}

/// A box for an agent's model, with a button once it differs from what is saved.
fn agent_model_field(
    kit: &Kit,
    name: &str,
    key: &'static str,
    agent: &str,
    edit: &TextEdit,
    lens: fn(&mut AppState) -> &mut TextEdit,
) -> El {
    let changed = edit.text.trim() != agent_model(kit.s, agent);
    let agent = agent.to_owned();
    kit.field(
        name,
        row()
            .w_full()
            .gap(8.0)
            .child(
                single_line_input(kit.t, key, "The agent's default", edit, lens)
                    .grow(1.0)
                    .min_w(0.0),
            )
            .children(changed.then(|| {
                kit.button(format!("{key}-save"), "Use", move |s, _| {
                    let model = lens(s).text.clone();
                    save_agent_model(s, &agent, &model);
                })
                .h(36.0)
            })),
    )
}

#[must_use]
pub fn insights(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let taker = s.set_deep.core_str("meeting_agent_core");
    let mode = match taker {
        "none" | "external_mcp" => "off",
        "remote_host" => "host",
        agent if AGENTS.contains(&agent) => "cli",
        _ => "api",
    };
    let mut modes = vec![
        ("off", "Off (Pulses & MCP)", "No built-in notes agent"),
        ("api", "API / Local model", "Your API key or local server"),
        ("cli", "Installed CLI agent", "Claude Code, Codex, OpenCode"),
    ];
    if mode == "host" {
        modes.push(("host", "Paired computer", "Set in Remote engine"));
    }
    let mut page = col().child(
        kit.tile(
            &icons::SPARKLES,
            "Built-in meeting notes",
            "Choose whether RustyWhisper runs its own notes agent during meetings, or leave it off to use live highlight pulses and your own MCP agent.",
        )
        .below(kit.options("set-notes-mode", &modes, mode, true, |s, mode, _| match mode {
            "off" => choose_taker(s, "none"),
            "api" => choose_taker(s, "pi"),
            "cli" => {
                let first = AGENTS
                    .into_iter()
                    .find(|id| s.installed_agents.iter().any(|a| a.id == *id && a.available));
                choose_taker(s, first.unwrap_or("claude_code"));
            }
            _ => {}
        }))
        .el(),
    );
    if mode == "cli" {
        page = page.child(
            kit.tile(
                &icons::TERMINAL,
                "Coding agent",
                "Uses the agent's own sign-in on this computer.",
            )
            .below(
                row()
                    .w_full()
                    .gap(12.0)
                    .child(kit.field(
                        "Agent",
                        kit.choice_of(
                            "set-meeting_agent_core",
                            "Agent",
                            agent_picks(s, ""),
                            taker,
                            true,
                            choose_taker,
                        ),
                    ))
                    .child(agent_model_field(
                        kit,
                        "Model",
                        "set-mtg-agent-model",
                        taker,
                        &s.set_deep.meeting_agent_model_input,
                        |s| &mut s.set_deep.meeting_agent_model_input,
                    )),
            )
            .el(),
        );
        page = page.children(reasoning(kit, taker));
    }
    if mode == "api" {
        page = page
            .child(insights_model(kit))
            .child(text_endpoints_card(s, t));
    }
    if mode != "off" {
        let backup = s.set_deep.core_str("meeting_backup_agent");
        let backup = if backup == taker { "" } else { backup };
        let mut picks = vec![(String::new(), "No backup".to_owned())];
        picks.extend(agent_picks(s, taker));
        let fields = row().w_full().gap(12.0).child(kit.field(
            "Backup agent",
            kit.choice_of(
                "set-meeting_backup_agent",
                "Backup agent",
                picks,
                backup,
                true,
                |s, id| {
                    s.save_core("meeting_backup_agent", id);
                    load_models(s);
                },
            ),
        ));
        let fields = if backup.is_empty() {
            fields
        } else {
            fields.child(agent_model_field(
                kit,
                "Backup model",
                "set-mtg-backup-model",
                backup,
                &s.set_deep.meeting_backup_model_input,
                |s| &mut s.set_deep.meeting_backup_model_input,
            ))
        };
        page = page.child(
            kit.tile(
                &icons::SHIELD,
                "If notes stop",
                "If the note taker cannot start or fails repeatedly, RustyWhisper asks before switching. Recording continues either way.",
            )
            .below(fields)
            .el(),
        );
    }
    let folder = s.set_deep.core_str("meeting_context_folder_path");
    page.child(kit.group(
        "What the agent may search",
        "Transcript text and meeting state are sent to the provider. AI insights do not upload audio.",
    ))
    .child(
        kit.toggle(
            "set-mtg-recall",
            &icons::HISTORY,
            [
                "Search past transcripts",
                "Off by default. The agent can look up names and prior decisions from stored meetings. Excerpts leave this machine the same way the current transcript does.",
            ],
            s.settings.meeting_past_recall_enabled,
            |s, on| save!(s, meeting_past_recall_enabled: on),
        )
        .el(),
    )
    .child(
        kit.toggle(
            "set-meeting_context_folder_enabled",
            &icons::FOLDER,
            [
                "Search a knowledge folder",
                "Choose a local folder, for example an Obsidian vault. Matched excerpts leave this machine the same way the current transcript does. Images, audio, and video are not read.",
            ],
            s.set_deep.core_on("meeting_context_folder_enabled"),
            |s, on| {
                if on && s.set_deep.core_str("meeting_context_folder_path").is_empty() {
                    browse(s);
                } else {
                    s.save_core("meeting_context_folder_enabled", on);
                }
            },
        )
        .below(kit.note(if folder.is_empty() {
            "No folder selected"
        } else {
            folder
        }))
        .below(
            row()
                .gap(8.0)
                .child(kit.button("set-context-browse", "Browse…", |s, _| browse(s)))
                .children((!folder.is_empty()).then(|| {
                    kit.button("set-context-clear", "Clear", |s, _| {
                        s.save_core_all([
                            ("meeting_context_folder_enabled", json!(false)),
                            ("meeting_context_folder_path", json!("")),
                        ]);
                    })
                })),
        )
        .el(),
    )
}

fn browse(s: &mut AppState) {
    if let Some(b) = s.backend.clone() {
        b.pick_folder(FolderPickTarget::MeetingKnowledge);
    }
}

fn insights_model(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let provider = s.settings.meeting_llm_provider.clone();
    let mut endpoints: Vec<(String, String)> = PROVIDERS
        .iter()
        .map(|(id, name)| ((*id).to_owned(), (*name).to_owned()))
        .collect();
    for own in &s.set_deep.text_endpoints {
        if !endpoints.iter().any(|(id, _)| *id == own.id) {
            endpoints.push((own.id.clone(), own.name.clone()));
        }
    }
    let changed = s.set_deep.meeting_model_input.text.trim() != s.settings.meeting_llm_model;
    kit.tile(
        &icons::CPU,
        "Insights model",
        "Runs live cards, the note taker, polish, summaries, and the final report with this endpoint and your API key. RustyWhisper uses Medium effort when the model supports reasoning.",
    )
    .side(kit.go("set-mtg-keys", "API keys", SettingsPage::ApiKeys))
    .below(kit.field(
        "Endpoint",
        kit.choice_of(
            "set-meeting-endpoint",
            "Endpoint",
            endpoints,
            &provider,
            true,
            |s, id| {
                let model = s
                    .settings
                    .meeting_model_memory
                    .get(id)
                    .cloned()
                    .unwrap_or_default();
                s.set_deep.meeting_model_input = TextEdit::new(&model);
                save!(s, meeting_llm_provider: id.to_owned(), meeting_llm_model: model);
            },
        ),
    ))
    .below(
        row()
            .w_full()
            .gap(8.0)
            .items_end()
            .child(kit.field(
                "Model",
                single_line_input(
                    t,
                    "set-meeting-model",
                    "The model's id, such as openrouter/free",
                    &s.set_deep.meeting_model_input,
                    |s| &mut s.set_deep.meeting_model_input,
                ),
            ))
            .child(
                pill_button(t, "set-meeting-model-save", "Use", None, changed)
                    .h(36.0)
                    .on_press(|s: &mut AppState| {
                        let provider = s.settings.meeting_llm_provider.clone();
                        let model = s.set_deep.meeting_model_input.text.trim().to_owned();
                        save!(s, meeting_llm_provider: provider, meeting_llm_model: model);
                    }),
            ),
    )
    .el()
}

/// How hard a coding agent thinks. `None` for agents that don't say what they offer.
fn reasoning(kit: &Kit, agent: &str) -> Option<El> {
    let s = kit.s;
    let levels = meeting_agent_levels_sync(agent, &agent_model(s, agent));
    if levels.is_empty() {
        return None;
    }
    let pick = |key: &'static str, name: &str| {
        let saved: ReasoningEffort =
            serde_json::from_value(s.set_deep.core_value(key).clone()).unwrap_or_default();
        let shown = nearest_level(saved, &levels).unwrap_or(saved);
        let word = |level: ReasoningEffort| json!(level).as_str().unwrap_or_default().to_owned();
        let options = levels
            .iter()
            .map(|level| (word(*level), thinking_label(*level).to_owned()))
            .collect();
        kit.field(
            name,
            kit.choice_of(
                format!("set-{key}"),
                name,
                options,
                &word(shown),
                true,
                move |s, level| s.save_core(key, level),
            ),
        )
    };
    Some(
        kit.tile(
            &icons::SPARKLES,
            "Coding agent reasoning",
            "Higher effort can take longer. Each agent uses the closest level its model supports.",
        )
        .below(
            row()
                .w_full()
                .gap(12.0)
                .child(pick("meeting_live_thinking", "During the meeting"))
                .child(pick("meeting_final_thinking", "Final report")),
        )
        .el(),
    )
}

// -----------------------------------------------------------------------------
// Fast judgments
// -----------------------------------------------------------------------------

#[must_use]
pub fn judge(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let route = s.set_deep.core_str("typesafe_provider");
    let live = s.set_deep.core_on("typesafe_enabled");
    let keyed = |id: &str| {
        s.api_keys
            .iter()
            .any(|key| key.configured && key.provider.eq_ignore_ascii_case(id))
    };
    let named = |id: &str| match id {
        "openrouter" => "OpenRouter",
        "openai" => "OpenAI",
        _ => "TypeSafe",
    };
    let needs_key = matches!(route, "typesafe" | "openrouter" | "openai") && !keyed(route);
    let missing = needs_key.then(|| {
        let other = ["typesafe", "openrouter", "openai"]
            .into_iter()
            .find(|id| *id != route && keyed(id));
        kit.warning(
            format!("No {} API key", named(route)),
            "Turning anything on below has no effect until there is one. Add a key, or switch to a judge that has what it needs.",
        )
        .below(
            row()
                .gap(8.0)
                .child(
                    pill_button(t, "set-judge-key", "Add a key", None, true)
                        .on_press(|s: &mut AppState| open_page(s, SettingsPage::ApiKeys)),
                )
                .child(kit.button(
                    "set-judge-other",
                    other.map_or("Use your text model".to_owned(), |id| {
                        format!("Use {}", named(id))
                    }),
                    move |s, _| s.save_core("typesafe_provider", other.unwrap_or("text_model")),
                )),
        )
        .el()
    });

    let known = s.set_deep.fast_judge_opts.as_ref();
    let chosen = known.map(|all| &all.selected);
    let about = match chosen {
        _ if route == "remote_host" => "The paired computer answers Fast judgments.".to_owned(),
        Some(to) if to.local => format!("{} answers on this computer.", to.model),
        Some(to) => format!(
            "Answers come from {} ({}).",
            if to.model.is_empty() {
                &to.name
            } else {
                &to.model
            },
            to.host
        ),
        None => "Choose where to run Fast judgments.".into(),
    };
    let key_word = |id: &str| if keyed(id) { "key set" } else { "no key" };
    let typesafe = format!("Direct · {}", key_word("typesafe"));
    let openrouter = format!("Same model · {}", key_word("openrouter"));
    let openai = format!("Decisions · {}", key_word("openai"));
    let mut routes = vec![
        ("typesafe", "TypeSafe", typesafe.as_str()),
        ("openrouter", "OpenRouter", openrouter.as_str()),
        ("openai", "OpenAI", openai.as_str()),
        ("text_model", "Your text model", "Already set up"),
    ];
    if route == "remote_host" {
        routes.push(("remote_host", "Paired computer", "Set in Remote engine"));
    }
    let testing = s.set_deep.fast_judge_verifying;
    let mut tile = kit.tile(&icons::ZAP, "Judge", about);
    if let Some(to) = chosen.cloned() {
        tile = tile.side(kit.button(
            "set-verify-judge",
            if testing { "Testing…" } else { "Test" },
            move |s, _| {
                if let Some(b) = s.backend.clone() {
                    s.set_deep.fast_judge_verifying = true;
                    s.set_deep.fast_judge_verify = None;
                    b.verify_fast_judge(to.clone());
                }
            },
        ));
    }
    tile = tile.below(
        kit.options("set-judge", &routes, route, true, |s, route, _| {
            s.save_core("typesafe_provider", route);
        }),
    );
    if route == "text_model" {
        let model = |to: Option<&ow_ai::judge::JudgeDestination>| {
            to.map(|to| {
                let model = to.model.rsplit('/').next().unwrap_or_default();
                format!("{} · {model}", to.name)
            })
            .unwrap_or_default()
        };
        let (meeting, cleanup) = (
            model(known.map(|all| &all.meeting)),
            model(known.map(|all| &all.cleanup)),
        );
        tile = tile.below(kit.options(
            "set-judge-text",
            &[
                ("meeting", "AI insights model", meeting.as_str()),
                ("cleanup", "AI cleanup model", cleanup.as_str()),
            ],
            s.set_deep.core_str("typesafe_text_model"),
            true,
            |s, which, _| s.save_core("typesafe_text_model", which),
        ));
    }
    if let Some(answer) = &s.set_deep.fast_judge_verify {
        tile = tile.below(row().child(badge(
            answer.message.clone(),
            if answer.ok { t.green_text } else { t.red_text },
            if answer.ok { t.green_wash } else { t.red_wash },
        )));
    }

    let feature = |key, mark, words| kit.core_toggle(key, mark, words).enabled(live);
    col()
        .children(missing)
        .child(tile.el())
        .child(kit.group(
            "Features",
            "Meeting checks run only on a model on this computer. Route by voice can use any judge.",
        ))
        .child(kit.pair(
            kit.core_toggle(
                "typesafe_enabled",
                &icons::ZAP,
                [
                    "Live checks",
                    "The main switch for Fast judgments, Route by voice included. Answers narrow yes/no questions about a minute of transcript. It never writes text.",
                ],
            )
            .badge("Experimental"),
            feature(
                "typesafe_topic_shift_enabled",
                &icons::LIST,
                [
                    "Semantic topic changes",
                    "Fires early checkpoints on a judged topic change instead of word overlap, and falls back to word overlap if no answer arrives.",
                ],
            )
            .badge("Experimental"),
        ))
        .child(kit.pair(
            feature(
                "typesafe_voice_commands_enabled",
                &icons::MIC,
                [
                    "Spoken instructions",
                    "Say “Note taker, mark that as a decision”, “…add an action item” or “…new topic: budget”. Only segments naming the assistant are judged.",
                ],
            )
            .badge("Experimental"),
            feature(
                "typesafe_citations_enabled",
                &icons::CHECK,
                [
                    "Advisory citation checks",
                    "Gives the judge generated claims and their cited excerpts. Flags weak evidence without changing the claim.",
                ],
            ),
        ))
        .child(kit.pair(
            feature(
                "typesafe_semantic_search_enabled",
                &icons::SEARCH,
                [
                    "Semantic history search",
                    "Gives the judge your search and shortlisted past excerpts to rank by meaning. Keyword search stays available.",
                ],
            ),
            feature(
                "typesafe_question_radar_enabled",
                &icons::MESSAGE,
                [
                    "Open questions radar",
                    "Gives the judge a minute of transcript and tracked questions to find unanswered questions and suggest answers.",
                ],
            ),
        ))
        .child(
            feature(
                "typesafe_highlights_enabled",
                &icons::STAR,
                [
                    "Live highlight pulses",
                    "Gives the judge a minute of transcript to mark decisions, disagreements, dated commitments, numbers and takeaways. Click a pulse to play that moment.",
                ],
            )
            .el(),
        )
}

// -----------------------------------------------------------------------------
// After the meeting
// -----------------------------------------------------------------------------

fn set_review(s: &mut AppState, on: bool) {
    s.set_deep.review_consent_open = false;
    s.save_core_all([
        ("meeting_insight_review", json!(on)),
        (
            "meeting_insight_review_consent",
            json!(if on { REVIEW_CONSENT } else { "" }),
        ),
    ]);
}

const VIEWS: [&str; 3] = [
    "meeting_report_ribbon",
    "meeting_report_brief",
    "meeting_report_signal",
];

#[must_use]
pub fn after(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let reports = s.set_deep.core_on("meeting_end_report");
    let reviews = s.set_deep.core_on("meeting_insight_review")
        && s.set_deep.core_str("meeting_insight_review_consent") == REVIEW_CONSENT;
    let mut review = kit
        .toggle(
            "set-meeting_insight_review",
            &icons::ZAP,
            [
                "Review uncertain insights at the end",
                if reviews && !s.set_deep.core_on("typesafe_enabled") {
                    "Review is paused while Fast judgments is off."
                } else {
                    "For new meetings. Gives a model on this computer relevant excerpts, speaker names and insights to find ambiguities, and asks the three highest-priority questions first. No audio is sent. Needs AI insights and Fast judgments."
                },
            ],
            reviews,
            |s, on| {
                if on {
                    s.set_deep.review_consent_open = true;
                } else {
                    set_review(s, false);
                }
            },
        )
        .badge("Experimental");
    if s.set_deep.review_consent_open && !reviews {
        review = review
            .below(kit.note(
                "For future meetings with AI insights on, let a local model review relevant transcript excerpts, speaker names and generated insights? Audio stays out of the review. Saving the meeting does not depend on the result.",
            ))
            .below(
                row()
                    .gap(8.0)
                    .child(kit.button("set-review-cancel", "Cancel", |s, _| {
                        s.set_deep.review_consent_open = false;
                    }))
                    .child(
                        pill_button(t, "set-review-enable", "Enable review", None, true)
                            .on_press(|s: &mut AppState| set_review(s, true)),
                    ),
            );
    }
    if reviews {
        review = review.below(kit.field(
            "Sensitivity",
            kit.core_choice(
                "meeting_insight_review_sensitivity",
                "Sensitivity",
                &[("normal", "Normal"), ("thorough", "Thorough")],
                true,
            ),
        ));
    }
    let view = |key: &'static str, mark, words: [&str; 2]| {
        kit.toggle(
            &format!("set-{key}"),
            mark,
            words,
            s.set_deep.core_on(key),
            move |s, on| {
                // A report needs at least one view.
                let last = !on
                    && VIEWS
                        .iter()
                        .all(|other| *other == key || !s.set_deep.core_on(other));
                if !last {
                    s.save_core(key, on);
                }
            },
        )
        .enabled(reports)
    };
    col()
        .child(kit.group(
            "After the meeting",
            "Live captions stay on short chunks so text appears quickly. These steps run afterward.",
        ))
        .child(kit.pair(
            kit.core_toggle(
                "meeting_end_redecode",
                &icons::REFRESH,
                [
                    "Re-transcribe the full recording",
                    "After a meeting ends, recut the continuous session audio on longer quiet gaps and re-transcribe with your meeting speech engine. Live capture is unchanged.",
                ],
            ),
            kit.core_toggle(
                "meeting_end_polish",
                &icons::WAND_SPARKLES,
                [
                    "Clean up the transcript with the LLM",
                    "Rewrites the finished transcript for readability. Needs AI insights on for the meeting.",
                ],
            ),
        ))
        .child(kit.pair(
            kit.core_toggle(
                "meeting_end_report",
                &icons::FILE_TEXT,
                [
                    "Write the final report",
                    "Topic, summary, and cards, generated once live captions finish. Needs AI insights on for the meeting.",
                ],
            ),
            review,
        ))
        .child(kit.group(
            "Report views",
            "Each enabled view is generated when the meeting ends. At least one view stays on.",
        ))
        .child(kit.pair(
            view(
                VIEWS[0],
                &icons::AUDIO_LINES,
                [
                    "Ribbon",
                    "Timeline walk. Adds timeline beats and polished minutes, which is the main token cost.",
                ],
            ),
            view(
                VIEWS[1],
                &icons::FILE_TEXT,
                [
                    "Brief",
                    "One-page editorial summary. Reuses the same cards as Signal.",
                ],
            ),
        ))
        .child(
            view(
                VIEWS[2],
                &icons::LAYOUT_GRID,
                [
                    "Signal",
                    "One-screen glance. Reuses the same cards as Brief.",
                ],
            )
            .el(),
        )
        .child(kit.group("Past meetings", ""))
        .child(
            kit.core_toggle(
                "confirm_meeting_delete",
                &icons::TRASH,
                [
                    "Ask before deleting a meeting",
                    "Confirm before removing a past meeting. Without asking, its saved recordings stay on disk.",
                ],
            )
            .el(),
        )
}

// -----------------------------------------------------------------------------
// Dashboard
// -----------------------------------------------------------------------------

#[must_use]
pub fn dashboard(kit: &Kit) -> El {
    let (s, t, st) = (kit.s, kit.t, &kit.s.settings);
    let status = s.server_statuses.as_ref().map(|all| &all.meeting_dashboard);
    let running = status.is_some_and(|d| d.running);
    let waits = status.is_some_and(|d| d.auto_start);
    let access = kit
        .tile(
            &icons::SHIELD,
            "Who can open the dashboard",
            if running {
                "Stop browser sharing before changing who can open the dashboard."
            } else {
                "Localhost keeps the live dashboard on this computer. Sharing serves it to other devices on your local network."
            },
        )
        .below(kit.choice(
            "set-dashboard-bind",
            "Who can open the dashboard",
            &[
                ("localhost", "Localhost only (this computer)"),
                ("lan", "Share on local network"),
            ],
            &st.meeting_dashboard_bind,
            !running,
            |s, bind| save!(s, meeting_dashboard_bind: bind.to_owned()),
        ));
    let access = if st.meeting_dashboard_bind == "lan" {
        access.below(
            text(
                "This is plain HTTP: anyone on your network who has the link can read the meeting.",
            )
            .font(font(12.0, 500.0).lh(16.0))
            .color(t.amber_text)
            .wrap()
            .w_full(),
        )
    } else {
        access
    };
    col()
        .child(kit.group("Browser sharing", ""))
        .child(
            kit.toggle(
                "set-dashboard",
                &icons::GLOBE,
                [
                    "Share meetings in browser",
                    "Start a browser dashboard and guest link when a meeting begins so others can follow without installing RustyWhisper. Keep off for private in-app meetings.",
                ],
                running || waits,
                |s, on| {
                    if let Some(b) = s.backend.clone() {
                        b.set_server_enabled("meeting_dashboard".into(), on);
                    }
                },
            )
            .below(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        kit.note(if running {
                            "Running now."
                        } else if waits {
                            "Starts with your next meeting."
                        } else {
                            "Stopped."
                        })
                        .grow(1.0)
                        .min_w(0.0),
                    )
                    .children(running.then(|| {
                        kit.button("set-dashboard-open", "Open dashboard", |s, _| {
                            if let Some(b) = s.backend.clone() {
                                b.open_meeting_dashboard("live".into());
                            }
                        })
                    })),
            )
            .el(),
        )
        .child(kit.group("Access", ""))
        .child(access.el())
        .child(kit.group("Port", ""))
        .child(
            kit.tile(
                &icons::SERVER,
                "Dashboard port",
                if running {
                    "Stop browser sharing before changing the port."
                } else {
                    "0 lets the meeting server pick a free port each session. Pick a fixed port, 1024 to 65535, only if you need a stable link."
                },
            )
            .side(kit.number(
                "set-dashboard-port",
                "Dashboard port",
                st.meeting_dashboard_port.into(),
                (0..=65_535, 1),
                !running,
                |s, port| {
                    // The ports below 1024 belong to the system.
                    let port = if port == 0 { 0 } else { port.clamp(1024, 65_535) as u16 };
                    save!(s, meeting_dashboard_port: port);
                },
            ))
            .el(),
        )
}
