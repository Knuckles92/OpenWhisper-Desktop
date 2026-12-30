//! Meeting Setup Wizard, Finalization Progress & Checklist, MCP Agent Card & Reasoning Levels,
//! Interrupted Meeting Recovery, Screenshots Gallery, Reader/Annotations Editor, Custom Reports,
//! and Multi-Select Past Meetings Archive ZIP Export.

use crate::bridge_meeting::{
    meeting_agent_levels_sync, meeting_processing_failed, meeting_shot_media_key,
};
use crate::icons;
use crate::media::make_demo_screenshot;
use crate::state::{AppState, SettingsGroup, ToastTone};
use crate::state_meeting::{
    FinishingMeetingState, MeetingSetupPhase, NoteTakerChoice, READER_TURNS_PER_PAGE,
    ReaderEditorMode,
};
use crate::theme::{Theme, font};
use crate::widgets::{
    badge, card, danger_button, divider, fmt_clock, icon_button, markdown_view, modal_shell,
    pill_button, ref_chip, scroll_area, section_label, short_timestamp, single_line_input, switch,
};
use ow_app::controller::UiMeetingDetail;
use ow_audio::meeting::setup::{CheckResult, Signal};
use ow_automation::mcp::setup::{MeetingAgentAccess, MeetingAgentAction};
use ow_core::ReasoningEffort;
use ow_db::history::RecordAnnotationEdit;
use ow_meeting::export::{ReaderFormat, format_elapsed};
use ow_meeting::state::FinalizationStepState;
use ow_meeting::state::reader::{ReaderLine, ReaderSpeaker};
use rune::{Color, El, SurfaceFit, TextEdit, Tx, col, el, icon, row, text, text_input};

// -----------------------------------------------------------------------------
// Top-level Modal Router (mounted by `shell.rs`)
// -----------------------------------------------------------------------------

#[must_use]
pub fn overlay_modal(s: &AppState, t: &Theme, size: [f32; 2]) -> Option<El> {
    if s.mtg_deep.delete_confirm_id.is_some() {
        return Some(delete_confirm_modal(s, t, size));
    }
    if s.mtg_deep.setup.open {
        return Some(setup_wizard_modal(s, t, size));
    }
    if s.mtg_deep.agent.setup_modal_open {
        return Some(agent_setup_modal(s, t, size));
    }
    if s.mtg_deep.recovery.modal_open {
        return Some(recovery_modal(s, t, size));
    }
    if s.mtg_deep.reader_editor.is_some() {
        return Some(reader_editor_modal(s, t, size));
    }
    if s.mtg_deep.screenshots.gallery_open {
        return Some(screenshots_gallery_modal(s, t, size));
    }
    if s.mtg_deep.archive_export.open {
        return Some(archive_export_modal(s, t, size));
    }
    None
}

/// Dismiss the top-most Meeting overlay modal (returns `true` if one was closed).
pub fn dismiss_top_overlay(s: &mut AppState) -> bool {
    if s.mtg_deep.delete_confirm_id.is_some() {
        s.mtg_deep.delete_confirm_id = None;
        return true;
    }
    if s.mtg_deep.setup.open {
        s.mtg_deep.setup.open = false;
        return true;
    }
    if s.mtg_deep.agent.setup_modal_open {
        s.mtg_deep.agent.setup_modal_open = false;
        return true;
    }
    if s.mtg_deep.recovery.modal_open {
        s.mtg_deep.recovery.modal_open = false;
        return true;
    }
    if s.mtg_deep.reader_editor.is_some() {
        s.mtg_deep.reader_editor = None;
        return true;
    }
    if s.mtg_deep.screenshots.gallery_open {
        s.mtg_deep.screenshots.gallery_open = false;
        return true;
    }
    if s.mtg_deep.archive_export.open {
        s.mtg_deep.archive_export.open = false;
        return true;
    }
    false
}

// -----------------------------------------------------------------------------
// Shared Helpers & Progress Bar (grow-based, zero `.w_pct()` / `.clip()`)
// -----------------------------------------------------------------------------

#[must_use]
pub fn progress_bar(
    t: &Theme,
    key: impl Into<String>,
    frac: f32,
    fill_color: Color,
    height: f32,
) -> El {
    let f = frac.clamp(0.0, 1.0);
    let mut bar = row()
        .key(key.into())
        .w_full()
        .h(height)
        .radius(height * 0.5)
        .fill(t.field)
        .border(1.0, t.border);
    if f > 0.001 {
        bar = bar.child(
            el().key("bar-fill")
                .grow(f)
                .h_full()
                .radius(height * 0.5)
                .fill(fill_color),
        );
    }
    if 1.0 - f > 0.001 {
        bar = bar.child(el().key("bar-rest").grow(1.0 - f).h_full());
    }
    bar
}

#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[must_use]
pub fn format_shot_time(seconds: u64) -> String {
    fmt_clock(seconds)
}

#[must_use]
pub fn build_reader_markdown(detail: &UiMeetingDetail) -> String {
    let mut out = String::new();
    let title = if detail.title.trim().is_empty() {
        "Untitled Meeting"
    } else {
        detail.title.trim()
    };
    out.push_str(&format!("# {title}\n\n"));
    if let Some(r) = &detail.reference {
        out.push_str(&format!("- **Reference:** `{r}`\n"));
    }
    out.push_str(&format!(
        "- **Started:** {}\n- **Duration:** {}\n- **Speakers:** {}\n- **Words:** {}\n\n",
        detail.started_at,
        fmt_clock(detail.duration_sec.max(0) as u64),
        detail.speaker_count,
        detail.word_count
    ));
    if let Some(rep) = &detail.reader_report {
        if !rep.brief.trim().is_empty() {
            out.push_str(&format!("## Meeting Brief\n\n{}\n\n", rep.brief.trim()));
        }
        if !rep.markdown.trim().is_empty() {
            out.push_str(rep.markdown.trim());
            out.push_str("\n\n");
        }
    } else {
        if !detail.notes_markdown.trim().is_empty() {
            out.push_str(&format!("## Notes\n\n{}\n\n", detail.notes_markdown.trim()));
        }
        if !detail.summary_markdown.trim().is_empty() {
            out.push_str(&format!(
                "## Summary\n\n{}\n\n",
                detail.summary_markdown.trim()
            ));
        }
    }
    if let Some(ann) = &detail.agent_annotation {
        let has_content = ann.summary.as_deref().is_some_and(|s| !s.trim().is_empty())
            || ann.notes.as_deref().is_some_and(|s| !s.trim().is_empty())
            || !ann.tags.is_empty();
        if has_content {
            out.push_str("## Agent Notes\n\n");
            if let Some(sum) = ann.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                out.push_str(&format!("**Summary:** {}\n\n", sum.trim()));
            }
            if !ann.tags.is_empty() {
                out.push_str(&format!("**Tags:** {}\n\n", ann.tags.join(", ")));
            }
            if let Some(notes) = ann.notes.as_deref().filter(|s| !s.trim().is_empty()) {
                out.push_str(notes.trim());
                out.push_str("\n\n");
            }
        }
    }
    if !detail.segments.is_empty() {
        out.push_str("## Transcript\n\n");
        for seg in &detail.segments {
            out.push_str(&format!(
                "[{}] **{}:** {}\n\n",
                format_elapsed(seg.start_sec),
                seg.speaker,
                seg.text.trim()
            ));
        }
    }
    out
}

#[must_use]
pub fn build_reader_txt(detail: &UiMeetingDetail) -> String {
    let mut out = String::new();
    let title = if detail.title.trim().is_empty() {
        "Untitled Meeting"
    } else {
        detail.title.trim()
    };
    out.push_str(title);
    out.push('\n');
    out.push_str(&"=".repeat(title.chars().count().clamp(3, 72)));
    out.push_str("\n\n");
    if !detail.notes_markdown.trim().is_empty() {
        out.push_str("NOTES\n-----\n");
        out.push_str(detail.notes_markdown.trim());
        out.push_str("\n\n");
    }
    if !detail.segments.is_empty() {
        out.push_str("TRANSCRIPT\n----------\n");
        for seg in &detail.segments {
            out.push_str(&format!(
                "[{}] {}: {}\n",
                format_elapsed(seg.start_sec),
                seg.speaker,
                seg.text.trim()
            ));
        }
    }
    out
}

#[must_use]
pub fn build_reader_html(detail: &UiMeetingDetail) -> String {
    let esc = |raw: &str| {
        raw.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let title = if detail.title.trim().is_empty() {
        "Untitled Meeting"
    } else {
        detail.title.trim()
    };
    let mut body = format!("<h1>{}</h1>", esc(title));
    if !detail.notes_markdown.trim().is_empty() {
        body.push_str("<h2>Notes</h2><pre>");
        body.push_str(&esc(detail.notes_markdown.trim()));
        body.push_str("</pre>");
    }
    if !detail.summary_markdown.trim().is_empty() {
        body.push_str("<h2>Summary</h2><pre>");
        body.push_str(&esc(detail.summary_markdown.trim()));
        body.push_str("</pre>");
    }
    if !detail.segments.is_empty() {
        body.push_str("<h2>Transcript</h2>");
        for seg in &detail.segments {
            body.push_str(&format!(
                "<p><code>[{}]</code> <strong>{}</strong>: {}</p>",
                format_elapsed(seg.start_sec),
                esc(&seg.speaker),
                esc(seg.text.trim())
            ));
        }
    }
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{}</title></head><body>{}</body></html>",
        esc(title),
        body
    )
}

// -----------------------------------------------------------------------------
// 1. Meeting Setup Wizard Modal (mirrors `MeetingSetup.tsx`)
// -----------------------------------------------------------------------------

fn signal_label(sig: Signal) -> &'static str {
    match sig {
        Signal::Detected => "Signal detected",
        Signal::Quiet => "No signal detected",
        Signal::NoBlocks => "No audio received",
        Signal::OpenFailed => "Could not open",
        Signal::ToneFailed => "Could not play the test sound",
        Signal::Disabled => "Off for this meeting",
        Signal::Unchecked => "Not checked",
    }
}

fn audio_advice(audio: Option<&CheckResult>) -> String {
    let Some(a) = audio else {
        return String::new();
    };
    let mut lines = Vec::new();
    if a.microphone != Signal::Detected {
        lines.push(if a.microphone == Signal::Quiet {
            "Speak closer to the microphone or turn up the input level."
        } else {
            "Check the selected microphone and microphone access."
        });
    }
    if !matches!(a.system_audio, Signal::Detected | Signal::Disabled) {
        lines
            .push("Select your speakers or headphones as the default output and check the volume.");
    }
    lines.join(" ")
}

fn close_setup_cancel(s: &mut AppState, _tx: &mut Tx) {
    if s.mtg_deep.setup.phase == MeetingSetupPhase::Close {
        return;
    }
    if let (Some(b), Some(sid)) = (s.backend.clone(), s.mtg_deep.setup.session_id.clone()) {
        s.mtg_deep.setup.phase = MeetingSetupPhase::Close;
        b.close_meeting_setup(sid, false, false, false);
    } else {
        s.mtg_deep.setup.close_local();
    }
}

fn setup_wizard_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let st = &s.mtg_deep.setup;
    let starting = st.starting();
    let system = s.mtg_deep.capture_system_audio;
    let offline =
        s.settings.hf_access_policy == "offline" || s.settings.hf_access_policy == "never";
    let busy = st.is_busy();
    let action = st.action();
    let sample = st.audio_sample;
    let audio = st.audio_result.as_ref();

    // Section 1: Speech transcription & speaker diarization readiness
    let mut models_card = card(t)
        .key("mset-models-card")
        .gap(10.0)
        .child(section_label(t, "SPEECH & SPEAKER IDENTIFICATION"));

    if let Some(models) = &st.models {
        let packages = &models.missing;
        let speakers = models.speakers.as_ref();
        let need_speakers = speakers.is_some_and(|sp| !sp.model_ready || !sp.runtime_ready);
        let can_download = !packages.is_empty()
            || (need_speakers && speakers.is_some_and(|sp| sp.blocked.is_none()));
        let blocked = offline && packages.iter().any(|p| p.kind == "model");

        let speech_line = if let Some(err) = &models.speech_error {
            err.clone()
        } else if !packages.is_empty() {
            format!("{} · Download needed", models.speech)
        } else if models.remote {
            format!("{} · Ready", models.speech)
        } else {
            format!("{} · Local files ready", models.speech)
        };

        let speaker_line = if let Some(rem) = models.remote_speakers {
            if rem {
                "Available on the paired computer".to_string()
            } else {
                "Unavailable on the paired computer. The meeting will use Me and Others."
                    .to_string()
            }
        } else if let Some(sp) = speakers {
            if let Some(reason) = &sp.blocked {
                reason.clone()
            } else if need_speakers {
                format!("Download needed ({})", format_bytes(sp.download_bytes))
            } else {
                "Local model installed".to_string()
            }
        } else {
            "Off (Me and Others)".to_string()
        };

        models_card = models_card
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .gap(8.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text("Speech transcription")
                                    .font(font(13.0, 600.0))
                                    .color(t.text),
                            )
                            .child(
                                text(speech_line)
                                    .font(font(12.0, 420.0))
                                    .color(if models.speech_error.is_some() {
                                        t.red_text
                                    } else {
                                        t.muted
                                    })
                                    .wrap()
                                    .w_full(),
                            ),
                    )
                    .child(badge(
                        if models.speech_error.is_some() {
                            "Error"
                        } else if packages.is_empty() {
                            "Ready"
                        } else {
                            "Missing"
                        },
                        if models.speech_error.is_some() {
                            t.red_text
                        } else if packages.is_empty() {
                            t.green_text
                        } else {
                            t.amber_text
                        },
                        if models.speech_error.is_some() {
                            t.red_wash
                        } else if packages.is_empty() {
                            t.green_wash
                        } else {
                            t.amber_wash
                        },
                    )),
            )
            .child(divider(t))
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .gap(8.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text("Live speaker labels")
                                    .font(font(13.0, 600.0))
                                    .color(t.text),
                            )
                            .child(
                                text(speaker_line)
                                    .font(font(12.0, 420.0))
                                    .color(t.muted)
                                    .wrap()
                                    .w_full(),
                            ),
                    )
                    .child(badge(
                        if !need_speakers && models.remote_speakers != Some(false) {
                            "Ready"
                        } else {
                            "Setup"
                        },
                        if !need_speakers && models.remote_speakers != Some(false) {
                            t.green_text
                        } else {
                            t.amber_text
                        },
                        if !need_speakers && models.remote_speakers != Some(false) {
                            t.green_wash
                        } else {
                            t.amber_wash
                        },
                    )),
            );

        for pkg in packages {
            let source = if pkg.kind == "model" {
                "Hugging Face"
            } else {
                "GitHub"
            };
            models_card = models_card.child(
                text(format!(
                    "• {} · {} · {source}",
                    pkg.name,
                    format_bytes(pkg.size_bytes)
                ))
                .key(format!("mset-pkg-{}", pkg.id))
                .font(font(11.5, 430.0))
                .color(t.faint),
            );
        }
        if need_speakers
            && let Some(sp) = speakers
            && sp.blocked.is_none()
        {
            models_card = models_card.child(
                text(format!(
                    "• Speaker files · {} · Hugging Face and GitHub",
                    format_bytes(sp.download_bytes)
                ))
                .key("mset-pkg-speakers")
                .font(font(11.5, 430.0))
                .color(t.faint),
            );
        }
        if blocked {
            models_card = models_card.child(
                text("Speech model downloads are disabled in Downloads settings.")
                    .font(font(12.0, 500.0))
                    .color(t.amber_text)
                    .wrap()
                    .w_full(),
            );
        }

        let missing_ids: Vec<String> = packages.iter().map(|p| p.id.clone()).collect();
        let install_sp = need_speakers && speakers.is_some_and(|sp| sp.blocked.is_none());
        let mut dl_row = row().w_full().gap(8.0).center_y().flex_wrap();
        if can_download && !blocked {
            dl_row = dl_row.child(
                pill_button(
                    t,
                    "mset-download",
                    if st.phase == MeetingSetupPhase::Download {
                        "Downloading…"
                    } else {
                        "Download missing files"
                    },
                    Some(&icons::DOWNLOAD),
                    false,
                )
                .on_press(move |s: &mut AppState| {
                    if s.mtg_deep.setup.is_busy() {
                        return;
                    }
                    let Some(sid) = s.mtg_deep.setup.session_id.clone() else {
                        return;
                    };
                    if let Some(b) = s.backend.clone() {
                        s.mtg_deep.setup.phase = MeetingSetupPhase::Download;
                        s.mtg_deep.setup.error = None;
                        if missing_ids.is_empty() && install_sp {
                            s.mtg_deep.setup.download_message =
                                "Installing the speaker identification model…".to_string();
                            b.install_speaker_model(true);
                        } else {
                            s.mtg_deep.setup.download_message =
                                "Preparing meeting files…".to_string();
                            b.prepare_meeting_setup_files(sid, missing_ids.clone(), install_sp);
                        }
                    }
                }),
            );
        }
        if !models.ready && !busy {
            dl_row = dl_row.child(
                pill_button(
                    t,
                    "mset-recheck",
                    "Recheck speech and speakers",
                    Some(&icons::REFRESH),
                    false,
                )
                .on_press(|s: &mut AppState| {
                    if let (Some(b), Some(sid)) =
                        (s.backend.clone(), s.mtg_deep.setup.session_id.clone())
                    {
                        s.mtg_deep.setup.phase = MeetingSetupPhase::Inspect;
                        s.mtg_deep.setup.error = None;
                        b.inspect_meeting_setup(sid);
                    }
                }),
            );
        }
        if can_download || !models.ready {
            models_card = models_card.child(dl_row);
        }
        if st.phase == MeetingSetupPhase::Download {
            let pct = st.speaker_progress_pct.unwrap_or(35);
            models_card = models_card
                .child(progress_bar(
                    t,
                    "mset-dl-bar",
                    f32::from(pct) / 100.0,
                    t.accent,
                    7.0,
                ))
                .child(
                    text(format!(
                        "{} The current download continues if you close setup.",
                        st.download_message
                    ))
                    .font(font(11.5, 450.0))
                    .color(t.accent_soft)
                    .wrap()
                    .w_full(),
                );
        }
    } else if st.phase == MeetingSetupPhase::Inspect {
        models_card = models_card.child(
            text("Checking speech and speaker identification…")
                .font(font(12.5, 450.0))
                .color(t.muted),
        );
    } else if s.backend.is_none() {
        // Offline / demo mode preview
        models_card = models_card.child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Parakeet TDT 0.6B v3 · Local speaker model")
                        .font(font(12.5, 500.0))
                        .color(t.text),
                )
                .child(badge("Ready (Demo)", t.green_text, t.green_wash)),
        );
    }

    // Section 2: Live Microphone & System Audio Check
    let mic_sig = audio.map_or(Signal::Unchecked, |a| a.microphone);
    let sys_sig = audio.map_or(
        if system {
            Signal::Unchecked
        } else {
            Signal::Disabled
        },
        |a| a.system_audio,
    );
    let mic_title = audio
        .filter(|a| !a.microphone_name.is_empty())
        .map(|a| format!("Microphone ({})", a.microphone_name))
        .unwrap_or_else(|| "Microphone".to_string());

    let mic_status_txt = if let Some(sm) = sample {
        if !sm.system {
            "Checking…".to_string()
        } else {
            "Checked".to_string()
        }
    } else {
        signal_label(mic_sig).to_string()
    };
    let sys_status_txt = if let Some(sm) = sample {
        if sm.system {
            "Checking…".to_string()
        } else {
            signal_label(sys_sig).to_string()
        }
    } else {
        signal_label(sys_sig).to_string()
    };

    let mut audio_card = card(t)
        .key("mset-audio-card")
        .gap(10.0)
        .child(section_label(t, "LIVE AUDIO CHECK"))
        .child(
            col()
                .key("mset-mic-block")
                .w_full()
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .gap(8.0)
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(icon(&icons::MIC, 15.0).color(t.accent_soft))
                                .child(text(mic_title).font(font(13.0, 600.0)).color(t.text)),
                        )
                        .child(badge(
                            mic_status_txt,
                            if mic_sig == Signal::Detected {
                                t.green_text
                            } else if sample.is_some_and(|sm| !sm.system) {
                                t.accent_soft
                            } else {
                                t.muted
                            },
                            if mic_sig == Signal::Detected {
                                t.green_wash
                            } else if sample.is_some_and(|sm| !sm.system) {
                                t.tint
                            } else {
                                t.field
                            },
                        )),
                )
                .child(if let Some(sm) = sample {
                    progress_bar(
                        t,
                        "mset-mic-meter",
                        if !sm.system { sm.level } else { 0.0 },
                        t.green,
                        8.0,
                    )
                } else {
                    el().key("mset-mic-meter-idle")
                }),
        )
        .child(divider(t))
        .child(
            col()
                .key("mset-sys-block")
                .w_full()
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .gap(8.0)
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(icon(&icons::VOLUME, 15.0).color(t.accent_soft))
                                .child(text("System audio").font(font(13.0, 600.0)).color(t.text)),
                        )
                        .child(badge(
                            sys_status_txt,
                            if sys_sig == Signal::Detected {
                                t.green_text
                            } else if sample.is_some_and(|sm| sm.system) {
                                t.accent_soft
                            } else {
                                t.muted
                            },
                            if sys_sig == Signal::Detected {
                                t.green_wash
                            } else if sample.is_some_and(|sm| sm.system) {
                                t.tint
                            } else {
                                t.field
                            },
                        )),
                )
                .child(
                    if let Some(sm) = sample
                        && system
                    {
                        progress_bar(
                            t,
                            "mset-sys-meter",
                            if sm.system { sm.level } else { 0.0 },
                            t.accent,
                            8.0,
                        )
                    } else {
                        el().key("mset-sys-meter-idle")
                    },
                ),
        );

    if audio.is_none() && sample.is_none() {
        audio_card = audio_card.child(
            text(format!(
                "Speak into your microphone when prompted. {}Test audio is discarded.",
                if system {
                    "OpenWhisper then plays a short tone to check system audio. "
                } else {
                    ""
                }
            ))
            .font(font(12.0, 420.0).lh(17.5))
            .color(t.muted)
            .wrap()
            .w_full(),
        );
    }

    let hint = if st.phase == MeetingSetupPhase::Close {
        if sample.is_some() {
            "Closing the audio check…".to_string()
        } else {
            "Closing…".to_string()
        }
    } else if let Some(sm) = sample {
        let secs = sm.remaining_ms.div_ceil(1000);
        format!(
            "{} {secs} s left.",
            if sm.system {
                "Checking system audio with a short tone."
            } else {
                "Say a few words into your microphone."
            }
        )
    } else if action.is_some_and(|a| a.capture_only) {
        "This records locally without notes. Install the speech files later and recover the meeting to transcribe it.".to_string()
    } else if action.is_some_and(|a| a.complete) {
        "Ready to start a meeting.".to_string()
    } else if action.is_some()
        && st.models.as_ref().is_some_and(|m| m.ready)
        && audio.is_some_and(|a| a.microphone == Signal::Detected)
        && !system
    {
        "Microphone ready. Check system audio before using it in a future meeting.".to_string()
    } else {
        audio_advice(audio)
    };

    audio_card = audio_card.child(
        row()
            .w_full()
            .center_y()
            .gap(10.0)
            .child(
                pill_button(
                    t,
                    "mset-check-audio",
                    if audio.is_some() {
                        "Check audio again"
                    } else {
                        "Check audio"
                    },
                    Some(&icons::AUDIO_LINES),
                    false,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if s.mtg_deep.setup.is_busy() {
                        return;
                    }
                    let sys = s.mtg_deep.capture_system_audio;
                    if let (Some(b), Some(sid)) =
                        (s.backend.clone(), s.mtg_deep.setup.session_id.clone())
                    {
                        s.mtg_deep.setup.phase = MeetingSetupPhase::Check;
                        s.mtg_deep.setup.audio_result = None;
                        s.mtg_deep.setup.error = None;
                        s.mtg_deep.setup.audio_sample =
                            Some(crate::state_meeting::AudioCheckSample {
                                system: false,
                                remaining_ms: 6000,
                                level: 0.0,
                            });
                        b.check_meeting_audio(sid, sys);
                    } else {
                        s.mtg_deep.setup.audio_result = Some(CheckResult {
                            microphone: Signal::Detected,
                            microphone_name: "Demo Microphone".to_string(),
                            system_audio: if sys {
                                Signal::Detected
                            } else {
                                Signal::Disabled
                            },
                        });
                        s.toast("Audio check passed (demo)", ToastTone::Success, tx);
                    }
                }),
            )
            .child(
                text(hint)
                    .font(font(12.0, 440.0).lh(17.0))
                    .color(t.muted)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
            ),
    );

    if let Some(err) = &st.error {
        audio_card = audio_card.child(
            el().key("mset-error-box")
                .w_full()
                .padding(10.0)
                .radius(8.0)
                .fill(t.red_wash)
                .border(1.0, t.red.alpha(0.5))
                .child(
                    text(err.clone())
                        .font(font(12.0, 500.0))
                        .color(t.red_text)
                        .wrap()
                        .w_full(),
                ),
        );
    }

    // Footer buttons
    let primary_label =
        action
            .map(|a| a.label)
            .unwrap_or(if starting { "Start Meeting" } else { "Done" });
    let primary_enabled = if s.backend.is_none() {
        true
    } else {
        action.is_some() && !busy
    };

    let footer = row()
        .key("mset-footer")
        .w_full()
        .justify_end()
        .gap(8.0)
        .child(
            pill_button(
                t,
                "mset-back",
                if starting { "Back" } else { "Close" },
                None,
                false,
            )
            .on_press(close_setup_cancel),
        )
        .child(
            pill_button(
                t,
                "mset-confirm",
                primary_label,
                Some(if starting {
                    &icons::PLAY
                } else {
                    &icons::CHECK
                }),
                primary_enabled,
            )
            .opacity(if primary_enabled { 1.0 } else { 0.45 })
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if s.backend.is_none() {
                    s.mtg_deep.setup.close_local();
                    if starting {
                        s.meeting_recording = true;
                        s.toast("Started demo meeting", ToastTone::Success, tx);
                    }
                    return;
                }
                if s.mtg_deep.setup.is_busy() {
                    return;
                }
                let Some(act) = s.mtg_deep.setup.action() else {
                    return;
                };
                if let (Some(b), Some(sid)) =
                    (s.backend.clone(), s.mtg_deep.setup.session_id.clone())
                {
                    s.mtg_deep.setup.phase = MeetingSetupPhase::Close;
                    b.close_meeting_setup(sid, act.complete, starting, act.capture_only);
                }
            }),
        );

    let body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(models_card)
        .child(audio_card)
        .child(footer);

    modal_shell(
        t,
        "meeting-setup-wizard",
        "Set up Meeting Mode",
        ((w - 56.0).min(620.0), (h - 56.0).min(560.0)),
        close_setup_cancel,
        scroll_area("mset-scroll", body),
    )
}

// -----------------------------------------------------------------------------
// 2. Finalization Progress Card & Post-Meeting Step Checklist (`MeetingFinalization.tsx`)
// -----------------------------------------------------------------------------

fn step_status_meta(t: &Theme, status: &str) -> (&'static str, Color, Color) {
    match status {
        "running" => ("In progress", t.accent_soft, t.tint),
        "done" => ("Done", t.green_text, t.green_wash),
        "failed" => ("Failed", t.red_text, t.red_wash),
        "skipped" => ("Skipped", t.faint, t.field),
        _ => ("Queued", t.muted, t.field),
    }
}

fn rerun_action_for_key(key: &str) -> Option<&'static str> {
    match key {
        "redecode" => Some("retranscribe"),
        "cleanup_report" => Some("insights"),
        "speaker_id" => Some("openai_speakers"),
        _ => None,
    }
}

/// Renders the live foreground `FinishingMeeting` card while a meeting is finalizing.
#[must_use]
pub fn finishing_card(s: &AppState, t: &Theme, run: &FinishingMeetingState) -> El {
    let doc = run.finalization.as_ref();
    let steps = doc.map(|d| d.steps.as_slice()).unwrap_or(&[]);
    let active_idx = steps.iter().position(|st| st.status == "running");
    let total = steps.len().max(1);
    let done_count = steps
        .iter()
        .filter(|st| matches!(st.status.as_str(), "done" | "skipped"))
        .count();
    let frac = if let Some(idx) = active_idx {
        ((idx as f32 + 0.5) / total as f32).clamp(0.08, 0.95)
    } else if !steps.is_empty() {
        (done_count as f32 / total as f32).clamp(0.15, 0.95)
    } else {
        0.25
    };
    let step_pill = if let Some(idx) = active_idx {
        format!("Step {} of {}", idx + 1, steps.len())
    } else {
        "In progress".to_string()
    };
    let status_detail = doc
        .and_then(|d| (!d.detail.trim().is_empty()).then_some(d.detail.as_str()))
        .or_else(|| {
            active_idx
                .and_then(|i| steps.get(i))
                .map(|st| st.detail.as_str())
        })
        .unwrap_or(if doc.is_some() {
            "Saving meeting…"
        } else {
            "Finishing the recording and saving audio…"
        });

    let leave_id = run.id.clone();

    let mut box_col = card(t)
        .key("mtg-finishing-card")
        .gap(14.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(10.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(
                            text("Finalizing meeting")
                                .font(font(18.0, 660.0))
                                .color(t.text),
                        )
                        .child(
                            text(run.title.clone())
                                .font(font(13.0, 440.0))
                                .color(t.muted)
                                .truncate(),
                        ),
                )
                .child(badge(step_pill, t.accent_soft, t.tint)),
        )
        .child(progress_bar(t, "mtg-fin-progress", frac, t.accent, 8.0))
        .child(
            text(status_detail.to_string())
                .font(font(12.5, 450.0))
                .color(t.body)
                .wrap()
                .w_full(),
        )
        .child(meeting_steps_list(s, t, None, Some(steps), false));

    let can_skip = doc.is_some_and(|d| d.can_skip);
    if can_skip || run.background_available {
        let skip_id = run.id.clone();
        let mut foot = row().w_full().justify_end().gap(8.0);
        if can_skip {
            foot = foot.child(
                pill_button(
                    t,
                    "mtg-fin-skip",
                    "Skip Waiting",
                    Some(&icons::CHECK),
                    false,
                )
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.skip_meeting_finalization(skip_id.clone());
                    }
                }),
            );
        }
        if run.background_available {
            foot = foot.child(
                pill_button(
                    t,
                    "mtg-fin-bg",
                    "Continue in the background",
                    Some(&icons::CHEVRON_RIGHT),
                    true,
                )
                .on_press(move |s: &mut AppState| {
                    s.mtg_deep.background_dismissed.insert(leave_id.clone());
                    s.mtg_deep.finishing = None;
                }),
            );
        }
        box_col = box_col.child(foot);
    }
    box_col
}

/// Renders the `MeetingSteps` checklist with optional per-step Retry / Run Again buttons.
#[must_use]
pub fn meeting_steps_list(
    s: &AppState,
    t: &Theme,
    meeting_id: Option<&str>,
    steps: Option<&[FinalizationStepState]>,
    allow_actions: bool,
) -> El {
    let fallback: Vec<FinalizationStepState> =
        if steps.is_none_or(<[FinalizationStepState]>::is_empty) && allow_actions {
            vec![
                FinalizationStepState {
                    key: "redecode".to_string(),
                    label: "Transcribe saved audio".to_string(),
                    detail: String::new(),
                    status: "pending".to_string(),
                },
                FinalizationStepState {
                    key: "cleanup_report".to_string(),
                    label: "Generate insights".to_string(),
                    detail: String::new(),
                    status: "pending".to_string(),
                },
            ]
        } else {
            Vec::new()
        };

    let rows: &[FinalizationStepState] = match steps {
        Some(slice) if !slice.is_empty() => slice,
        _ => &fallback,
    };
    let has_saved_steps = steps.is_some_and(|sl| !sl.is_empty());

    let mut list = col().key("mtg-steps-checklist").w_full().gap(6.0);
    for step in rows {
        let action = rerun_action_for_key(&step.key);
        let is_running_now = action.is_some() && s.mtg_deep.rerun_busy.as_deref() == action;
        let effective_status = if is_running_now {
            "running"
        } else {
            step.status.as_str()
        };
        let (st_label, fg, bg) = step_status_meta(t, effective_status);

        let mut right = row().gap(8.0).center_y();
        if has_saved_steps || effective_status == "running" {
            right = right.child(badge(st_label, fg, bg));
        }

        if allow_actions
            && let (Some(mid), Some(act)) = (meeting_id, action)
            && act != "openai_speakers"
        {
            let btn_label = if effective_status == "failed" {
                "Retry"
            } else if act == "insights" {
                "Regenerate Insights"
            } else if effective_status == "done" {
                "Run again"
            } else {
                "Run"
            };
            let mid_owned = mid.to_string();
            let act_owned = act.to_string();
            let busy = s.mtg_deep.rerun_busy.is_some();
            right = right.child(
                pill_button(
                    t,
                    format!("mtg-step-run-{}", step.key),
                    if is_running_now {
                        "Running…"
                    } else {
                        btn_label
                    },
                    Some(&icons::REFRESH),
                    effective_status == "failed",
                )
                .opacity(if busy { 0.55 } else { 1.0 })
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if s.mtg_deep.rerun_busy.is_some() {
                        return;
                    }
                    if let Some(b) = s.backend.clone() {
                        s.mtg_deep.rerun_busy = Some(act_owned.clone());
                        b.rerun_meeting_step(mid_owned.clone(), act_owned.clone());
                    } else {
                        s.toast(format!("Re-ran {act_owned} (demo)"), ToastTone::Info, tx);
                    }
                }),
            );
        }

        list = list.child(
            row()
                .key(format!("mtg-step-{}", step.key))
                .w_full()
                .px(12.0)
                .py(9.0)
                .gap(10.0)
                .center_y()
                .justify_between()
                .radius(10.0)
                .fill(t.surface)
                .border(1.0, t.border)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(step.label.clone())
                                .font(font(12.8, 560.0))
                                .color(t.text),
                        )
                        .child(if effective_status == "failed" && !step.detail.is_empty() {
                            text(step.detail.clone())
                                .font(font(11.5, 440.0))
                                .color(t.red_text)
                                .wrap()
                                .w_full()
                        } else if !step.detail.is_empty() {
                            text(step.detail.clone())
                                .font(font(11.5, 420.0))
                                .color(t.faint)
                                .truncate()
                                .w_full()
                        } else {
                            el()
                        }),
                )
                .child(right),
        );
    }
    list
}

/// Summary banner header above `MeetingSteps` for a finished meeting.
#[must_use]
pub fn processing_status_card(s: &AppState, t: &Theme, detail: &UiMeetingDetail) -> El {
    let failed = meeting_processing_failed(detail);
    let headline = if failed {
        "Meeting saved with issues"
    } else if detail.has_insights {
        "Final Insights Ready"
    } else {
        "Meeting Saved (Transcript Only)"
    };
    let mid = detail.id.clone();
    let busy = s.mtg_deep.rerun_busy.is_some();

    card(t)
        .key("mtg-processing-card")
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(text(headline).font(font(13.5, 640.0)).color(if failed {
                            t.amber_text
                        } else {
                            t.text
                        }))
                        .child(badge(
                            if failed {
                                "Check steps"
                            } else if detail.has_insights {
                                "Complete"
                            } else {
                                "Transcript"
                            },
                            if failed { t.amber_text } else { t.green_text },
                            if failed { t.amber_wash } else { t.green_wash },
                        )),
                )
                .child(
                    pill_button(
                        t,
                        "mtg-rerun-speakers",
                        if s.mtg_deep.rerun_busy.as_deref() == Some("openai_speakers") {
                            "Running…"
                        } else {
                            "Re-run speakers"
                        },
                        Some(&icons::USERS),
                        false,
                    )
                    .opacity(if busy { 0.55 } else { 1.0 })
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if s.mtg_deep.rerun_busy.is_some() {
                            return;
                        }
                        if let Some(b) = s.backend.clone() {
                            s.mtg_deep.rerun_busy = Some("openai_speakers".to_string());
                            b.rerun_meeting_step(mid.clone(), "openai_speakers".to_string());
                        } else {
                            s.toast("Speaker pass requires live backend", ToastTone::Info, tx);
                        }
                    }),
                ),
        )
        .child(meeting_steps_list(
            s,
            t,
            Some(&detail.id),
            detail.finalization.as_ref().map(|f| f.steps.as_slice()),
            true,
        ))
}

// -----------------------------------------------------------------------------
// 3. Custom Meeting Report Generator (`generate_meeting_report`)
// -----------------------------------------------------------------------------

#[must_use]
pub fn custom_report_section(s: &AppState, t: &Theme, meeting_id: &str) -> El {
    let mid = meeting_id.to_string();
    let busy = s.mtg_deep.report_busy;

    let mut presets = row().w_full().gap(6.0).flex_wrap();
    for (key, label, prompt) in [
        (
            "exec",
            "Executive Brief",
            "Write a concise executive brief highlighting decisions, risks, and next steps.",
        ),
        (
            "actions",
            "Action Plan",
            "List every action item with owner, deadline, and supporting context.",
        ),
        (
            "followup",
            "Follow-Up Email",
            "Draft a clear follow-up email summarizing the meeting for attendees.",
        ),
    ] {
        presets = presets.child(
            pill_button(t, format!("mtg-rep-preset-{key}"), label, None, false).on_press(
                move |s: &mut AppState| {
                    s.mtg_deep.report_prompt_input = TextEdit::new(prompt);
                },
            ),
        );
    }

    let mut sec = card(t)
        .key("mtg-custom-report-card")
        .gap(10.0)
        .child(section_label(t, "CUSTOM MEETING REPORT"))
        .child(presets)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "mtg-report-prompt-input",
                        "Describe the custom report you want (e.g. customer recap, engineering decisions)…",
                        &s.mtg_deep.report_prompt_input,
                        |s| &mut s.mtg_deep.report_prompt_input,
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(
                        t,
                        "mtg-report-gen-btn",
                        if busy { "Generating…" } else { "Generate" },
                        Some(&icons::SPARKLES),
                        true,
                    )
                    .opacity(if busy { 0.6 } else { 1.0 })
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if s.mtg_deep.report_busy {
                            return;
                        }
                        let prompt = s.mtg_deep.report_prompt_input.text.trim().to_string();
                        if prompt.is_empty() {
                            s.toast("Enter a report prompt first", ToastTone::Warning, tx);
                            return;
                        }
                        if let Some(b) = s.backend.clone() {
                            s.mtg_deep.report_busy = true;
                            b.generate_meeting_report(mid.clone(), prompt);
                        } else {
                            s.mtg_deep.custom_reports.insert(
                                0,
                                ow_app::phase8_dtos::MeetingCustomReport {
                                    report_id: format!(
                                        "demo-rep-{}",
                                        s.mtg_deep.custom_reports.len() + 1
                                    ),
                                    status: "ready".to_string(),
                                    title: "Custom Meeting Report".to_string(),
                                    markdown: format!(
                                        "### Custom Report\nPrompt: {prompt}\n\n- Demo summary generated offline."
                                    ),
                                },
                            );
                            s.mtg_deep.report_prompt_input = TextEdit::new("");
                            s.toast("Generated demo report", ToastTone::Success, tx);
                        }
                    }),
                ),
        );

    for rep in &s.mtg_deep.custom_reports {
        let copy_md = rep.markdown.clone();
        let save_title = if rep.title.trim().is_empty() {
            "Meeting Report".to_string()
        } else {
            rep.title.clone()
        };
        let save_md = rep.markdown.clone();
        sec = sec.child(
            col()
                .key(format!("mtg-rep-{}", rep.report_id))
                .w_full()
                .padding(12.0)
                .gap(8.0)
                .radius(10.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            text(if rep.title.trim().is_empty() {
                                "Custom Report".to_string()
                            } else {
                                rep.title.clone()
                            })
                            .font(font(13.5, 620.0))
                            .color(t.text),
                        )
                        .child(
                            row()
                                .gap(6.0)
                                .child(
                                    pill_button(
                                        t,
                                        format!("mtg-rep-cp-{}", rep.report_id),
                                        "Copy",
                                        Some(&icons::COPY),
                                        false,
                                    )
                                    .on_press(
                                        move |s: &mut AppState, tx: &mut Tx| {
                                            s.copy_text("mtg-rep-copy", copy_md.clone(), tx);
                                            s.toast("Report copied", ToastTone::Success, tx);
                                        },
                                    ),
                                )
                                .child(
                                    pill_button(
                                        t,
                                        format!("mtg-rep-sv-{}", rep.report_id),
                                        "Save MD",
                                        Some(&icons::SAVE),
                                        false,
                                    )
                                    .on_press(
                                        move |s: &mut AppState| {
                                            if let Some(b) = s.backend.clone() {
                                                s.mtg_deep.reader_saving = true;
                                                b.save_reader_document(
                                                    save_title.clone(),
                                                    ReaderFormat::Md,
                                                    save_md.clone(),
                                                );
                                            }
                                        },
                                    ),
                                ),
                        ),
                )
                .child(markdown_view(
                    t,
                    format!("mtg-rep-md-{}", rep.report_id),
                    &rep.markdown,
                )),
        );
    }

    sec
}

// -----------------------------------------------------------------------------
// 4. Meeting Agent Card & Reasoning Effort Levels (`MeetingAgentCard.tsx`)
// -----------------------------------------------------------------------------

fn agent_access_summary(access: Option<&MeetingAgentAccess>) -> &'static str {
    let Some(a) = access else {
        return "Connect your assistant over local MCP.";
    };
    if !a.running {
        if a.writes {
            "Writes allowed · local MCP stopped"
        } else {
            "Connect your assistant over MCP."
        }
    } else if !a.writes {
        "MCP running · agent writes off"
    } else if a.live_events {
        "MCP ready · agents can post notes"
    } else {
        "Writes on · live events off"
    }
}

fn effort_label(effort: ReasoningEffort) -> &'static str {
    ow_ai::llm::catalog::thinking_label(effort)
}

#[must_use]
pub fn agent_card(s: &AppState, t: &Theme, selectable: bool) -> El {
    let ag = &s.mtg_deep.agent;
    let access = ag.access.as_ref();
    let ready = access.is_some_and(|a| a.running && a.live_events && a.writes);
    let writes = access.is_some_and(|a| a.writes);
    let selected = s.mtg_deep.note_taker == NoteTakerChoice::OwnAgent;

    let mut header = row().w_full().center_y().justify_between().gap(6.0).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(icon(&icons::PLUG, 13.0).color(if ready {
                        t.green_text
                    } else {
                        t.accent_soft
                    }))
                    .child(text("My own agent").font(font(12.8, 620.0)).color(t.text)),
            )
            .child(
                text(agent_access_summary(access))
                    .font(font(11.3, 420.0))
                    .color(t.muted)
                    .wrap()
                    .w_full(),
            ),
    );

    if selectable {
        header = header.child(badge(
            if selected { "Selected" } else { "Select" },
            if selected { t.accent_soft } else { t.muted },
            if selected { t.tint } else { t.field },
        ));
    } else {
        header = header.child(badge(
            if ready {
                "MCP Ready"
            } else if writes {
                "Writes On"
            } else {
                "Off"
            },
            if ready { t.green_text } else { t.muted },
            if ready { t.green_wash } else { t.field },
        ));
    }

    let actions = row()
        .w_full()
        .gap(6.0)
        .flex_wrap()
        .child(
            pill_button(
                t,
                "mtg-agent-copy-prompt",
                if ag.copied { "Copied" } else { "Copy prompt" },
                Some(if ag.copied {
                    &icons::CHECK
                } else {
                    &icons::COPY
                }),
                false,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if s.mtg_deep.agent.busy {
                    return;
                }
                if ready {
                    if let Some(b) = s.backend.clone() {
                        s.mtg_deep.agent.busy = true;
                        b.configure_meeting_agent(MeetingAgentAction::CopyPrompt);
                    }
                } else if let Some(acc) = s.mtg_deep.agent.access.clone() {
                    s.mtg_deep.agent.include_connection = !acc.running;
                    s.mtg_deep.agent.error = None;
                    s.mtg_deep.agent.setup_modal_open = true;
                } else if let Some(b) = s.backend.clone() {
                    b.get_meeting_agent_access();
                    s.mtg_deep.agent.include_connection = true;
                    s.mtg_deep.agent.setup_modal_open = true;
                } else {
                    s.mtg_deep.agent.copied = true;
                    s.toast("Copied meeting agent prompt (demo)", ToastTone::Success, tx);
                }
            }),
        )
        .child(
            pill_button(
                t,
                "mtg-agent-toggle-writes",
                if writes { "Writes on" } else { "Allow writes" },
                Some(&icons::SHIELD),
                writes,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if s.mtg_deep.agent.busy {
                    return;
                }
                let Some(b) = s.backend.clone() else {
                    s.toast("MCP agent writes require live backend", ToastTone::Info, tx);
                    return;
                };
                if writes {
                    s.mtg_deep.agent.busy = true;
                    b.configure_meeting_agent(MeetingAgentAction::DisableWrites);
                } else if s
                    .mtg_deep
                    .agent
                    .access
                    .as_ref()
                    .is_some_and(|a| a.running && a.live_events)
                {
                    s.mtg_deep.agent.busy = true;
                    b.configure_meeting_agent(MeetingAgentAction::AllowWrites);
                } else {
                    s.mtg_deep.agent.include_connection =
                        s.mtg_deep.agent.access.as_ref().is_none_or(|a| !a.running);
                    s.mtg_deep.agent.error = None;
                    s.mtg_deep.agent.setup_modal_open = true;
                    b.get_meeting_agent_access();
                }
            }),
        )
        .child(
            icon_button(
                t,
                "mtg-agent-conn-btn",
                "Meeting agent connection details",
                &icons::PLUG,
                t.muted,
                30.0,
            )
            .on_press(|s: &mut AppState| {
                if let Some(b) = s.backend.clone() {
                    b.get_meeting_agent_access();
                }
                s.mtg_deep.agent.include_connection =
                    s.mtg_deep.agent.access.as_ref().is_none_or(|a| !a.running);
                s.mtg_deep.agent.error = None;
                s.mtg_deep.agent.setup_modal_open = true;
            }),
        )
        .child(
            icon_button(
                t,
                "mtg-agent-mcp-settings",
                "MCP permissions",
                &icons::SLIDERS_HORIZONTAL,
                t.muted,
                30.0,
            )
            .on_press(|s: &mut AppState| {
                s.settings_open = true;
                s.settings_group = SettingsGroup::Automation;
            }),
        );

    // Reasoning effort levels strip (`meeting_agent_levels` -> `ow_ai::llm::catalog::agent_levels`)
    let mut agent_tabs = row().w_full().gap(4.0).flex_wrap();
    for (aid, label, default_model) in [
        ("claude_code", "Claude", "claude-sonnet-4-5"),
        ("codex", "Codex", "gpt-5"),
        ("opencode_cli", "OpenCode", "default"),
    ] {
        let on = ag.levels_agent_id == aid;
        agent_tabs = agent_tabs.child(
            pill_button(t, format!("mtg-ag-id-{aid}"), label, None, on).on_press(
                move |s: &mut AppState| {
                    let levels = meeting_agent_levels_sync(aid, default_model);
                    s.mtg_deep.agent.levels_agent_id = aid.to_string();
                    s.mtg_deep.agent.levels_model = default_model.to_string();
                    s.mtg_deep.agent.levels = levels;
                    if let Some(b) = s.backend.clone() {
                        b.meeting_agent_levels(aid.to_string(), default_model.to_string());
                    }
                },
            ),
        );
    }

    let mut level_chips = row().w_full().gap(4.0).flex_wrap();
    let offered = if ag.levels.is_empty() {
        meeting_agent_levels_sync(&ag.levels_agent_id, &ag.levels_model)
    } else {
        ag.levels.clone()
    };
    for &lvl in &offered {
        let on = ag.final_thinking == lvl;
        let live_cur = ag.live_thinking;
        level_chips = level_chips.child(
            pill_button(
                t,
                format!("mtg-ag-lvl-{lvl:?}"),
                effort_label(lvl),
                None,
                on,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.mtg_deep.agent.final_thinking = lvl;
                if let Some(b) = s.backend.clone() {
                    b.set_meeting_thinking_levels(live_cur, lvl);
                } else {
                    s.toast(
                        format!("Reasoning effort: {}", effort_label(lvl)),
                        ToastTone::Info,
                        tx,
                    );
                }
            }),
        );
    }

    let mut card_box = col()
        .key("mtg-agent-card")
        .w_full()
        .padding(10.0)
        .gap(8.0)
        .radius(10.0)
        .fill(if selectable && selected {
            t.tint
        } else {
            t.field
        })
        .border(
            1.0,
            if selectable && selected {
                t.accent.alpha(0.55)
            } else {
                t.border
            },
        )
        .child(if selectable {
            header
                .role("radio")
                .checked(selected)
                .focusable(true)
                .on_press(|s: &mut AppState| {
                    s.mtg_deep.note_taker = NoteTakerChoice::OwnAgent;
                    if let Some(b) = s.backend.clone() {
                        b.get_meeting_agent_access();
                    }
                })
        } else {
            header
        })
        .child(actions)
        .child(divider(t))
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(
                    text("Reasoning effort (agent levels)")
                        .font(font(11.2, 600.0))
                        .color(t.muted),
                )
                .child(agent_tabs)
                .child(level_chips),
        );

    if let Some(err) = &ag.error {
        card_box = card_box.child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(6.0)
                .child(
                    text(err.clone())
                        .font(font(11.5, 450.0))
                        .color(t.red_text)
                        .wrap()
                        .grow(1.0),
                )
                .child(
                    pill_button(t, "mtg-agent-retry", "Retry", None, false).on_press(
                        |s: &mut AppState| {
                            s.mtg_deep.agent.error = None;
                            if let Some(b) = s.backend.clone() {
                                b.get_meeting_agent_access();
                            }
                        },
                    ),
                ),
        );
    }

    card_box
}

fn close_agent_setup(s: &mut AppState, _tx: &mut Tx) {
    if !s.mtg_deep.agent.busy {
        s.mtg_deep.agent.setup_modal_open = false;
        s.mtg_deep.agent.error = None;
    }
}

fn agent_setup_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let ag = &s.mtg_deep.agent;
    let url = ag
        .access
        .as_ref()
        .map(|a| a.url.clone())
        .unwrap_or_else(|| format!("http://127.0.0.1:{}/mcp", s.settings.mcp_port));
    let running = ag.access.as_ref().is_some_and(|a| a.running);
    let ready = ag
        .access
        .as_ref()
        .is_some_and(|a| a.running && a.live_events && a.writes);
    let include = ag.include_connection;
    let busy = ag.busy;
    let confirm_url = url.clone();

    let mut body = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(
            text(if running {
                format!("Local MCP is running at {url}")
            } else {
                format!("Start local MCP for this session at {url}")
            })
            .font(font(13.5, 600.0))
            .color(t.text)
            .wrap()
            .w_full()
            .selectable(true),
        )
        .child(
            text("Assistants with the access token can read saved records, follow live events and transcripts, and post meeting notes, decisions, and action items.")
                .font(font(12.5, 420.0).lh(18.5))
                .color(t.body)
                .wrap()
                .w_full(),
        )
        .child(
            text("Live event and meeting write permissions stay enabled until you turn them off in Settings → Automation & MCP.")
                .font(font(12.0, 420.0).lh(17.5))
                .color(t.muted)
                .wrap()
                .w_full(),
        )
        .child(
            card(t)
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            text("Include the MCP address and access token")
                                .font(font(13.0, 560.0))
                                .color(t.text),
                        )
                        .child(switch(
                            t,
                            "mtg-agent-inc-conn",
                            "Include MCP address and access token",
                            include,
                            |s, _| {
                                if !s.mtg_deep.agent.busy {
                                    s.mtg_deep.agent.include_connection =
                                        !s.mtg_deep.agent.include_connection;
                                }
                            },
                        )),
                )
                .child(
                    text(if include {
                        "The clipboard will contain a reusable credential. Only paste it into an assistant you trust."
                    } else {
                        "Use this option for an assistant already connected to OpenWhisper."
                    })
                    .font(font(11.5, 440.0).lh(16.5))
                    .color(if include { t.amber_text } else { t.muted })
                    .wrap()
                    .w_full(),
                ),
        );

    if let Some(err) = &ag.error {
        body = body.child(
            text(err.clone())
                .font(font(12.0, 500.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    body = body.child(
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(
                pill_button(t, "mtg-ag-cancel", "Cancel", None, false).on_press(close_agent_setup),
            )
            .child(
                pill_button(
                    t,
                    "mtg-ag-confirm",
                    if busy {
                        "Connecting…"
                    } else if ready {
                        "Copy prompt"
                    } else {
                        "Enable MCP and copy prompt"
                    },
                    Some(&icons::COPY),
                    true,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if s.mtg_deep.agent.busy {
                        return;
                    }
                    if let Some(b) = s.backend.clone() {
                        s.mtg_deep.agent.busy = true;
                        b.configure_meeting_agent(MeetingAgentAction::EnableAndCopy {
                            confirmed_url: confirm_url.clone(),
                            include_connection: s.mtg_deep.agent.include_connection,
                        });
                    } else {
                        s.mtg_deep.agent.setup_modal_open = false;
                        s.mtg_deep.agent.copied = true;
                        s.toast("Copied meeting agent prompt (demo)", ToastTone::Success, tx);
                    }
                }),
            ),
    );

    modal_shell(
        t,
        "meeting-agent-setup-modal",
        "Copy meeting agent prompt",
        ((w - 64.0).min(540.0), (h - 64.0).min(430.0)),
        close_agent_setup,
        scroll_area("mtg-ag-scroll", body),
    )
}

// -----------------------------------------------------------------------------
// 5. Interrupted Meeting Recovery Banner & Modal (`MeetingRecovery.tsx`)
// -----------------------------------------------------------------------------

#[must_use]
pub fn recovery_banner(s: &AppState, t: &Theme) -> Option<El> {
    let rec = &s.mtg_deep.recovery;
    if let Some(err) = &rec.error {
        return Some(
            col()
                .key("mtg-recovery-err-banner")
                .w_full()
                .padding(12.0)
                .gap(8.0)
                .radius(12.0)
                .fill(t.amber_wash)
                .border(1.0, t.amber.alpha(0.55))
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .gap(6.0)
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(icon(&icons::WARNING, 15.0).color(t.amber_text))
                                .child(
                                    text("Meeting recovery scan failed")
                                        .font(font(12.5, 620.0))
                                        .color(t.amber_text),
                                ),
                        )
                        .child(
                            pill_button(
                                t,
                                "mtg-rec-retry",
                                if rec.scanning { "Checking…" } else { "Retry" },
                                Some(&icons::REFRESH),
                                false,
                            )
                            .on_press(|s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    s.mtg_deep.recovery.scanning = true;
                                    b.list_recoverable_meetings();
                                }
                            }),
                        ),
                )
                .child(
                    text(err.clone())
                        .font(font(11.5, 430.0))
                        .color(t.body)
                        .wrap()
                        .w_full(),
                ),
        );
    }
    if rec.meetings.is_empty() {
        return None;
    }
    let count = rec.meetings.len();
    let title = if count == 1 {
        "One meeting did not finish".to_string()
    } else {
        format!("{count} meetings did not finish")
    };
    let subtitle = match &rec.pending {
        Some((_, act)) if act == "discard" => "Discarding meeting…",
        Some(_) => "Finalizing meeting…",
        None => "Review interrupted recordings and keep the available audio in history.",
    };

    Some(
        col()
            .key("mtg-recovery-banner")
            .w_full()
            .padding(12.0)
            .gap(8.0)
            .radius(12.0)
            .fill(t.amber_wash)
            .border(1.0, t.amber.alpha(0.55))
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .gap(8.0)
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(icon(&icons::WARNING, 15.0).color(t.amber_text))
                            .child(text(title).font(font(12.8, 630.0)).color(t.amber_text)),
                    )
                    .child(
                        pill_button(
                            t,
                            "mtg-rec-open",
                            format!("Recover ({count})"),
                            Some(&icons::HISTORY),
                            true,
                        )
                        .on_press(|s: &mut AppState| {
                            s.mtg_deep.recovery.modal_open = true;
                            s.mtg_deep.recovery.discard_confirm_id = None;
                        }),
                    ),
            )
            .child(
                text(subtitle)
                    .font(font(11.8, 430.0).lh(16.5))
                    .color(t.body)
                    .wrap()
                    .w_full(),
            ),
    )
}

fn close_recovery_modal(s: &mut AppState, _tx: &mut Tx) {
    if s.mtg_deep.recovery.discard_confirm_id.is_some() {
        s.mtg_deep.recovery.discard_confirm_id = None;
    } else {
        s.mtg_deep.recovery.modal_open = false;
    }
}

fn recovery_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let rec = &s.mtg_deep.recovery;

    // Discard confirmation screen
    if let Some(discard_id) = &rec.discard_confirm_id
        && let Some(item) = rec.meetings.iter().find(|m| &m.id == discard_id)
    {
        let id = item.id.clone();
        let title = if item.title.trim().is_empty() {
            "Untitled meeting".to_string()
        } else {
            item.title.clone()
        };
        let body = col()
            .w_full()
            .padding(20.0)
            .gap(14.0)
            .child(
                text("Permanently delete this meeting and its captured audio?")
                    .font(font(13.5, 450.0))
                    .color(t.body)
                    .wrap()
                    .w_full(),
            )
            .child(
                text(title)
                    .font(font(14.5, 650.0))
                    .color(t.text)
                    .wrap()
                    .w_full(),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(8.0)
                    .child(
                        pill_button(t, "rec-keep", "Keep meeting", None, false).on_press(
                            |s: &mut AppState| s.mtg_deep.recovery.discard_confirm_id = None,
                        ),
                    )
                    .child(
                        danger_button(
                            t,
                            "rec-discard-yes",
                            "Discard permanently",
                            Some(&icons::TRASH),
                        )
                        .on_press(move |s: &mut AppState| {
                            if s.mtg_deep.recovery.pending.is_some() {
                                return;
                            }
                            if let Some(b) = s.backend.clone() {
                                s.mtg_deep.recovery.pending =
                                    Some((id.clone(), "discard".to_string()));
                                b.resolve_recoverable_meeting(id.clone(), "discard".to_string());
                            }
                        }),
                    ),
            );
        return modal_shell(
            t,
            "meeting-recovery-discard",
            "Discard interrupted meeting?",
            ((w - 64.0).min(480.0), (h - 64.0).min(260.0)),
            close_recovery_modal,
            body,
        );
    }

    let mut list = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(
            text("Finalize a meeting to transcribe the available audio on this computer and keep it in history. Discard permanently deletes the meeting and its audio.")
                .font(font(12.5, 430.0).lh(18.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        );

    let pending = rec.pending.as_ref();
    for item in &rec.meetings {
        let id_rec = item.id.clone();
        let id_dis = item.id.clone();
        let busy_act = pending
            .filter(|(pid, _)| pid == &item.id)
            .map(|(_, a)| a.as_str());
        let any_busy = pending.is_some();
        list = list.child(
            row()
                .key(format!("rec-item-{}", item.id))
                .w_full()
                .padding(12.0)
                .gap(12.0)
                .center_y()
                .justify_between()
                .radius(10.0)
                .fill(t.surface)
                .border(1.0, t.border)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(
                            text(if item.title.trim().is_empty() {
                                "Untitled meeting".to_string()
                            } else {
                                item.title.clone()
                            })
                            .font(font(13.5, 620.0))
                            .color(t.text)
                            .truncate(),
                        )
                        .child(
                            text(format!(
                                "{} · {}",
                                short_timestamp(&item.started_at),
                                format_bytes(item.audio_bytes)
                            ))
                            .font(font(11.8, 420.0))
                            .color(t.muted),
                        ),
                )
                .child(
                    row()
                        .gap(8.0)
                        .child(
                            pill_button(
                                t,
                                format!("rec-fin-{}", item.id),
                                if busy_act == Some("recover") {
                                    "Finalizing…"
                                } else {
                                    "Finalize"
                                },
                                Some(&icons::CHECK),
                                true,
                            )
                            .opacity(if any_busy { 0.55 } else { 1.0 })
                            .on_press(move |s: &mut AppState| {
                                if s.mtg_deep.recovery.pending.is_some() {
                                    return;
                                }
                                if let Some(b) = s.backend.clone() {
                                    s.mtg_deep.recovery.pending =
                                        Some((id_rec.clone(), "recover".to_string()));
                                    b.resolve_recoverable_meeting(
                                        id_rec.clone(),
                                        "recover".to_string(),
                                    );
                                }
                            }),
                        )
                        .child(
                            danger_button(
                                t,
                                format!("rec-dis-{}", item.id),
                                if busy_act == Some("discard") {
                                    "Discarding…"
                                } else {
                                    "Discard"
                                },
                                Some(&icons::TRASH),
                            )
                            .opacity(if any_busy { 0.55 } else { 1.0 })
                            .on_press(move |s: &mut AppState| {
                                if s.mtg_deep.recovery.pending.is_some() {
                                    return;
                                }
                                s.mtg_deep.recovery.discard_confirm_id = Some(id_dis.clone());
                            }),
                        ),
                ),
        );
    }

    list = list.child(
        row()
            .w_full()
            .justify_between()
            .child(
                pill_button(
                    t,
                    "rec-rescan",
                    if rec.scanning {
                        "Scanning…"
                    } else {
                        "Rescan"
                    },
                    Some(&icons::REFRESH),
                    false,
                )
                .on_press(|s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        s.mtg_deep.recovery.scanning = true;
                        b.list_recoverable_meetings();
                    }
                }),
            )
            .child(
                pill_button(t, "rec-close", "Close", None, false).on_press(close_recovery_modal),
            ),
    );

    modal_shell(
        t,
        "meeting-recovery-modal",
        "Some meetings did not finish",
        ((w - 56.0).min(640.0), (h - 56.0).min(480.0)),
        close_recovery_modal,
        scroll_area("rec-scroll", list),
    )
}

// -----------------------------------------------------------------------------
// 6. Meeting Reader & Agent Annotations Editor Modal (`MeetingReaderEditor.tsx`)
// -----------------------------------------------------------------------------

fn close_reader_editor(s: &mut AppState, _tx: &mut Tx) {
    if let Some(ed) = &mut s.mtg_deep.reader_editor {
        if ed.saving {
            return;
        }
        if ed.confirm_clear {
            ed.confirm_clear = false;
            return;
        }
        if ed.confirm_discard {
            ed.confirm_discard = false;
            return;
        }
    }
    s.mtg_deep.reader_editor = None;
}

fn reader_editor_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(ed) = &s.mtg_deep.reader_editor else {
        return el();
    };
    let Some(detail) = s
        .selected_meeting
        .as_ref()
        .filter(|d| d.id == ed.meeting_id)
    else {
        return el();
    };

    let is_agent = ed.mode == ReaderEditorMode::Agent;
    let heading_title = if is_agent {
        "Agent Notes"
    } else {
        "Edit Meeting"
    };

    let mut body = col().w_full().padding(20.0).gap(12.0);

    if is_agent {
        let existing = detail.agent_annotation.as_ref();
        let meta = format!(
            "{}{}{}",
            detail.id,
            existing
                .and_then(|a| a.author.as_deref())
                .map(|a| format!(" · By {a}"))
                .unwrap_or_default(),
            existing
                .map(|a| format!(" · {}", short_timestamp(&a.updated_at.to_rfc3339())))
                .unwrap_or_default()
        );
        body = body
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .gap(8.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text(detail.title.clone())
                                    .font(font(14.5, 640.0))
                                    .color(t.text)
                                    .truncate(),
                            )
                            .child(
                                text(meta)
                                    .font(font(11.5, 420.0))
                                    .color(t.muted)
                                    .selectable(true),
                            ),
                    )
                    .child(ref_chip(s, t, "reader-ed-id", &detail.id)),
            )
            .child(section_label(t, "SUMMARY"))
            .child(single_line_input(
                t,
                "red-agent-summary",
                "Short summary…",
                &ed.agent_summary,
                |s| {
                    &mut s
                        .mtg_deep
                        .reader_editor
                        .as_mut()
                        .expect("editor open")
                        .agent_summary
                },
            ))
            .child(section_label(t, "TAGS (COMMA-SEPARATED)"))
            .child(single_line_input(
                t,
                "red-agent-tags",
                "roadmap, follow-up, engineering…",
                &ed.agent_tags,
                |s| {
                    &mut s
                        .mtg_deep
                        .reader_editor
                        .as_mut()
                        .expect("editor open")
                        .agent_tags
                },
            ))
            .child(section_label(t, "NOTES (MARKDOWN)"))
            .child(
                el().w_full()
                    .h(180.0)
                    .padding(12.0)
                    .radius(10.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        text_input(&ed.agent_notes, font(13.5, 430.0).lh(20.0))
                            .key("red-agent-notes")
                            .label("Agent notes")
                            .w_full()
                            .color(t.text)
                            .placeholder("Notes attached by you or an agent…", t.faint)
                            .on_edit(|s: &mut AppState| {
                                &mut s
                                    .mtg_deep
                                    .reader_editor
                                    .as_mut()
                                    .expect("editor open")
                                    .agent_notes
                            }),
                    ),
            );

        if let Some(ann) = existing
            && !ann.external_refs.is_empty()
        {
            let mut refs_col = card(t).gap(4.0).child(section_label(t, "EXTERNAL LINKS"));
            for (i, r) in ann.external_refs.iter().enumerate() {
                let lbl = r.label.as_deref().unwrap_or(&r.system);
                let target = r.url.as_deref().unwrap_or(&r.id);
                refs_col = refs_col.child(
                    text(format!("{lbl} · {target}"))
                        .key(format!("red-ext-ref-{i}"))
                        .font(font(11.8, 430.0))
                        .color(t.muted)
                        .selectable(true),
                );
            }
            body = body.child(refs_col);
        }

        if ed.confirm_clear {
            body = body.child(
                text("Remove the agent notes, tags, and links from this meeting? The transcript stays unchanged.")
                    .font(font(12.5, 520.0))
                    .color(t.red_text)
                    .wrap()
                    .w_full(),
            );
        }
    } else {
        // Edit mode: Title, Notes Markdown, Speaker Roster, Paginated Transcript Line & Bulk Assign
        let draft = ed.build_reader_edit(detail);
        let duplicate = ed.has_duplicate_speaker();
        let valid = ed.is_valid(&draft);

        body = body
            .child(section_label(t, "MEETING TITLE"))
            .child(single_line_input(
                t,
                "red-title",
                "Meeting title…",
                &ed.title,
                |s| {
                    &mut s
                        .mtg_deep
                        .reader_editor
                        .as_mut()
                        .expect("editor open")
                        .title
                },
            ))
            .child(section_label(t, "NOTES (MARKDOWN)"))
            .child(
                el().w_full()
                    .h(120.0)
                    .padding(12.0)
                    .radius(10.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        text_input(&ed.notes, font(13.5, 430.0).lh(19.5))
                            .key("red-notes")
                            .label("Meeting notes markdown")
                            .w_full()
                            .color(t.text)
                            .placeholder("Write or edit Markdown notes…", t.faint)
                            .on_edit(|s: &mut AppState| {
                                &mut s
                                    .mtg_deep
                                    .reader_editor
                                    .as_mut()
                                    .expect("editor open")
                                    .notes
                            }),
                    ),
            );

        // Speaker roster management
        let mut sp_card = card(t).gap(8.0).child(section_label(t, "SPEAKERS")).child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "red-new-speaker",
                        "New speaker name…",
                        &ed.new_speaker_input,
                        |s| {
                            &mut s
                                .mtg_deep
                                .reader_editor
                                .as_mut()
                                .expect("editor open")
                                .new_speaker_input
                        },
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(
                        t,
                        "red-add-speaker",
                        "Add speaker",
                        Some(&icons::PLUS),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        if let Some(ed) = &mut s.mtg_deep.reader_editor {
                            let name = ed.new_speaker_input.text.trim().to_string();
                            if !name.is_empty() {
                                ed.roster.push(ReaderSpeaker { key: None, name });
                                ed.new_speaker_input = TextEdit::new("");
                            }
                        }
                    }),
                ),
        );

        let mut sp_pills = row().w_full().gap(6.0).flex_wrap();
        for (i, person) in ed.roster.iter().enumerate() {
            let on = ed.rename_speaker_idx == Some(i);
            let current_name = person.name.clone();
            sp_pills = sp_pills.child(
                pill_button(
                    t,
                    format!("red-sp-{i}"),
                    if person.name.is_empty() {
                        "Unnamed".to_string()
                    } else {
                        person.name.clone()
                    },
                    Some(&icons::EDIT),
                    on,
                )
                .on_press(move |s: &mut AppState| {
                    if let Some(ed) = &mut s.mtg_deep.reader_editor {
                        if ed.rename_speaker_idx == Some(i) {
                            ed.rename_speaker_idx = None;
                        } else {
                            ed.rename_speaker_idx = Some(i);
                            ed.rename_speaker_input = TextEdit::new(&current_name);
                        }
                    }
                }),
            );
        }
        sp_card = sp_card.child(sp_pills);

        if let Some(ridx) = ed.rename_speaker_idx {
            sp_card = sp_card.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        single_line_input(
                            t,
                            "red-rename-sp",
                            "Rename speaker throughout meeting…",
                            &ed.rename_speaker_input,
                            |s| {
                                &mut s
                                    .mtg_deep
                                    .reader_editor
                                    .as_mut()
                                    .expect("editor open")
                                    .rename_speaker_input
                            },
                        )
                        .grow(1.0),
                    )
                    .child(
                        pill_button(t, "red-rename-apply", "Apply", Some(&icons::CHECK), true)
                            .on_press(move |s: &mut AppState| {
                                if let Some(ed) = &mut s.mtg_deep.reader_editor {
                                    let new_name = ed.rename_speaker_input.text.trim().to_string();
                                    if !new_name.is_empty()
                                        && let Some(slot) = ed.roster.get_mut(ridx)
                                    {
                                        let prev = slot.name.clone();
                                        slot.name = new_name.clone();
                                        for line in ed.line_edits.values_mut() {
                                            if line.speaker.as_deref() == Some(prev.as_str()) {
                                                line.speaker = Some(new_name.clone());
                                            }
                                        }
                                    }
                                    ed.rename_speaker_idx = None;
                                }
                            }),
                    ),
            );
        }
        body = body.child(sp_card);

        // Paginated transcript line editor + bulk multi-select speaker assignment
        if !detail.segments.is_empty() {
            let total_segs = detail.segments.len();
            let page_count = total_segs.div_ceil(READER_TURNS_PER_PAGE).max(1);
            let page = ed.page.min(page_count - 1);
            let start = page * READER_TURNS_PER_PAGE;
            let end = (start + READER_TURNS_PER_PAGE).min(total_segs);
            let visible = &detail.segments[start..end];

            let mut seg_card = card(t).gap(8.0).child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(section_label(
                        t,
                        format!("TRANSCRIPT LINES ({}–{} of {total_segs})", start + 1, end),
                    ))
                    .child(
                        row()
                            .gap(6.0)
                            .child(if page_count > 1 {
                                row()
                                    .gap(4.0)
                                    .child(
                                        icon_button(
                                            t,
                                            "red-page-prev",
                                            "Previous page",
                                            &icons::CHEVRON_LEFT,
                                            t.muted,
                                            26.0,
                                        )
                                        .on_press(
                                            |s: &mut AppState| {
                                                if let Some(ed) = &mut s.mtg_deep.reader_editor
                                                    && ed.page > 0
                                                {
                                                    ed.page -= 1;
                                                    ed.selected_line_id = None;
                                                }
                                            },
                                        ),
                                    )
                                    .child(
                                        icon_button(
                                            t,
                                            "red-page-next",
                                            "Next page",
                                            &icons::CHEVRON_RIGHT,
                                            t.muted,
                                            26.0,
                                        )
                                        .on_press(
                                            move |s: &mut AppState| {
                                                if let Some(ed) = &mut s.mtg_deep.reader_editor
                                                    && ed.page + 1 < page_count
                                                {
                                                    ed.page += 1;
                                                    ed.selected_line_id = None;
                                                }
                                            },
                                        ),
                                    )
                            } else {
                                el()
                            })
                            .child(
                                pill_button(
                                    t,
                                    "red-bulk-toggle",
                                    if ed.bulk_open {
                                        format!("Bulk ({} sel)", ed.bulk_selected_ids.len())
                                    } else {
                                        "Assign several lines".to_string()
                                    },
                                    Some(&icons::USERS),
                                    ed.bulk_open,
                                )
                                .on_press(|s: &mut AppState| {
                                    if let Some(ed) = &mut s.mtg_deep.reader_editor {
                                        ed.bulk_open = !ed.bulk_open;
                                    }
                                }),
                            ),
                    ),
            );

            if ed.bulk_open {
                let mut assign_row = row().w_full().gap(6.0).flex_wrap().center_y().child(
                    pill_button(t, "red-bulk-ch", "Use channel label", None, false).on_press(
                        |s: &mut AppState| {
                            if let Some(ed) = &mut s.mtg_deep.reader_editor {
                                for id in ed.bulk_selected_ids.drain() {
                                    let entry =
                                        ed.line_edits.entry(id.clone()).or_insert(ReaderLine {
                                            id,
                                            text: None,
                                            speaker: None,
                                            use_channel: false,
                                        });
                                    entry.speaker = None;
                                    entry.use_channel = true;
                                }
                            }
                        },
                    ),
                );
                for (i, person) in ed.roster.iter().enumerate() {
                    let pname = person.name.clone();
                    assign_row = assign_row.child(
                        pill_button(
                            t,
                            format!("red-bulk-sp-{i}"),
                            format!("→ {}", person.name),
                            None,
                            false,
                        )
                        .on_press(move |s: &mut AppState| {
                            if let Some(ed) = &mut s.mtg_deep.reader_editor {
                                for id in ed.bulk_selected_ids.drain() {
                                    let entry =
                                        ed.line_edits.entry(id.clone()).or_insert(ReaderLine {
                                            id,
                                            text: None,
                                            speaker: None,
                                            use_channel: false,
                                        });
                                    entry.speaker = Some(pname.clone());
                                    entry.use_channel = false;
                                }
                            }
                        }),
                    );
                }
                seg_card = seg_card.child(assign_row);
            }

            let mut lines_list = col().w_full().gap(4.0);
            for seg in visible {
                let seg_id = seg.id.clone();
                let seg_id_bulk = seg.id.clone();
                let edited = ed.line_edits.get(&seg.id);
                let disp_speaker = if edited.is_some_and(|e| e.use_channel) {
                    seg.channel_label.clone()
                } else {
                    edited
                        .and_then(|e| e.speaker.clone())
                        .unwrap_or_else(|| seg.speaker.clone())
                };
                let disp_text = edited
                    .and_then(|e| e.text.clone())
                    .unwrap_or_else(|| seg.text.clone());
                let is_sel = ed.selected_line_id.as_deref() == Some(seg.id.as_str());
                let bulk_checked = ed.bulk_selected_ids.contains(&seg.id);
                let init_sp = disp_speaker.clone();
                let init_txt = disp_text.clone();

                lines_list = lines_list.child(
                    row()
                        .key(format!("red-line-{}", seg.id))
                        .role("button")
                        .focusable(true)
                        .w_full()
                        .px(10.0)
                        .py(6.0)
                        .gap(8.0)
                        .center_y()
                        .radius(8.0)
                        .fill(if is_sel || bulk_checked {
                            t.tint
                        } else {
                            t.field
                        })
                        .border(
                            1.0,
                            if is_sel || bulk_checked {
                                t.accent.alpha(0.5)
                            } else {
                                t.border
                            },
                        )
                        .on_press(move |s: &mut AppState| {
                            if let Some(ed) = &mut s.mtg_deep.reader_editor {
                                if ed.bulk_open {
                                    if !ed.bulk_selected_ids.remove(&seg_id_bulk) {
                                        ed.bulk_selected_ids.insert(seg_id_bulk.clone());
                                    }
                                } else {
                                    ed.selected_line_id = Some(seg_id.clone());
                                    ed.line_speaker_input = TextEdit::new(&init_sp);
                                    ed.line_text_input = TextEdit::new(&init_txt);
                                }
                            }
                        })
                        .child(
                            text(format!(
                                "{}{} · {}",
                                if edited.is_some() { "• " } else { "" },
                                format_elapsed(seg.start_sec),
                                disp_speaker
                            ))
                            .font(font(11.5, 600.0))
                            .color(t.accent_soft),
                        )
                        .child(
                            text(disp_text)
                                .font(font(12.0, 420.0))
                                .color(t.text)
                                .truncate()
                                .grow(1.0),
                        ),
                );
            }
            seg_card = seg_card.child(lines_list);

            if let Some(sel_id) = ed.selected_line_id.clone() {
                let sid_apply = sel_id.clone();
                let sid_ch = sel_id;
                seg_card = seg_card
                    .child(divider(t))
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .child(
                                single_line_input(
                                    t,
                                    "red-line-sp-in",
                                    "Who said it…",
                                    &ed.line_speaker_input,
                                    |s| {
                                        &mut s
                                            .mtg_deep
                                            .reader_editor
                                            .as_mut()
                                            .expect("editor open")
                                            .line_speaker_input
                                    },
                                )
                                .grow(1.0),
                            )
                            .child(
                                pill_button(t, "red-line-use-ch", "Use channel", None, false)
                                    .on_press(move |s: &mut AppState| {
                                        if let Some(ed) = &mut s.mtg_deep.reader_editor {
                                            let entry = ed
                                                .line_edits
                                                .entry(sid_ch.clone())
                                                .or_insert(ReaderLine {
                                                    id: sid_ch.clone(),
                                                    text: None,
                                                    speaker: None,
                                                    use_channel: false,
                                                });
                                            entry.speaker = None;
                                            entry.use_channel = true;
                                            ed.selected_line_id = None;
                                        }
                                    }),
                            ),
                    )
                    .child(single_line_input(
                        t,
                        "red-line-txt-in",
                        "What was said…",
                        &ed.line_text_input,
                        |s| {
                            &mut s
                                .mtg_deep
                                .reader_editor
                                .as_mut()
                                .expect("editor open")
                                .line_text_input
                        },
                    ))
                    .child(
                        row().w_full().justify_end().child(
                            pill_button(
                                t,
                                "red-line-apply",
                                "Stage line change",
                                Some(&icons::CHECK),
                                true,
                            )
                            .on_press(move |s: &mut AppState| {
                                if let Some(ed) = &mut s.mtg_deep.reader_editor {
                                    let sp = ed.line_speaker_input.text.trim().to_string();
                                    let txt = ed.line_text_input.text.trim().to_string();
                                    ed.line_edits.insert(
                                        sid_apply.clone(),
                                        ReaderLine {
                                            id: sid_apply.clone(),
                                            text: (!txt.is_empty()).then_some(txt),
                                            speaker: (!sp.is_empty()).then_some(sp),
                                            use_channel: false,
                                        },
                                    );
                                    ed.selected_line_id = None;
                                }
                            }),
                        ),
                    );
            }

            body = body.child(seg_card);
        }

        if duplicate {
            body = body.child(
                text("Choose a distinct name for each speaker.")
                    .font(font(12.0, 520.0))
                    .color(t.red_text),
            );
        }
        if !draft.speakers.is_empty() || !draft.lines.is_empty() {
            body = body.child(
                text(format!(
                    "{} line(s) changed · {} speaker(s) changed",
                    draft.lines.len(),
                    draft.speakers.len()
                ))
                .font(font(11.8, 500.0))
                .color(t.accent_soft),
            );
        }
        if !valid {
            body = body.child(
                text("Title and speaker names must be non-empty and unique.")
                    .font(font(11.5, 450.0))
                    .color(t.amber_text),
            );
        }
    }

    if let Some(err) = &ed.error {
        body = body.child(
            text(err.clone())
                .font(font(12.0, 500.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    let saving = ed.saving;
    let has_ann = detail.agent_annotation.is_some();
    let confirm_clear = ed.confirm_clear;
    let mid = detail.id.clone();
    let mid_clear = detail.id.clone();

    let mut footer = row().w_full().justify_between().center_y().gap(8.0);
    if is_agent && has_ann && !confirm_clear {
        footer = footer.child(
            danger_button(t, "red-clear-req", "Clear…", Some(&icons::TRASH)).on_press(
                |s: &mut AppState| {
                    if let Some(ed) = &mut s.mtg_deep.reader_editor {
                        ed.confirm_clear = true;
                    }
                },
            ),
        );
    } else {
        footer = footer.child(el());
    }

    let right_btns = row()
        .gap(8.0)
        .child(pill_button(t, "red-cancel", "Cancel", None, false).on_press(close_reader_editor))
        .child(if confirm_clear {
            danger_button(
                t,
                "red-clear-confirm",
                if saving {
                    "Clearing…"
                } else {
                    "Clear Agent Notes"
                },
                Some(&icons::TRASH),
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if let Some(b) = s.backend.clone() {
                    if let Some(ed) = &mut s.mtg_deep.reader_editor {
                        ed.saving = true;
                    }
                    b.annotate_meeting(mid_clear.clone(), RecordAnnotationEdit::Clear);
                } else {
                    if let Some(sel) = &mut s.selected_meeting {
                        sel.agent_annotation = None;
                    }
                    s.mtg_deep.reader_editor = None;
                    s.toast("Cleared agent notes (demo)", ToastTone::Info, tx);
                }
            })
        } else {
            pill_button(
                t,
                "red-save",
                if saving {
                    "Saving…"
                } else if is_agent {
                    "Save"
                } else {
                    "Save changes"
                },
                Some(&icons::SAVE),
                true,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                let Some(ed) = &mut s.mtg_deep.reader_editor else {
                    return;
                };
                if ed.saving {
                    return;
                }
                if ed.mode == ReaderEditorMode::Agent {
                    let summary = ed.agent_summary.text.clone();
                    let notes = ed.agent_notes.text.clone();
                    let tags: Vec<String> = ed
                        .agent_tags
                        .text
                        .split(',')
                        .map(|t| t.trim().to_string())
                        .filter(|t| !t.is_empty())
                        .collect();
                    if let Some(b) = s.backend.clone() {
                        ed.saving = true;
                        b.annotate_meeting(
                            mid.clone(),
                            RecordAnnotationEdit::Save {
                                summary,
                                notes,
                                tags,
                            },
                        );
                    } else {
                        if let Some(sel) = &mut s.selected_meeting {
                            sel.agent_annotation = Some(ow_db::RecordAnnotation {
                                record_kind: "meeting".to_string(),
                                record_id: sel.id.clone(),
                                summary: Some(summary),
                                notes: Some(notes),
                                tags,
                                external_refs: Vec::new(),
                                author: Some("User".to_string()),
                                updated_at: chrono::Utc::now(),
                            });
                        }
                        s.mtg_deep.reader_editor = None;
                        s.toast("Saved agent annotations (demo)", ToastTone::Success, tx);
                    }
                } else if let Some(detail) = s.selected_meeting.clone() {
                    let draft = ed.build_reader_edit(&detail);
                    if !ed.is_valid(&draft) {
                        ed.error =
                            Some("Check title and unique speaker names before saving.".to_string());
                        return;
                    }
                    let has_changes = draft.title.is_some()
                        || draft.notes.is_some()
                        || !draft.speakers.is_empty()
                        || !draft.lines.is_empty();
                    if !has_changes {
                        s.mtg_deep.reader_editor = None;
                        return;
                    }
                    if let Some(b) = s.backend.clone() {
                        ed.saving = true;
                        b.save_reader_edit(mid.clone(), draft);
                    } else {
                        if let Some(sel) = &mut s.selected_meeting {
                            if let Some(nt) = draft.title {
                                sel.title = nt;
                            }
                            if let Some(nn) = draft.notes {
                                sel.notes_markdown = nn;
                            }
                        }
                        s.mtg_deep.reader_editor = None;
                        s.toast("Saved meeting edits (demo)", ToastTone::Success, tx);
                    }
                }
            })
        });

    footer = footer.child(right_btns);
    body = body.child(footer);

    modal_shell(
        t,
        "meeting-reader-editor",
        heading_title,
        ((w - 48.0).min(720.0), (h - 48.0).min(640.0)),
        close_reader_editor,
        scroll_area("red-scroll", body),
    )
}

// -----------------------------------------------------------------------------
// 7. Meeting Screenshots Inline Strip & Full Gallery Modal (`MeetingScreenshots.tsx`)
// -----------------------------------------------------------------------------

/// Inline screenshot controls + thumbnail strip for live & completed meetings.
#[must_use]
pub fn screenshots_strip(
    s: &AppState,
    t: &Theme,
    meeting_id: &str,
    live: bool,
    paused: bool,
) -> El {
    let sc = &s.mtg_deep.screenshots;
    let shots = if sc.for_meeting_id.as_deref() == Some(meeting_id) {
        sc.shots.as_slice()
    } else {
        &[]
    };
    let mid_snap = meeting_id.to_string();
    let mid_refresh = meeting_id.to_string();

    let demo_shots = if shots.is_empty() && s.backend.is_none() {
        s.meeting_extra.screenshots.as_slice()
    } else {
        &[]
    };
    let total_shots = shots.len() + demo_shots.len();

    let mut header = row()
        .w_full()
        .center_y()
        .justify_between()
        .gap(8.0)
        .child(section_label(
            t,
            format!("MEETING SCREENSHOTS ({total_shots})"),
        ));

    let mut actions = row().gap(6.0).center_y();
    if live {
        actions = actions.child(
            pill_button(
                t,
                "mtg-shot-snap-btn",
                if sc.capturing {
                    "Capturing…"
                } else {
                    "Snap screenshot"
                },
                Some(&icons::CAMERA),
                false,
            )
            .opacity(if paused || sc.capturing { 0.55 } else { 1.0 })
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if paused || s.mtg_deep.screenshots.capturing {
                    return;
                }
                if let Some(b) = s.backend.clone() {
                    s.mtg_deep.screenshots.capturing = true;
                    b.open_meeting_snap_picker(mid_snap.clone());
                } else {
                    let idx = s.mtg_deep.screenshots.shots.len() + 1;
                    let sid = format!("demo-shot-{idx}");
                    let key = meeting_shot_media_key(&mid_snap, &sid);
                    s.media
                        .insert(key, make_demo_screenshot((idx % 3) as u8, 640, 400));
                    s.mtg_deep.screenshots.for_meeting_id = Some(mid_snap.clone());
                    s.mtg_deep
                        .screenshots
                        .shots
                        .push(ow_meeting::screenshots::MeetingScreenshot {
                            id: sid,
                            seconds: s.meeting_elapsed_secs.max(idx as u64 * 12),
                        });
                    s.toast("Captured demo meeting screenshot", ToastTone::Success, tx);
                }
            }),
        );
    }
    if !shots.is_empty() {
        actions = actions.child(
            pill_button(
                t,
                "mtg-shots-open-gal",
                format!("Gallery ({})", shots.len()),
                Some(&icons::MAXIMIZE),
                false,
            )
            .on_press(|s: &mut AppState| {
                s.mtg_deep.screenshots.gallery_open = true;
                s.mtg_deep.screenshots.notice = None;
                s.mtg_deep.screenshots.error = None;
            }),
        );
    }
    actions = actions.child(
        icon_button(
            t,
            "mtg-shots-refresh",
            "Refresh screenshots",
            &icons::REFRESH,
            t.muted,
            28.0,
        )
        .on_press(move |s: &mut AppState| {
            if let Some(b) = s.backend.clone() {
                b.list_meeting_screenshots(mid_refresh.clone());
            }
        }),
    );
    header = header.child(actions);

    let mut box_col = col()
        .key("mtg-shots-section")
        .w_full()
        .gap(8.0)
        .child(header);

    if let Some(err) = &sc.error {
        box_col = box_col.child(
            text(err.clone())
                .font(font(11.5, 450.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    if !shots.is_empty() || !demo_shots.is_empty() {
        let mut strip = row().w_full().gap(10.0).flex_wrap();
        for (demo_id, caption) in demo_shots {
            let thumb = if let Some(px) = s.media.pixels(demo_id) {
                el().size(144.0, 88.0)
                    .radius(8.0)
                    .pixels_fit(px, SurfaceFit::Fill)
                    .border(1.0, t.border)
            } else {
                el().size(144.0, 88.0)
                    .radius(8.0)
                    .center()
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(icon(&icons::CAMERA, 18.0).color(t.faint))
            };
            strip = strip.child(
                col()
                    .key(format!("mtg-demo-shot-{demo_id}"))
                    .w(160.0)
                    .padding(8.0)
                    .gap(6.0)
                    .radius(10.0)
                    .fill(t.surface)
                    .border(1.0, t.border)
                    .child(thumb)
                    .child(
                        text(caption.clone())
                            .font(font(11.0, 440.0))
                            .color(t.muted)
                            .truncate()
                            .w_full(),
                    ),
            );
        }
        for (idx, shot) in shots.iter().enumerate() {
            let key = meeting_shot_media_key(meeting_id, &shot.id);
            let thumb = if let Some(px) = s.media.pixels(&key) {
                el().size(144.0, 88.0)
                    .radius(8.0)
                    .pixels_fit(px, SurfaceFit::Fill)
                    .border(1.0, t.border)
            } else {
                el().size(144.0, 88.0)
                    .radius(8.0)
                    .center()
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(icon(&icons::CAMERA, 18.0).color(t.faint))
            };
            let mid_sv = meeting_id.to_string();
            let sid_sv = shot.id.clone();
            strip = strip.child(
                col()
                    .key(format!("mtg-shot-card-{}", shot.id))
                    .w(160.0)
                    .padding(8.0)
                    .gap(6.0)
                    .radius(10.0)
                    .fill(t.surface)
                    .border(1.0, t.border)
                    .child(
                        el().role("button")
                            .focusable(true)
                            .label(format!(
                                "Open screenshot at {}",
                                format_shot_time(shot.seconds)
                            ))
                            .on_press(move |s: &mut AppState| {
                                s.mtg_deep.screenshots.selected_idx = idx;
                                s.mtg_deep.screenshots.gallery_open = true;
                                s.mtg_deep.screenshots.notice = None;
                            })
                            .child(thumb),
                    )
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .justify_between()
                            .child(
                                text(format!("#{} · {}", idx + 1, format_shot_time(shot.seconds)))
                                    .font(font(11.0, 560.0))
                                    .color(t.muted),
                            )
                            .child(
                                icon_button(
                                    t,
                                    format!("mtg-shot-sv-{}", shot.id),
                                    "Save screenshot as…",
                                    &icons::DOWNLOAD,
                                    t.muted,
                                    24.0,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        if let Some(b) = s.backend.clone() {
                                            s.mtg_deep.screenshots.saving = true;
                                            b.save_meeting_screenshot_as(
                                                mid_sv.clone(),
                                                sid_sv.clone(),
                                            );
                                        }
                                    },
                                ),
                            ),
                    ),
            );
        }
        box_col = box_col.child(strip);
    }

    box_col
}

fn close_gallery_modal(s: &mut AppState, _tx: &mut Tx) {
    s.mtg_deep.screenshots.gallery_open = false;
    s.mtg_deep.screenshots.notice = None;
}

fn screenshots_gallery_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let sc = &s.mtg_deep.screenshots;
    let Some(mid) = sc.for_meeting_id.clone() else {
        return el();
    };
    let shots = &sc.shots;
    if shots.is_empty() {
        return modal_shell(
            t,
            "meeting-shots-gallery",
            "Meeting Screenshots",
            ((w - 64.0).min(640.0), (h - 64.0).min(420.0)),
            close_gallery_modal,
            col()
                .w_full()
                .h_full()
                .center()
                .child(text("No screenshots saved for this meeting.").color(t.muted)),
        );
    }

    let idx = sc.selected_idx.min(shots.len() - 1);
    let active_shot = &shots[idx];
    let media_key = meeting_shot_media_key(&mid, &active_shot.id);
    let mid_cp = mid.clone();
    let sid_cp = active_shot.id.clone();
    let mid_sv = mid.clone();
    let sid_sv = active_shot.id.clone();

    let mut rail = col().w(168.0).h_full().gap(6.0);
    for (i, shot) in shots.iter().enumerate() {
        let on = i == idx;
        let mid_sel = mid.clone();
        let sid_sel = shot.id.clone();
        rail = rail.child(
            row()
                .key(format!("gal-item-{}", shot.id))
                .role("button")
                .focusable(true)
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .radius(8.0)
                .fill(if on { t.tint } else { t.field })
                .border(1.0, if on { t.accent.alpha(0.6) } else { t.border })
                .on_press(move |s: &mut AppState| {
                    s.mtg_deep.screenshots.selected_idx = i;
                    s.mtg_deep.screenshots.notice = None;
                    let key = meeting_shot_media_key(&mid_sel, &sid_sel);
                    if !s.media.contains(&key)
                        && let Some(b) = s.backend.clone()
                    {
                        b.read_meeting_screenshot(mid_sel.clone(), sid_sel.clone());
                    }
                })
                .child(badge(format!("{}", i + 1), t.accent_soft, t.surface))
                .child(
                    text(format_shot_time(shot.seconds))
                        .font(font(12.5, if on { 620.0 } else { 460.0 }))
                        .color(t.text),
                ),
        );
    }

    let preview = if let Some(px) = s.media.pixels(&media_key) {
        el().key(format!("gal-img-{}", active_shot.id))
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .radius(10.0)
            .fill(t.field)
            .border(1.0, t.border)
            .pixels_fit(px, SurfaceFit::Fit)
    } else {
        el().key("gal-loading")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .radius(10.0)
            .center()
            .fill(t.field)
            .border(1.0, t.border)
            .child(
                text(
                    sc.error
                        .clone()
                        .unwrap_or_else(|| "Loading screenshot…".to_string()),
                )
                .font(font(13.0, 450.0))
                .color(t.muted),
            )
    };

    let body = col()
        .w_full()
        .h_full()
        .padding(18.0)
        .gap(12.0)
        .child(
            text("Saved with this meeting · Hidden from guests")
                .font(font(12.0, 430.0))
                .color(t.muted),
        )
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .gap(14.0)
                .child(scroll_area("gal-rail-scroll", rail).w(176.0).h_full())
                .child(preview),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(
                            pill_button(t, "gal-copy", "Copy image", Some(&icons::COPY), false)
                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                    if s.mtg_deep.screenshots.saving {
                                        return;
                                    }
                                    if let Some(b) = s.backend.clone() {
                                        s.mtg_deep.screenshots.saving = true;
                                        b.copy_meeting_screenshot_image(
                                            mid_cp.clone(),
                                            sid_cp.clone(),
                                        );
                                    } else {
                                        s.toast("Copied screenshot (demo)", ToastTone::Success, tx);
                                    }
                                }),
                        )
                        .child(
                            pill_button(t, "gal-save", "Save as…", Some(&icons::DOWNLOAD), false)
                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                    if s.mtg_deep.screenshots.saving {
                                        return;
                                    }
                                    if let Some(b) = s.backend.clone() {
                                        s.mtg_deep.screenshots.saving = true;
                                        b.save_meeting_screenshot_as(
                                            mid_sv.clone(),
                                            sid_sv.clone(),
                                        );
                                    } else {
                                        s.toast("Saved screenshot (demo)", ToastTone::Success, tx);
                                    }
                                }),
                        )
                        .child(if let Some(note) = &sc.notice {
                            badge(note.clone(), t.green_text, t.green_wash)
                        } else {
                            el()
                        }),
                )
                .child(
                    pill_button(t, "gal-close", "Close", None, true).on_press(close_gallery_modal),
                ),
        );

    modal_shell(
        t,
        "meeting-shots-gallery",
        format!("Screenshots · {}", format_shot_time(active_shot.seconds)),
        ((w - 48.0).min(860.0), (h - 48.0).min(620.0)),
        close_gallery_modal,
        body,
    )
}

// -----------------------------------------------------------------------------
// 8. Multi-Select Past Meetings Archive ZIP Export (`MeetingArchive.tsx`)
// -----------------------------------------------------------------------------

fn close_archive_modal(s: &mut AppState, _tx: &mut Tx) {
    if !s.mtg_deep.archive_export.busy {
        s.mtg_deep.archive_export.open = false;
        s.mtg_deep.archive_export.saved_path = None;
        s.mtg_deep.archive_export.error = None;
    }
}

fn archive_export_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let arch = &s.mtg_deep.archive_export;
    let exportable: Vec<_> = s
        .meetings
        .iter()
        .filter(|m| m.status == "completed" && m.origin_device_id.is_none())
        .collect();

    let mut body = col().w_full().padding(20.0).gap(12.0);

    if let Some(path) = &arch.saved_path {
        let cp = path.clone();
        body = body
            .child(
                text("Saved one file per meeting in this ZIP archive:")
                    .font(font(13.0, 500.0))
                    .color(t.text),
            )
            .child(
                card(t).gap(8.0).child(
                    text(path.clone())
                        .font(font(12.0, 440.0))
                        .color(t.body)
                        .wrap()
                        .w_full()
                        .selectable(true),
                ),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(8.0)
                    .child(
                        pill_button(t, "arch-copy-path", "Copy path", Some(&icons::COPY), false)
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                s.copy_text("arch-zip-path", cp.clone(), tx);
                                s.toast("Archive path copied", ToastTone::Success, tx);
                            }),
                    )
                    .child(
                        pill_button(t, "arch-done", "Done", Some(&icons::CHECK), true)
                            .on_press(close_archive_modal),
                    ),
            );
    } else if exportable.is_empty() {
        body = body
            .child(
                text("No finished local meetings are available to export.")
                    .font(font(13.0, 440.0))
                    .color(t.muted),
            )
            .child(
                row().w_full().justify_end().child(
                    pill_button(t, "arch-close-empty", "Close", None, false)
                        .on_press(close_archive_modal),
                ),
            );
    } else {
        let all_ids: Vec<String> = exportable.iter().map(|m| m.id.clone()).collect();
        let all_selected = arch.selected_ids.len() == exportable.len();

        let mut fmt_row = row().gap(6.0);
        for (val, lbl) in [("md", "Markdown"), ("txt", "Plain text"), ("json", "JSON")] {
            let on = arch.format == val;
            fmt_row = fmt_row.child(
                pill_button(t, format!("arch-fmt-{val}"), lbl, None, on).on_press(
                    move |s: &mut AppState| {
                        s.mtg_deep.archive_export.format = val.to_string();
                    },
                ),
            );
        }

        body = body
            .child(
                text("Choose finished local meetings to bundle into one ZIP archive. Audio recordings stay out of the ZIP.")
                    .font(font(12.5, 430.0).lh(18.0))
                    .color(t.muted)
                    .wrap()
                    .w_full(),
            )
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .gap(8.0)
                    .flex_wrap()
                    .child(
                        pill_button(
                            t,
                            "arch-sel-all",
                            if all_selected {
                                "Clear selection"
                            } else {
                                "Select all"
                            },
                            None,
                            false,
                        )
                        .on_press(move |s: &mut AppState| {
                            if all_selected {
                                s.mtg_deep.archive_export.selected_ids.clear();
                            } else {
                                s.mtg_deep.archive_export.selected_ids =
                                    all_ids.iter().cloned().collect();
                            }
                        }),
                    )
                    .child(fmt_row),
            );

        let mut list = col().w_full().gap(6.0);
        for m in &exportable {
            let id = m.id.clone();
            let checked = arch.selected_ids.contains(&m.id);
            list = list.child(
                row()
                    .key(format!("arch-row-{}", m.id))
                    .role("checkbox")
                    .checked(checked)
                    .focusable(true)
                    .w_full()
                    .px(12.0)
                    .py(9.0)
                    .gap(10.0)
                    .center_y()
                    .radius(9.0)
                    .fill(if checked { t.tint } else { t.surface })
                    .border(
                        1.0,
                        if checked {
                            t.accent.alpha(0.55)
                        } else {
                            t.border
                        },
                    )
                    .on_press(move |s: &mut AppState| {
                        if !s.mtg_deep.archive_export.selected_ids.remove(&id) {
                            s.mtg_deep.archive_export.selected_ids.insert(id.clone());
                        }
                    })
                    .child(
                        el().size(18.0, 18.0)
                            .radius(5.0)
                            .center()
                            .fill(if checked { t.accent } else { t.field })
                            .border(1.0, if checked { t.accent } else { t.border_strong })
                            .child(if checked {
                                icon(&icons::CHECK, 12.0).color(Color::WHITE)
                            } else {
                                el()
                            }),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text(if m.title.trim().is_empty() {
                                    "Untitled Meeting".to_string()
                                } else {
                                    m.title.clone()
                                })
                                .font(font(13.0, 580.0))
                                .color(t.text)
                                .truncate(),
                            )
                            .child(
                                text(format!(
                                    "{} · {} · {} words",
                                    short_timestamp(&m.started_at),
                                    fmt_clock(m.duration_sec.max(0) as u64),
                                    m.word_count
                                ))
                                .font(font(11.3, 420.0))
                                .color(t.faint),
                            ),
                    ),
            );
        }
        body = body.child(list);

        if let Some(err) = &arch.error {
            body = body.child(
                text(err.clone())
                    .font(font(12.0, 500.0))
                    .color(t.red_text)
                    .wrap()
                    .w_full(),
            );
        }

        let sel_count = arch.selected_ids.len();
        let busy = arch.busy;
        let ids_ordered: Vec<String> = exportable
            .iter()
            .filter(|m| arch.selected_ids.contains(&m.id))
            .map(|m| m.id.clone())
            .collect();
        let fmt_clone = arch.format.clone();

        body = body.child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "arch-cancel", "Cancel", None, false)
                        .on_press(close_archive_modal),
                )
                .child(
                    pill_button(
                        t,
                        "arch-run",
                        if busy {
                            "Exporting…".to_string()
                        } else {
                            format!("Export {sel_count} to ZIP")
                        },
                        Some(&icons::DOWNLOAD),
                        sel_count > 0 && !busy,
                    )
                    .opacity(if sel_count == 0 || busy { 0.5 } else { 1.0 })
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if s.mtg_deep.archive_export.busy || ids_ordered.is_empty() {
                            return;
                        }
                        if let Some(b) = s.backend.clone() {
                            s.mtg_deep.archive_export.busy = true;
                            s.mtg_deep.archive_export.error = None;
                            b.export_past_meetings(ids_ordered.clone(), fmt_clone.clone());
                        } else {
                            s.mtg_deep.archive_export.saved_path =
                                Some("exports/Meetings-demo.zip".to_string());
                            s.toast("Exported demo ZIP archive", ToastTone::Success, tx);
                        }
                    }),
                ),
        );
    }

    modal_shell(
        t,
        "meeting-archive-export",
        if arch.saved_path.is_some() {
            "Meetings exported"
        } else {
            "Export past meetings"
        },
        ((w - 56.0).min(580.0), (h - 56.0).min(520.0)),
        close_archive_modal,
        scroll_area("arch-scroll", body),
    )
}

// -----------------------------------------------------------------------------
// 9. Delete Meeting Confirmation Modal
// -----------------------------------------------------------------------------

fn close_delete_confirm(s: &mut AppState, _tx: &mut Tx) {
    s.mtg_deep.delete_confirm_id = None;
}

fn delete_confirm_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(id) = s.mtg_deep.delete_confirm_id.clone() else {
        return el();
    };
    let title = s
        .selected_meeting
        .as_ref()
        .filter(|m| m.id == id)
        .map(|m| m.title.clone())
        .or_else(|| {
            s.meetings
                .iter()
                .find(|m| m.id == id)
                .map(|m| m.title.clone())
        })
        .unwrap_or_else(|| "this meeting".to_string());

    let body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            text("Removes the local meeting transcript, notes, and audio from this computer.")
                .font(font(13.0, 430.0).lh(18.5))
                .color(t.muted)
                .wrap()
                .w_full(),
        )
        .child(
            text(title)
                .font(font(14.5, 640.0))
                .color(t.text)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "mtg-del-cancel", "Cancel", None, false)
                        .on_press(close_delete_confirm),
                )
                .child(
                    danger_button(t, "mtg-del-confirm", "Delete", Some(&icons::TRASH)).on_press(
                        move |s: &mut AppState, tx: &mut Tx| {
                            s.mtg_deep.delete_confirm_id = None;
                            if let Some(b) = s.backend.clone() {
                                b.delete_meeting(id.clone());
                            } else {
                                s.meetings.retain(|m| m.id != id);
                                if s.selected_meeting.as_ref().is_some_and(|m| m.id == id) {
                                    s.selected_meeting = None;
                                }
                                s.toast("Meeting deleted (demo)", ToastTone::Info, tx);
                            }
                        },
                    ),
                ),
        );

    modal_shell(
        t,
        "meeting-delete-confirm",
        "Delete meeting?",
        ((w - 64.0).min(460.0), (h - 64.0).min(240.0)),
        close_delete_confirm,
        body,
    )
}
