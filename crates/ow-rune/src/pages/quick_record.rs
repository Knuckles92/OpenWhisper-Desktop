//! Quick Record, laid out as in the Python app: the record button and its options in a column,
//! and a stage that shows the cleanup profiles, the running recording, or its finished words.

use crate::bridge::ProbedUploadInfo;
use crate::icons;
use crate::looks::meter;
use crate::state::{AppState, DropdownMenu, OverlayPhase, Page, SettingsPage, ToastTone};
use crate::theme::{MORPH, ProfileTint, Theme, blend, font, profile_tint};
use crate::voice::Voice;
use crate::widgets::{
    COLUMN_WIDTH, badge, big_button, card, fmt_clock, fmt_duration_ms, fmt_thousands, heading,
    icon_button, link_button, panel, pill_button, ref_chip, section_label, short_timestamp,
    single_line_input, small_switch,
};
use ow_app::controller::{UiAppSettingsPatch, UiHistoryEntry, UiUploadFileInput};
use ow_engine::batch::{BatchRelation, UploadOptions};
use rune::tok::motion;
use rune::{
    Color, Cursor, El, LineCap, ScrollSpec, Shape, ShapeGradient, Transition, Tx, canvas_with,
    canvas_with_live, col, el, icon, row, text,
};
use std::sync::Arc;

const AUDIO_DROP_EXTS: &[&str] = &[
    "wav", "mp3", "m4a", "flac", "ogg", "opus", "aac", "wma", "webm", "mp4", "mkv", "mov", "avi",
    "mpeg", "mpg", "m4v",
];

#[must_use]
pub fn view(s: &AppState, t: &Theme, wide: bool, content_w: f32) -> El {
    let busy = s.is_busy_dictating();
    if wide {
        let stage_w = content_w - COLUMN_WIDTH - 90.0;
        row()
            .key("quick-record-wide")
            .w_full()
            .h_full()
            .pl(25.0)
            .pr(49.0)
            .py(16.0)
            .gap(16.0)
            .child(
                col()
                    .key("qr-left-scroll")
                    .w(COLUMN_WIDTH)
                    .h_full()
                    .scroll(ScrollSpec::default())
                    .child(
                        col()
                            .w(COLUMN_WIDTH)
                            .gap(12.0)
                            .child(record_controls(s, t))
                            .child(model_card(s, t))
                            .child(options_card(s, t))
                            .child(files_card(s, t)),
                    ),
            )
            .child(panel(t).grow(1.0).min_w(0.0).h_full().child(if busy {
                live_stage(s, t).h_full()
            } else if let Some(entry) = &s.last_result {
                result_stage(s, t, entry).h_full()
            } else {
                col()
                    .key("qr-stage-scroll")
                    .w_full()
                    .h_full()
                    .scroll(ScrollSpec::default())
                    .child(idle_stage(s, t, stage_w))
            }))
    } else {
        let stage = if busy {
            live_stage(s, t)
        } else if let Some(entry) = &s.last_result {
            result_stage(s, t, entry)
        } else {
            idle_stage(s, t, content_w - 80.0)
        };
        col()
            .key("qr-narrow-scroll")
            .w_full()
            .h_full()
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .pl(16.0)
                    .pr(32.0)
                    .py(16.0)
                    .gap(12.0)
                    .child(record_controls(s, t))
                    .child(panel(t).w_full().child(stage))
                    .child(model_card(s, t))
                    .child(options_card(s, t))
                    .child(files_card(s, t)),
            )
    }
}

/// Where a file is in the queue.
fn job_status(status: &str, progress: u8, show_progress: bool) -> String {
    match status {
        "queued" => "Waiting".to_owned(),
        "completed" => "Done".to_owned(),
        _ => {
            let mut letters = status.chars();
            let name: String = letters
                .next()
                .into_iter()
                .flat_map(char::to_uppercase)
                .chain(letters)
                .collect();
            match status {
                "failed" | "cancelled" => name,
                _ if !show_progress => name,
                _ => format!("{name} {progress}%"),
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RemoteLinkPhase {
    Idle,
    Streaming,
    Reconnecting,
    Offline,
}

fn shape_circle(s: Shape, c: [f32; 2], r: f32, color: Color) -> Shape {
    s.rounded_rect([c[0] - r, c[1] - r, r * 2.0, r * 2.0], r, color)
}

fn shape_glow_dot(s: Shape, c: [f32; 2], core_r: f32, halo_r: f32, color: Color) -> Shape {
    let grad = ShapeGradient::radial(
        c,
        halo_r,
        [
            (0.0, color.alpha(0.65 * color.a)),
            (0.45, color.alpha(0.25 * color.a)),
            (1.0, color.alpha(0.0)),
        ],
    );
    let s = s.rounded_rect_gradient(
        [c[0] - halo_r, c[1] - halo_r, halo_r * 2.0, halo_r * 2.0],
        halo_r,
        grad,
    );
    shape_circle(s, c, core_r, color)
}

fn format_vram_gb(memory_mib: u64) -> String {
    let gb = memory_mib as f64 / 1024.0;
    if (gb - gb.round()).abs() < 0.05 {
        format!("{} GB", gb.round() as u64)
    } else {
        format!("{gb:.1} GB")
    }
}

/// Format remote host hardware rows matching `remoteHardware()` in `speechEngines.ts`.
fn format_remote_hardware(
    device: &str,
    compute_type: &str,
    gpu_name: &str,
    memory_mib: u64,
) -> (Option<String>, Option<String>, Option<String>) {
    let dev = device.trim();
    let precision = match compute_type.trim() {
        "float16" => "FP16",
        "float32" => "FP32",
        other => other,
    };
    let mut parts = Vec::new();
    if !dev.is_empty() {
        parts.push(dev.to_ascii_uppercase());
    }
    if !precision.is_empty() {
        parts.push(precision.to_owned());
    }
    let compute = (!parts.is_empty()).then(|| parts.join(" · "));
    let gpu = (dev.eq_ignore_ascii_case("cuda") && !gpu_name.trim().is_empty())
        .then(|| gpu_name.trim().to_owned());
    let memory = (gpu.is_some() && memory_mib > 0).then(|| format_vram_gb(memory_mib));
    (gpu, memory, compute)
}

fn remote_card_status_note(s: &AppState) -> Option<String> {
    let msg = s.runtime_status.message.trim();
    if msg.is_empty()
        || msg.eq_ignore_ascii_case("Ready")
        || msg.eq_ignore_ascii_case("Ready to record")
        || msg.eq_ignore_ascii_case("Ready to transcribe")
        || msg.eq_ignore_ascii_case("Whisper engine ready")
        || msg.eq_ignore_ascii_case(s.runtime_status.device_active.trim())
    {
        return None;
    }
    Some(msg.to_owned())
}

fn remote_card_divider(t: &Theme) -> El {
    el().w_full()
        .h(1.0)
        .fill(if t.dark {
            t.border_strong.alpha(0.55)
        } else {
            t.border
        })
        .a11y_hidden()
}

fn remote_python_wire(
    t: &Theme,
    phase: RemoteLinkPhase,
    pulse_phase: f32,
    beat_anim: f32,
    reply_anim: f32,
) -> El {
    let green = t.green;
    let green_text = t.green_text;
    let cyan = if t.dark {
        Color::srgb(0x3e_d6_f2)
    } else {
        t.cyan
    };
    let accent = t.accent;
    let muted = t.muted;

    canvas_with(move |[cw, ch], _| {
        let mut s = Shape::new();
        let cy = ch * 0.5;
        let pad = 4.0_f32;
        let x0 = pad;
        let x1 = (cw - pad).max(x0 + 4.0);
        let span = x1 - x0;

        match phase {
            RemoteLinkPhase::Idle | RemoteLinkPhase::Streaming => {
                // Crisp 2px green rail + 4 evenly spaced static carrier nodes
                s = s.line([x0, cy], [x1, cy], 2.0, LineCap::Round, green);
                for i in 0..4 {
                    let nx = x0 + span * (i as f32 / 3.0);
                    s = shape_circle(s, [nx, cy], 2.7, green);
                }

                if phase == RemoteLinkPhase::Streaming {
                    for offset in [0.0_f32, 0.5] {
                        let p = (pulse_phase + offset).rem_euclid(1.0);
                        let edge = (4.0 * p * (1.0 - p)).sqrt().clamp(0.18, 1.0);
                        s = shape_glow_dot(s, [x0 + span * p, cy], 3.0, 8.5, cyan.alpha(edge));
                    }
                }

                if reply_anim > 0.0 {
                    let rp = reply_anim.clamp(0.0, 1.0);
                    let edge = (4.0 * rp * (1.0 - rp)).sqrt().clamp(0.2, 1.0);
                    s = shape_glow_dot(s, [x0 + span * rp, cy], 2.8, 8.0, green_text.alpha(edge));
                } else if phase == RemoteLinkPhase::Idle && beat_anim > 0.0 {
                    let bp = beat_anim.clamp(0.0, 1.0);
                    let edge = (4.0 * bp * (1.0 - bp)).sqrt().clamp(0.15, 1.0);
                    s = shape_glow_dot(s, [x0 + span * bp, cy], 2.5, 7.5, green.alpha(edge));
                }
            }
            RemoteLinkPhase::Reconnecting => {
                let p0 = pad + 4.0;
                let inner = (cw - p0 * 2.0).max(8.0);
                for i in 0..3 {
                    let frac = (pulse_phase + i as f32 / 3.0).rem_euclid(1.0);
                    let bell = (4.0 * frac * (1.0 - frac)).sqrt().clamp(0.25, 1.0);
                    let r = 2.2 + 0.9 * bell;
                    s = shape_glow_dot(
                        s,
                        [p0 + inner * frac, cy],
                        r,
                        r * 2.5,
                        accent.alpha(0.35 + 0.65 * bell),
                    );
                }
            }
            RemoteLinkPhase::Offline => {
                let left_end = x0 + span * 0.44;
                let right_start = x0 + span * 0.56;
                let rail = muted.alpha(0.55);
                s = s
                    .line([x0, cy], [left_end, cy], 2.0, LineCap::Round, rail)
                    .line([right_start, cy], [x1, cy], 2.0, LineCap::Round, rail);
            }
        }
        s
    })
    .key("qr-remote-wire")
    .w_full()
    .h(16.0)
    .a11y_hidden()
}

fn remote_model_card(s: &AppState, t: &Theme, host: &str) -> El {
    let rs = s.remote_status.as_ref();
    let link_connected = rs.map_or(s.settings.remote_connected, |r| r.connected);
    let retry_secs = if s.rem_deep.retry_remaining_secs > 0.0 {
        s.rem_deep.retry_remaining_secs.ceil() as u64
    } else {
        rs.and_then(|r| r.retry_after_ms)
            .map_or(0, |ms| ms.div_ceil(1000))
    };
    let phase = if link_connected {
        if s.rem_deep.link_activity.busy || s.is_busy_dictating() {
            RemoteLinkPhase::Streaming
        } else {
            RemoteLinkPhase::Idle
        }
    } else if rs.is_some_and(|r| r.reconnecting || r.retry_after_ms.is_some()) || retry_secs > 0 {
        RemoteLinkPhase::Reconnecting
    } else {
        RemoteLinkPhase::Offline
    };
    let connected = matches!(phase, RemoteLinkPhase::Idle | RemoteLinkPhase::Streaming);

    let model = rs
        .and_then(|r| {
            let engine = r.link_engine.trim();
            (connected && !engine.is_empty()).then_some(engine)
        })
        .or_else(|| {
            s.runtime_status
                .loaded_model_name
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
        })
        .or_else(|| {
            let selected = s.settings.selected_model_id.trim();
            (!selected.is_empty()).then_some(selected)
        })
        .unwrap_or(host);

    let (status_dot, status_color, status_label) = match phase {
        RemoteLinkPhase::Idle => (t.green, t.green_text, "Connected"),
        RemoteLinkPhase::Streaming => (t.cyan, t.cyan, "Streaming"),
        RemoteLinkPhase::Reconnecting => (t.amber, t.amber_text, "Reconnecting…"),
        RemoteLinkPhase::Offline => (t.muted, t.muted, "Offline"),
    };

    let route_label = if rs.is_some_and(|r| r.via_tailscale) {
        "Tailscale"
    } else {
        "Local network"
    };
    let wire_sub = match phase {
        RemoteLinkPhase::Idle | RemoteLinkPhase::Streaming => {
            match rs.and_then(|r| r.link_latency_ms) {
                Some(0) => "<1 ms latency".to_owned(),
                Some(ms) => format!("{ms} ms latency"),
                None => String::new(),
            }
        }
        RemoteLinkPhase::Reconnecting => {
            if retry_secs > 0 {
                format!("Retrying in {retry_secs}s")
            } else {
                "Connecting…".to_owned()
            }
        }
        RemoteLinkPhase::Offline => "Not reachable".to_owned(),
    };

    let device = rs
        .map(|r| r.link_device.as_str())
        .filter(|d| !d.trim().is_empty())
        .unwrap_or(s.runtime_status.device_active.as_str());
    let (gpu, memory, compute) = if connected {
        format_remote_hardware(
            device,
            rs.map_or("", |r| r.link_compute_type.as_str()),
            rs.map_or("", |r| r.link_gpu_name.as_str()),
            rs.map_or(0, |r| r.link_gpu_memory_mib),
        )
    } else {
        (None, None, None)
    };
    let status_note = remote_card_status_note(s);

    let kv = |k: &'static str, v: String| {
        row()
            .w_full()
            .center_y()
            .justify_between()
            .gap(10.0)
            .child(text(k).font(font(12.0, 440.0).lh(16.0)).color(t.muted))
            .child(
                text(v)
                    .font(font(12.5, 500.0).lh(16.0))
                    .color(t.text)
                    .truncate(),
            )
    };

    let mut card_el = card(t)
        .key("qr-engine-summary")
        .px(18.0)
        .py(15.0)
        .gap(11.0)
        .child(
            col()
                .key("qr-remote-head")
                .w_full()
                .gap(7.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(8.0)
                        .child(icon(&icons::AUDIO_LINES, 17.0).color(t.accent_soft))
                        .child(
                            text("Transcription model")
                                .font(font(13.0, 500.0).lh(18.0))
                                .color(t.body)
                                .grow(1.0),
                        )
                        .child(
                            link_button(t, "qr-model-change", "Change")
                                .help("Choose another speech model")
                                .on_press(|s: &mut AppState| {
                                    s.open_menu(DropdownMenu::Model, "qr-model-change");
                                }),
                        ),
                )
                .child(
                    text(model.to_owned())
                        .font(font(17.0, 650.0).lh(23.0))
                        .color(t.text)
                        .truncate(),
                ),
        )
        .child(remote_card_divider(t).key("qr-remote-div-1"))
        .child(
            col()
                .key("qr-remote-link")
                .w_full()
                .gap(10.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            text("Remote host")
                                .font(font(13.5, 560.0).lh(18.0))
                                .color(t.text),
                        )
                        .child(
                            row()
                                .center_y()
                                .gap(6.0)
                                .child(
                                    el().size(6.5, 6.5)
                                        .radius(3.25)
                                        .fill(status_dot)
                                        .a11y_hidden(),
                                )
                                .child(
                                    text(status_label)
                                        .font(font(12.5, 480.0).lh(16.0))
                                        .color(status_color),
                                ),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(6.0)
                        .child(
                            col()
                                .w(54.0)
                                .items_center()
                                .gap(6.0)
                                .child(icon(&icons::LAPTOP, 26.0).color(t.body))
                                .child(
                                    text("This PC")
                                        .font(font(12.5, 480.0).lh(16.0))
                                        .color(t.text),
                                ),
                        )
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .items_center()
                                .gap(2.0)
                                .child(
                                    text(route_label)
                                        .font(font(11.5, 420.0).lh(15.0))
                                        .color(t.muted),
                                )
                                .child(remote_python_wire(
                                    t,
                                    phase,
                                    s.rem_deep.link_pulse_phase,
                                    s.rem_deep.link_beat_anim,
                                    s.rem_deep.link_reply_anim,
                                ))
                                .child(
                                    text(wire_sub)
                                        .font(font(11.5, 420.0).lh(15.0))
                                        .color(t.muted),
                                ),
                        )
                        .child(
                            col()
                                .w(54.0)
                                .items_center()
                                .gap(6.0)
                                .child(icon(&icons::SERVER, 26.0).color(if connected {
                                    t.accent_soft
                                } else {
                                    t.muted
                                }))
                                .child(
                                    text(host.to_owned())
                                        .font(font(12.5, 480.0).lh(16.0))
                                        .color(if connected { t.text } else { t.muted })
                                        .truncate(),
                                ),
                        ),
                ),
        );

    if gpu.is_some() || memory.is_some() || compute.is_some() || status_note.is_some() {
        let mut footer = col().key("qr-remote-hw").w_full().gap(5.0);
        if let Some(gpu_name) = gpu {
            footer = footer.child(kv("GPU", gpu_name));
        }
        if let Some(vram) = memory {
            footer = footer.child(kv("GPU memory", vram));
        }
        if let Some(comp) = compute {
            footer = footer.child(kv("Compute", comp));
        }
        if let Some(note) = status_note {
            footer = footer.child(
                text(note)
                    .font(font(12.0, 420.0).lh(16.0))
                    .color(t.muted)
                    .wrap()
                    .w_full()
                    .pt(if connected { 3.0 } else { 0.0 }),
            );
        }
        card_el = card_el
            .child(remote_card_divider(t).key("qr-remote-div-2"))
            .child(footer);
    }

    card_el
}

fn model_card(s: &AppState, t: &Theme) -> El {
    if s.settings.selected_backend == "remote" {
        let paired_host = s
            .remote_status
            .as_ref()
            .and_then(|r| r.paired_host_name.as_deref())
            .or(s.settings.remote_paired_host.as_deref())
            .map(str::trim)
            .filter(|h| !h.is_empty());
        if let Some(host) = paired_host {
            return remote_model_card(s, t, host);
        }
    }

    let model = s
        .runtime_status
        .loaded_model_name
        .as_deref()
        .unwrap_or(&s.settings.selected_model_id)
        .trim();
    let busy = s.is_busy_dictating();
    let status = if s.runtime_status.ready || busy {
        let place = match s.settings.remote_paired_host.as_deref() {
            Some(host) if s.settings.remote_connected => format!(" on {host}"),
            Some(host) => format!(", {host} is offline"),
            None => String::new(),
        };
        let what = if busy {
            "Recording in progress…"
        } else {
            "Ready to record"
        };
        format!("{what}{place}")
    } else if s.runtime_status.message.trim().is_empty() {
        "Getting the speech engine ready…".to_owned()
    } else {
        s.runtime_status.message.clone()
    };
    let details = format!(
        "{} on {}",
        s.runtime_status.runtime_name, s.runtime_status.device_active
    );

    card(t)
        .key("qr-engine-summary")
        .px(18.0)
        .py(15.0)
        .gap(7.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(icon(&icons::AUDIO_LINES, 17.0).color(t.accent_soft))
                .child(
                    text("Transcription model")
                        .font(font(13.0, 500.0).lh(18.0))
                        .color(t.body)
                        .grow(1.0),
                )
                .child(
                    link_button(t, "qr-model-change", "Change")
                        .help("Choose another speech model")
                        .on_press(|s: &mut AppState| {
                            s.open_menu(DropdownMenu::Model, "qr-model-change");
                        }),
                ),
        )
        .child(
            text(
                if model.is_empty() {
                    "Choose a model"
                } else {
                    model
                }
                .to_owned(),
            )
            .font(font(17.0, 600.0).lh(23.0))
            .color(t.text)
            .truncate(),
        )
        .child(
            row()
                .w_full()
                .gap(10.0)
                .pl(4.0)
                .center_y()
                .help(details)
                .child(
                    el().size(8.0, 8.0)
                        .radius(4.0)
                        .fill(if s.runtime_status.ready {
                            t.off
                        } else {
                            t.amber
                        })
                        .a11y_hidden(),
                )
                .child(
                    text(status)
                        .font(font(12.0, 420.0).lh(17.0))
                        .color(t.muted)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        )
}

/// The name Start's profile goes by, or `None` for plain dictation.
fn start_profile_name(s: &AppState) -> Option<&str> {
    match s.start_profile_id() {
        "" => None,
        "standard-cleanup" => Some("Standard cleanup"),
        id => Some(
            s.profiles
                .iter()
                .find(|p| p.id == id)
                .map_or("Custom profile", |p| p.name.as_str()),
        ),
    }
}

/// Start, or Stop beside Cancel while a recording is being made.
fn record_controls(s: &AppState, t: &Theme) -> El {
    let shortcut = s.settings.record_toggle_hotkey.trim();
    let tip = if s.settings.global_hotkeys_enabled && !shortcut.is_empty() {
        format!("Shortcut: {shortcut}")
    } else {
        "Record what you say".to_owned()
    };
    let main = match s.overlay_phase {
        OverlayPhase::Recording => big_button(t, "qr-record-btn", "Stop", t.red),
        OverlayPhase::Transcribing => {
            big_button(t, "qr-record-btn", s.transcription_label(), t.green).opacity(0.6)
        }
        OverlayPhase::Cleaning => {
            big_button(t, "qr-record-btn", "Cleaning up…", t.green).opacity(0.6)
        }
        _ => big_button(t, "qr-record-btn", "Start Recording", t.green),
    }
    .help(tip)
    .grow(1.0)
    .on_press(|s: &mut AppState, tx: &mut Tx| s.dispatch_toggle_dictation(tx));

    let mut buttons = row().w_full().gap(8.0).child(main);
    if s.is_busy_dictating() {
        buttons = buttons.child(
            big_button(t, "qr-cancel-btn", "Cancel", t.amber)
                .w(88.0)
                .help("Throw this recording away (Esc)")
                .on_press(|s: &mut AppState, tx: &mut Tx| s.dispatch_cancel_dictation(tx)),
        );
        return buttons;
    }

    let below = if s.mic_test_active {
        mic_test_meter(s, t)
    } else {
        let profile = start_profile_name(s);
        row()
            .w_full()
            .h(18.0)
            .center()
            .gap(6.0)
            .child(icon(&icons::AUDIO_LINES, 15.0).color(t.accent_soft))
            .child(
                text(profile.unwrap_or("Plain dictation").to_owned())
                    .truncate()
                    .min_w(0.0)
                    .font(font(13.0, 700.0).lh(18.0))
                    .color(t.text),
            )
            .child(
                text(if profile.is_some() {
                    "·  AI cleanup on"
                } else {
                    "·  AI cleanup off"
                })
                .font(font(13.0, 420.0).lh(18.0))
                .color(t.body),
            )
    };
    col().w_full().gap(10.0).child(buttons).child(below)
}

fn mic_test_meter(s: &AppState, t: &Theme) -> El {
    let voice = Arc::clone(&s.meter_voice);
    let colors = [t.accent, t.green, t.amber, t.border];
    row()
        .key("qr-level-meter")
        .w_full()
        .h(34.0)
        .gap(8.0)
        .center_y()
        .child(
            canvas_with_live(&s.meter_rev, move |[w, h], _, shape: Shape| {
                let v = voice
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_else(|_| Voice::new());
                meter(shape, &v, w, h, colors)
            })
            .grow(1.0)
            .h(26.0)
            .a11y_hidden(),
        )
        .child(
            link_button(t, "qr-mic-test-stop", "Stop test")
                .on_press(|s: &mut AppState| s.toggle_mic_test()),
        )
}

fn options_card(s: &AppState, t: &Theme) -> El {
    let busy = s.is_busy_dictating();
    let mic_name = s
        .settings
        .audio_input_device_id
        .as_deref()
        .and_then(|id| s.devices.iter().find(|d| d.id == id))
        .map_or("System default", |d| d.name.as_str());
    let language = if s.settings.active_language.is_empty() {
        s.settings.language.as_str()
    } else {
        s.settings.active_language.as_str()
    };

    let picker = |key: &'static str,
                  label: &'static str,
                  value: String,
                  mark: &'static rune::Icon,
                  menu: DropdownMenu| {
        row()
            .key(key)
            .role("button")
            .label(format!("{label}: {value}"))
            .focusable(true)
            .w_full()
            .h(28.0)
            .pr(4.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .hover_fill(t.hover)
            .on_press(move |s: &mut AppState| s.open_menu(menu, key))
            .child(icon(mark, 16.0).color(t.muted))
            .child(
                text(label)
                    .font(font(13.0, 500.0).lh(18.0))
                    .color(t.text)
                    .grow(1.0),
            )
            .child(
                text(value)
                    .font(font(12.0, 500.0).lh(17.0))
                    .color(t.text)
                    .truncate()
                    .min_w(0.0)
                    .max_w(150.0),
            )
            .child(icon(&icons::CHEVRON_DOWN, 14.0).color(t.muted))
    };

    let streaming = s.settings.streaming_enabled;
    let echo = s.settings.echo_cancellation;
    let supported = s.runtime_status.live_preview_supported;
    let preview_allowed = supported && !echo;

    card(t)
        .py(11.0)
        .gap(6.0)
        .child(picker(
            "qr-mic-picker",
            "Microphone",
            mic_name.to_owned(),
            &icons::MIC,
            DropdownMenu::Mic,
        ))
        .child(picker(
            "qr-lang-picker",
            "Language",
            ow_core::catalog::language_label(language).to_string(),
            &icons::GLOBE,
            DropdownMenu::Lang,
        ))
        .child(el().w_full().h(1.0).fill(t.border_strong).a11y_hidden())
        .child(
            toggle_row(
                t,
                "qr-streaming-sw",
                "Live preview",
                if !supported {
                    "This model can't show words while you speak"
                } else if echo {
                    "Unavailable while echo cancel is on"
                } else {
                    "Show words while you speak"
                },
                streaming && preview_allowed,
                move |s, _| {
                    if preview_allowed {
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            streaming_enabled: Some(!streaming),
                            ..Default::default()
                        });
                    }
                },
            )
            .opacity(if preview_allowed && !busy { 1.0 } else { 0.45 }),
        )
        .child(
            toggle_row(
                t,
                "qr-echo-sw",
                "Echo cancel",
                "Remove what your speakers play from the recording",
                echo,
                move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        echo_cancellation: Some(!echo),
                        ..Default::default()
                    });
                },
            )
            .opacity(if busy { 0.45 } else { 1.0 }),
        )
}

fn toggle_row(
    t: &Theme,
    key: &'static str,
    title: &'static str,
    detail: &'static str,
    on: bool,
    on_toggle: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    row()
        .w_full()
        .h(31.0)
        .center_y()
        .justify_between()
        .help(detail)
        .child(text(title).font(font(13.0, 500.0).lh(18.0)).color(t.text))
        .child(small_switch(t, key, title, on, on_toggle))
}

fn format_file_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", (bytes + 512) / 1024)
    } else {
        format!("{bytes} B")
    }
}

fn format_channels(channels: u16) -> String {
    match channels {
        0 => String::new(),
        1 => "Mono".into(),
        2 => "Stereo".into(),
        n => format!("{n} ch"),
    }
}

fn format_media_meta(
    duration_sec: Option<f64>,
    sample_rate: Option<u32>,
    channels: Option<u16>,
    file_size_bytes: u64,
) -> String {
    let mut parts = Vec::new();
    if let Some(d) = duration_sec
        && d.is_finite()
        && d > 0.0
    {
        parts.push(fmt_duration_ms((d * 1000.0).round() as i64));
    }
    if let Some(sr) = sample_rate
        && sr > 0
    {
        let khz = f64::from(sr) / 1000.0;
        if (khz.fract()).abs() < 0.05 {
            parts.push(format!("{:.0} kHz", khz));
        } else {
            parts.push(format!("{:.1} kHz", khz));
        }
    }
    if let Some(ch) = channels {
        let label = format_channels(ch);
        if !label.is_empty() {
            parts.push(label);
        }
    }
    if file_size_bytes > 0 {
        parts.push(format_file_size(file_size_bytes));
    }
    parts.join(" · ")
}

fn probed_preview_card(t: &Theme, info: &ProbedUploadInfo) -> El {
    let meta = format_media_meta(
        Some(info.duration_sec),
        Some(info.sample_rate),
        Some(info.channels),
        info.file_size_bytes,
    );
    let enqueue_input = UiUploadFileInput {
        request_id: None,
        file_name: info.file_name.clone(),
        file_size_bytes: info.file_size_bytes,
        file_path: Some(info.file_path.clone()),
    };
    let reprobe_path = info.file_path.clone();

    col()
        .key("qr-probed-upload-card")
        .w_full()
        .padding(10.0)
        .gap(7.0)
        .radius(10.0)
        .fill(t.tint.alpha(0.6))
        .border(1.0, t.accent.alpha(0.45))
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
                        .grow(1.0)
                        .min_w(0.0)
                        .child(icon(&icons::FILE_TEXT, 13.0).color(t.accent_soft))
                        .child(
                            text(info.file_name.clone())
                                .font(font(12.5, 620.0))
                                .color(t.text)
                                .truncate(),
                        ),
                )
                .child(
                    icon_button(
                        t,
                        "qr-probed-dismiss",
                        "Dismiss probed file",
                        &icons::X,
                        t.muted,
                        22.0,
                    )
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        if let Some(b) = s.backend.as_ref() {
                            b.clear_last_probed_upload();
                        }
                        tx.wake_after(std::time::Duration::ZERO);
                    }),
                ),
        )
        .child(
            text(if meta.is_empty() {
                "Ready to transcribe locally".to_string()
            } else {
                meta
            })
            .font(font(11.5, 500.0))
            .color(t.accent_soft),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(
                    pill_button(
                        t,
                        "qr-probed-enqueue",
                        "Transcribe",
                        Some(&icons::PLAY),
                        true,
                    )
                    .grow(1.0)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        let model = s.settings.selected_model_id.clone();
                        if let Some(b) = s.backend.clone() {
                            b.clear_last_probed_upload();
                            b.enqueue_upload_files(vec![enqueue_input.clone()], model);
                        }
                        tx.wake_after(std::time::Duration::ZERO);
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "qr-probed-reprobe",
                        "Refresh",
                        Some(&icons::REFRESH),
                        false,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.probe_upload_file(reprobe_path.clone());
                        }
                    }),
                ),
        )
}

/// Audio and video files: the drop zone, the files waiting, and their progress.
fn files_card(s: &AppState, t: &Theme) -> El {
    let completed: Vec<&str> = s
        .upload_jobs
        .iter()
        .filter(|j| j.status == "completed")
        .filter_map(|j| j.transcript.as_deref().map(str::trim))
        .filter(|txt| !txt.is_empty())
        .collect();
    let mut c = col().w_full().gap(10.0).child(drop_zone(s, t));
    if !completed.is_empty() {
        let copied = s
            .copied_key
            .as_ref()
            .is_some_and(|(k, _)| k == "qr-upload-copy-all");
        let words = completed.join("\n\n---\n\n");
        c = c.child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(section_label(t, "Files"))
                .child(
                    link_button(
                        t,
                        "qr-upload-copy-all",
                        if copied { "Copied" } else { "Copy all" },
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.copy_text("qr-upload-copy-all", words.clone(), tx);
                    }),
                ),
        );
    }

    // Batch upload options (cleanup profile + Separate / Sequential / Custom relation)
    let mut rel_row = row().w_full().gap(4.0);
    for (rel, lbl) in [
        (BatchRelation::Separate, "Separate"),
        (BatchRelation::Sequential, "Combined"),
        (BatchRelation::Custom, "Custom"),
    ] {
        let on = s.quick_extra.upload_relation == rel;
        rel_row = rel_row.child(
            pill_button(t, format!("qr-upl-rel-{lbl}"), lbl, None, on)
                .h(26.0)
                .px(8.0)
                .grow(1.0)
                .on_press(move |s: &mut AppState| s.quick_extra.upload_relation = rel),
        );
    }

    let mut prof_chips = row().w_full().gap(4.0).flex_wrap().child(
        pill_button(
            t,
            "qr-upl-prof-std",
            "Standard",
            None,
            s.quick_extra.upload_profile_id.is_empty(),
        )
        .h(24.0)
        .px(7.0)
        .on_press(|s: &mut AppState| s.quick_extra.upload_profile_id.clear()),
    );
    for p in s.profiles.iter().take(5) {
        let pid = p.id.clone();
        let on = s.quick_extra.upload_profile_id == p.id;
        prof_chips = prof_chips.child(
            pill_button(t, format!("qr-upl-prof-{}", p.id), p.name.clone(), None, on)
                .h(24.0)
                .px(7.0)
                .on_press(move |s: &mut AppState| s.quick_extra.upload_profile_id = pid.clone()),
        );
    }

    if !s.quick_extra.staged_uploads.is_empty() {
        let count = s.quick_extra.staged_uploads.len();
        let mut staged_box = col()
            .key("qr-staged-batch")
            .w_full()
            .padding(10.0)
            .gap(7.0)
            .radius(10.0)
            .fill(t.field)
            .border(1.0, t.accent.alpha(0.4))
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        text(format!("Staged batch ({count})"))
                            .font(font(12.0, 620.0))
                            .color(t.text),
                    )
                    .child(
                        icon_button(
                            t,
                            "qr-staged-clear",
                            "Clear staged files",
                            &icons::X,
                            t.muted,
                            22.0,
                        )
                        .on_press(|s: &mut AppState| s.quick_extra.staged_uploads.clear()),
                    ),
            );
        for (idx, item) in s.quick_extra.staged_uploads.iter().enumerate() {
            let can_up = idx > 0;
            let can_down = idx + 1 < count;
            staged_box = staged_box.child(
                row()
                    .key(format!("qr-staged-{idx}-{}", item.file_name))
                    .w_full()
                    .gap(4.0)
                    .center_y()
                    .child(
                        text(format!("{}. {}", idx + 1, item.file_name))
                            .font(font(11.5, 500.0))
                            .color(t.text)
                            .truncate()
                            .grow(1.0),
                    )
                    .child(
                        icon_button(
                            t,
                            format!("qr-stg-info-{idx}"),
                            "File info",
                            &icons::SCAN,
                            t.muted,
                            20.0,
                        )
                        .on_press({
                            let path = item.file_path.clone();
                            move |s: &mut AppState| {
                                if let (Some(b), Some(path)) = (s.backend.clone(), path.clone()) {
                                    b.probe_upload_file(path);
                                }
                            }
                        }),
                    )
                    .child(
                        icon_button(
                            t,
                            format!("qr-stg-up-{idx}"),
                            "Move up",
                            &icons::CHEVRON_UP,
                            if can_up { t.muted } else { t.faint },
                            20.0,
                        )
                        .on_press(move |s: &mut AppState| {
                            if idx > 0 && idx < s.quick_extra.staged_uploads.len() {
                                s.quick_extra.staged_uploads.swap(idx, idx - 1);
                            }
                        }),
                    )
                    .child(
                        icon_button(
                            t,
                            format!("qr-stg-dn-{idx}"),
                            "Move down",
                            &icons::CHEVRON_DOWN,
                            if can_down { t.muted } else { t.faint },
                            20.0,
                        )
                        .on_press(move |s: &mut AppState| {
                            if idx + 1 < s.quick_extra.staged_uploads.len() {
                                s.quick_extra.staged_uploads.swap(idx, idx + 1);
                            }
                        }),
                    )
                    .child(
                        icon_button(
                            t,
                            format!("qr-stg-rm-{idx}"),
                            "Remove",
                            &icons::X,
                            t.muted,
                            20.0,
                        )
                        .on_press(move |s: &mut AppState| {
                            if idx < s.quick_extra.staged_uploads.len() {
                                s.quick_extra.staged_uploads.remove(idx);
                            }
                        }),
                    ),
            );
        }
        staged_box = staged_box.child(rel_row).child(prof_chips);
        if s.quick_extra.upload_relation == BatchRelation::Custom {
            staged_box = staged_box.child(single_line_input(
                t,
                "qr-upl-custom-inst",
                "How do these files relate?",
                &s.quick_extra.upload_custom_instructions,
                |s| &mut s.quick_extra.upload_custom_instructions,
            ));
        }
        staged_box = staged_box.child(
            pill_button(
                t,
                "qr-staged-run",
                format!("Transcribe {count} File(s)"),
                Some(&icons::PLAY),
                true,
            )
            .w_full()
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                let files = s.quick_extra.staged_uploads.clone();
                if files.is_empty() {
                    return;
                }
                let opts = UploadOptions {
                    relation: s.quick_extra.upload_relation,
                    custom_instructions: s
                        .quick_extra
                        .upload_custom_instructions
                        .text
                        .trim()
                        .to_string(),
                    custom_combine: s.quick_extra.upload_custom_combine,
                    profile_id: s.quick_extra.upload_profile_id.clone(),
                    decode_on_host: s.quick_extra.upload_decode_on_host,
                };
                if let Some(b) = s.backend.clone() {
                    b.enqueue_upload_batch(files, s.settings.selected_model_id.clone(), opts);
                } else {
                    s.toast(
                        "Upload requires a live backend session",
                        ToastTone::Info,
                        tx,
                    );
                }
            }),
        );
        c = c.child(staged_box);
    }

    if let Some(probed) = s.backend.as_ref().and_then(|b| b.last_probed_upload()) {
        c = c.child(probed_preview_card(t, &probed));
    }

    {
        let show_progress = s.set_deep.core_bool("show_transcription_progress", true);
        for job in &s.upload_jobs {
            let jid = job.id.clone();
            let pct = (job.progress.min(100) as f32) / 100.0;
            let bar_color = match job.status.as_str() {
                "completed" => t.green,
                "failed" | "canceled" => t.red,
                _ => t.accent,
            };
            let probed = s
                .backend
                .as_ref()
                .and_then(|b| b.probed_upload_for(&job.file_name));
            let meta = format_media_meta(
                job.duration_sec
                    .or_else(|| probed.as_ref().map(|p| p.duration_sec)),
                probed.as_ref().map(|p| p.sample_rate),
                probed.as_ref().map(|p| p.channels),
                job.file_size_bytes
                    .max(probed.as_ref().map_or(0, |p| p.file_size_bytes)),
            );

            let mut row_card = col()
                .key(format!("upload-{}", job.id))
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(5.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .gap(6.0)
                        .child(
                            text(job.file_name.clone())
                                .font(font(12.5, 520.0))
                                .color(t.text)
                                .truncate()
                                .grow(1.0),
                        )
                        .child(badge(
                            job_status(&job.status, job.progress, show_progress),
                            if job.status == "completed" {
                                t.green_text
                            } else if job.status == "failed" {
                                t.red_text
                            } else {
                                t.accent_soft
                            },
                            if job.status == "completed" {
                                t.green_wash
                            } else if job.status == "failed" {
                                t.red_wash
                            } else {
                                t.tint
                            },
                        ))
                        .child(
                            icon_button(
                                t,
                                format!("upload-rm-{}", job.id),
                                "Cancel or remove upload",
                                &icons::X,
                                t.muted,
                                22.0,
                            )
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.remove_upload_job(jid.clone());
                                } else {
                                    s.upload_jobs.retain(|j| j.id != jid);
                                }
                            }),
                        ),
                );
            if !meta.is_empty() {
                row_card =
                    row_card.child(text(meta).font(font(11.0, 460.0)).color(t.muted).truncate());
            }
            if let Some(txt) = &job.transcript
                && !txt.trim().is_empty()
            {
                let cp_txt = txt.clone();
                let cp_key = format!("upl-cp-{}", job.id);
                let is_cp = s.copied_key.as_ref().is_some_and(|(k, _)| k == &cp_key);
                row_card = row_card.child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .gap(6.0)
                        .child(
                            text(txt.replace('\n', " "))
                                .font(font(11.2, 420.0))
                                .color(t.body)
                                .truncate()
                                .grow(1.0),
                        )
                        .child(
                            icon_button(
                                t,
                                format!("upl-copy-btn-{}", job.id),
                                if is_cp { "Copied" } else { "Copy transcript" },
                                if is_cp { &icons::CHECK } else { &icons::COPY },
                                if is_cp { t.green_text } else { t.muted },
                                22.0,
                            )
                            .on_press(
                                move |s: &mut AppState, tx: &mut Tx| {
                                    s.copy_text(cp_key.clone(), cp_txt.clone(), tx);
                                },
                            ),
                        ),
                );
            }
            if show_progress {
                row_card = row_card.child(
                    row()
                        .w_full()
                        .h(4.0)
                        .radius(2.0)
                        .fill(t.border)
                        .child(
                            el().grow(pct.max(0.03))
                                .h_full()
                                .radius(2.0)
                                .fill(bar_color),
                        )
                        .child(el().grow((1.0 - pct.max(0.03)).max(0.001))),
                );
            }
            c = c.child(row_card);
        }
    }
    c
}

fn drop_zone(s: &AppState, t: &Theme) -> El {
    let hint = |label: &'static str, color: Color| {
        text(label).font(font(14.0, 700.0).lh(19.0)).color(color)
    };
    row()
        .key("qr-upload-pick")
        .role("button")
        .label("Choose audio or video files to transcribe")
        .focusable(true)
        .w_full()
        .h(80.0)
        .gap(12.0)
        .center()
        .radius(12.0)
        .border(2.0, t.border_strong)
        .border_dash(8.0, 6.0)
        .hover_border(t.accent)
        .focus_ring(2.0, 1.5, t.focus_ring_color())
        .opacity(if s.is_busy_dictating() { 0.45 } else { 1.0 })
        .accepts_extensions(AUDIO_DROP_EXTS)
        .on_drop_files(|s: &mut AppState, files, tx| s.handle_dropped_files(files, tx))
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            if let Some(b) = s.backend.clone() {
                b.pick_stage_upload_files();
            } else {
                s.toast(
                    "File upload requires a live backend session",
                    ToastTone::Info,
                    tx,
                );
            }
        })
        .child(
            el().size(36.0, 36.0)
                .radius(18.0)
                .center()
                .fill(profile_tint(t, "blue", 0).rest)
                .child(icon(&icons::UPLOAD, 20.0).color(t.accent_soft))
                .a11y_hidden(),
        )
        .child(
            col()
                .gap(2.0)
                .child(
                    row()
                        .gap(5.0)
                        .child(hint("Drop audio here or", t.text))
                        .child(hint("browse", t.accent_soft)),
                )
                .child(
                    text("Drop on a profile to use it")
                        .font(font(14.0, 420.0).lh(19.0))
                        .color(t.muted),
                ),
        )
}

fn speech_setup_banner(s: &AppState, t: &Theme) -> Option<El> {
    if s.booting || s.runtime_status.ready {
        return None;
    }
    let missing: Vec<_> = s
        .remote_extra
        .components
        .iter()
        .filter(|c| {
            c.status != "installed" && (c.id == s.settings.selected_model_id || c.kind == "runtime")
        })
        .take(3)
        .cloned()
        .collect();
    let offline = s.settings.hf_access_policy == "offline";
    let active_downloads: Vec<_> = s.quick_extra.downloads.values().cloned().collect();

    let mut banner = col()
        .key("qr-speech-setup-banner")
        .w_full()
        .padding(14.0)
        .gap(10.0)
        .radius(13.0)
        .fill(t.amber_wash)
        .border(1.0, t.amber.alpha(0.45))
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
                        .child(icon(&icons::WARNING, 16.0).color(t.amber_text))
                        .child(
                            text(if s.runtime_status.message.trim().is_empty() {
                                "Speech runtime or model needs setup before recording.".to_string()
                            } else {
                                s.runtime_status.message.clone()
                            })
                            .font(font(13.0, 600.0))
                            .color(t.text)
                            .wrap(),
                        ),
                )
                .child(
                    pill_button(
                        t,
                        "qr-open-wizard",
                        "Guided setup",
                        Some(&icons::SPARKLES),
                        false,
                    )
                    .on_press(|s: &mut AppState| s.setup_wizard_open = true),
                ),
        );

    for dl in &active_downloads {
        banner = banner.child(
            col()
                .key(format!("qr-dl-{}", dl.id))
                .w_full()
                .gap(4.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .child(
                            text(if dl.message.is_empty() {
                                format!("Installing {}…", dl.id)
                            } else {
                                dl.message.clone()
                            })
                            .font(font(12.0, 520.0))
                            .color(t.text),
                        )
                        .child(
                            text(format!("{}%", dl.percent))
                                .font(font(12.0, 600.0))
                                .color(t.accent_soft),
                        ),
                )
                .child({
                    let frac = (f32::from(dl.percent) / 100.0).clamp(0.04, 1.0);
                    row()
                        .w_full()
                        .h(5.0)
                        .radius(3.0)
                        .fill(t.border)
                        .child(el().grow(frac).h_full().radius(3.0).fill(t.accent))
                        .child(el().grow((1.0 - frac).max(0.001)))
                }),
        );
    }

    let mut actions = row().w_full().gap(8.0).flex_wrap();
    if !offline {
        if let Some(first) = missing.first() {
            let pkg_id = first.id.clone();
            let pkg_name = first.name.clone();
            actions = actions.child(
                pill_button(
                    t,
                    "qr-install-pkg",
                    format!("Install {pkg_name}"),
                    Some(&icons::DOWNLOAD),
                    true,
                )
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.download_component(pkg_id.clone());
                    }
                }),
            );
        } else {
            actions = actions.child(
                pill_button(
                    t,
                    "qr-reload-rt",
                    "Reload Speech Engine",
                    Some(&icons::REFRESH),
                    true,
                )
                .on_press(|s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.reload_runtime();
                    }
                }),
            );
        }
    }
    actions = actions
        .child(
            pill_button(
                t,
                "qr-adopt-models",
                "Adopt Existing Models",
                Some(&icons::FOLDER),
                false,
            )
            .on_press(|s: &mut AppState| {
                s.setup_wizard.adopt_busy = true;
                if let Some(b) = s.backend.clone() {
                    b.adopt_existing_models(None);
                }
            }),
        )
        .child(
            pill_button(
                t,
                "qr-manage-models",
                "Audio & Speech Settings",
                Some(&icons::SLIDERS_HORIZONTAL),
                false,
            )
            .on_press(|s: &mut AppState| {
                crate::pages::settings::open_page(s, crate::state::SettingsPage::VoiceModel);
            }),
        );

    Some(banner.child(actions))
}

fn gpu_crash_banner(s: &AppState, t: &Theme) -> Option<El> {
    let msg = s.remote_extra.gpu_crash_offer_message.as_ref()?;
    Some(
        row()
            .key("qr-gpu-crash-banner")
            .w_full()
            .padding(12.0)
            .gap(10.0)
            .center_y()
            .justify_between()
            .radius(12.0)
            .fill(t.red_wash)
            .border(1.0, t.red.alpha(0.5))
            .child(
                text(msg.clone())
                    .font(font(12.5, 520.0))
                    .color(t.red_text)
                    .wrap()
                    .grow(1.0),
            )
            .child(
                row()
                    .gap(6.0)
                    .child(
                        pill_button(t, "qr-gpu-cpu", "Switch to CPU", None, true).on_press(
                            |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.dismiss_gpu_crash_offer(true);
                                } else {
                                    s.remote_extra.gpu_crash_offer_message = None;
                                }
                            },
                        ),
                    )
                    .child(
                        pill_button(t, "qr-gpu-dismiss", "Keep GPU", None, false).on_press(
                            |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.dismiss_gpu_crash_offer(false);
                                } else {
                                    s.remote_extra.gpu_crash_offer_message = None;
                                }
                            },
                        ),
                    ),
            ),
    )
}

/// Nothing recording: pick what to make, or take a recent recording.
fn idle_stage(s: &AppState, t: &Theme, width: f32) -> El {
    let plain_on = s.start_profile_id().is_empty();
    let standard_on = s.start_profile_id() == "standard-cleanup";

    let mut stage = col()
        .key("qr-stage-idle")
        .w_full()
        .px(24.0)
        .pt(20.0)
        .pb(16.0)
        .gap(12.0);
    if s.meeting_recording {
        stage = stage.child(
            row()
                .key("qr-meeting-lock-banner")
                .w_full()
                .padding(12.0)
                .gap(10.0)
                .center_y()
                .justify_between()
                .radius(12.0)
                .fill(t.purple_wash)
                .border(1.0, t.purple.alpha(0.5))
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(icon(&icons::USERS, 15.0).color(t.purple_text))
                        .child(
                            text("Meeting Mode is actively recording. Starting Quick Record may pause or share your microphone.")
                                .font(font(12.5, 540.0))
                                .color(t.text)
                                .wrap(),
                        ),
                )
                .child(
                    pill_button(t, "qr-jump-meeting", "Open Meeting", Some(&icons::ARROW_LEFT), false)
                        .on_press(|s: &mut AppState| s.navigate_to_page(Page::Meeting)),
                ),
        );
    }
    if let Some(crash) = gpu_crash_banner(s, t) {
        stage = stage.child(crash);
    }
    if let Some(setup) = speech_setup_banner(s, t) {
        stage = stage.child(setup);
    }

    stage = stage
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .justify_between()
                .child(
                    heading(t, "What are you making?")
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    link_button(t, "qr-open-settings", "Edit profiles")
                        .help("Change cleanup profiles and their recording shortcuts")
                        .on_press(|s: &mut AppState| {
                            crate::pages::settings::open_page(s, SettingsPage::Profiles);
                        }),
                ),
        )
        .child(plain_tile(t, plain_on))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("AI cleanup profiles")
                        .font(font(13.0, 600.0).lh(17.0))
                        .color(t.text),
                )
                .child(link_button(t, "qr-new-profile", "+ New profile").on_press(
                    |s: &mut AppState| {
                        s.profile_editor = Some(crate::app_models::ProfileEditorState::default());
                    },
                )),
        );

    const TILE_MIN_WIDTH: f32 = 186.0;
    const GAP: f32 = 12.0;
    let columns = (((width + GAP) / (TILE_MIN_WIDTH + GAP)) as usize).clamp(1, 3);
    let mut grid = col().key("qr-profile-grid").w_full().gap(GAP);
    let mut tiles = vec![profile_tile(
        t,
        ProfileTile {
            id: "standard-cleanup",
            name: "Standard cleanup",
            summary: "Fixes punctuation and removes filler words".to_owned(),
            mark: &icons::WAND_SPARKLES,
            tint: profile_tint(t, "green", 4),
            on: standard_on,
            shortcut: "",
        },
    )];
    for (place, p) in s.profiles.iter().enumerate() {
        tiles.push(profile_tile(
            t,
            ProfileTile {
                id: &p.id,
                name: &p.name,
                summary: profile_summary(&p.id, &p.instructions),
                mark: profile_icon(&p.icon, &p.name),
                tint: profile_tint(t, &p.color, place),
                on: s.start_profile_id() == p.id,
                shortcut: &p.hotkey,
            },
        ));
    }
    let mut tiles = tiles.into_iter();
    while !tiles.as_slice().is_empty() {
        let mut line = row()
            .key(format!("qr-profile-row-{}", tiles.len()))
            .w_full()
            .gap(GAP);
        let mut filled = 0;
        for tile in tiles.by_ref().take(columns) {
            line = line.child(tile.w(0.0).grow(1.0).min_w(0.0));
            filled += 1;
        }
        for _ in filled..columns {
            line = line.child(el().w(0.0).grow(1.0).min_w(0.0));
        }
        grid = grid.child(line);
    }
    stage = stage.child(grid);

    stage = stage.child(section_label(t, "Recent").mt(6.0));
    if s.history.is_empty() {
        stage = stage.child(
            text("Your recordings show up here, ready to copy.")
                .font(font(12.0, 420.0).lh(17.0))
                .color(t.muted),
        );
    } else {
        let mut recent = col().w_full();
        for entry in s.history.iter().take(8) {
            recent = recent.child(recent_row(s, t, entry));
        }
        stage = stage.child(recent);
    }

    if let Some(vr) = &s.quick_extra.voice_routing
        && vr.enabled
    {
        stage = stage.child(
            text(vr.message.clone())
                .font(font(12.5, 460.0))
                .color(if vr.ready { t.green_text } else { t.amber_text })
                .wrap()
                .w_full(),
        );
    }
    stage
}

/// A recording on the stage, and the moments after it while the words are made.
fn live_stage(s: &AppState, t: &Theme) -> El {
    let phase = match s.overlay_phase {
        OverlayPhase::Transcribing => Some(s.transcription_label()),
        OverlayPhase::Cleaning => Some("Cleaning up…".into()),
        _ => None,
    };
    let title = start_profile_name(s).unwrap_or("Recording");
    let mut head = row()
        .w_full()
        .h(64.0)
        .pl(18.0)
        .pr(16.0)
        .gap(12.0)
        .center_y()
        .radius(12.0)
        .border(
            1.0,
            if phase.is_none() {
                t.red.alpha(0.42)
            } else {
                t.border
            },
        );
    if phase.is_none() {
        head = head.fill(blend(t.sunken, t.red, 0.16)).child(
            el().size(10.0, 10.0)
                .radius(5.0)
                .fill(t.red)
                .outline(4.0, 0.0, t.red.alpha(0.25))
                .a11y_hidden(),
        );
    } else {
        head = head.fill(t.surface);
    }
    head = head.child(
        text(title.to_owned())
            .font(font(16.0, 700.0).lh(22.0))
            .color(t.text)
            .truncate(),
    );
    head = match phase {
        None => head.child(level_strip(s, t)),
        Some(phase) => head.child(
            text(phase)
                .font(font(12.0, 420.0).lh(17.0))
                .color(t.muted)
                .grow(1.0),
        ),
    };
    head = head.child(
        text(fmt_clock(s.recording_secs))
            .font(font(20.0, 700.0).lh(26.0))
            .color(t.text),
    );

    let words = s.live_preview_text.trim();
    let placeholder = if s.settings.streaming_enabled {
        "Your words show up here as you speak."
    } else {
        "Your words show up here when you stop."
    };
    col()
        .key("qr-stage-live")
        .w_full()
        .padding(16.0)
        .gap(14.0)
        .child(head)
        .child(
            col()
                .key("qr-live-words")
                .w_full()
                .grow(1.0)
                .min_h(120.0)
                .px(12.0)
                .py(8.0)
                .scroll(ScrollSpec::default())
                .child(
                    text(if words.is_empty() { placeholder } else { words }.to_owned())
                        .font(font(16.0, 420.0).lh(24.0))
                        .color(if words.is_empty() { t.faint } else { t.text })
                        .wrap()
                        .w_full(),
                ),
        )
}

/// The voice as bars, newest at the right.
fn level_strip(s: &AppState, t: &Theme) -> El {
    const STEP: f32 = 6.0;
    let voice = Arc::clone(&s.meter_voice);
    let color = t.red_text;
    canvas_with_live(&s.meter_rev, move |[w, h], _, mut shape: Shape| {
        let voice = voice
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| Voice::new());
        let count = (w / STEP).max(1.0) as usize;
        for place in 0..count {
            let along = place as f32 / count as f32;
            let tall = (voice.at(along) * (h - 4.0)).max(3.0);
            shape = shape.rounded_rect(
                [place as f32 * STEP, (h - tall) / 2.0, 3.0, tall],
                1.5,
                color.alpha(0.25 + 0.75 * along),
            );
        }
        shape
    })
    .grow(1.0)
    .min_w(40.0)
    .h(44.0)
    .a11y_hidden()
}

/// Finished words: copy them, compare with what was heard, or write them in another style.
fn result_stage(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> El {
    let id = entry.id.clone();
    let copy_id = format!("result-{id}");
    let copied = s.copied_key.as_ref().is_some_and(|(k, _)| k == &copy_id);
    let restyled = s
        .quick_extra
        .restyled_preview
        .as_ref()
        .filter(|(eid, _, _)| eid == &entry.id);
    let has_raw = !entry.raw_text.trim().is_empty() && entry.raw_text.trim() != entry.text.trim();
    let show_raw = s.quick_extra.result_show_raw && has_raw;
    let words = if show_raw {
        entry.raw_text.clone()
    } else if let Some((_, _, words)) = restyled {
        words.clone()
    } else {
        entry.text.clone()
    };

    let profile = restyled.map(|(_, name, _)| name.as_str()).or_else(|| {
        entry
            .source_name
            .as_deref()?
            .strip_prefix("Quick Record · ")
    });
    let mut meta = vec![
        format!("{} words", fmt_thousands(entry.word_count)),
        fmt_duration_ms(entry.duration_ms),
    ];
    if entry.cleaned_up || restyled.is_some() {
        meta.push("cleaned up".to_owned());
    }
    if let Some(stats) = &entry.dictation_stats {
        meta.push(format!("written in {} ms", stats.transcription_ms));
    }

    let mut head = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(icon(&icons::TEXT_PLUS, 24.0).color(t.muted))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(profile.unwrap_or("Dictation").to_owned())
                        .font(font(16.0, 700.0).lh(21.0))
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    text(meta.join(" · "))
                        .font(font(12.0, 420.0).lh(16.0))
                        .color(t.muted)
                        .truncate(),
                )
                .help(result_timing(entry)),
        );
    if let Some(reference) = &entry.reference {
        head = head.child(ref_chip(s, t, "qr-res", reference));
    }
    head = head.child(
        icon_button(
            t,
            "qr-result-back",
            "Back to profiles",
            &icons::X,
            t.muted,
            28.0,
        )
        .on_press(|s: &mut AppState| {
            s.last_result = None;
            s.quick_extra.restyled_preview = None;
            s.quick_extra.result_show_raw = false;
        }),
    );

    let copy_words = words.clone();
    let mut actions = row().w_full().gap(10.0).center_y().flex_wrap().child(
        pill_button(
            t,
            "qr-result-copy",
            if copied { "Copied" } else { "Copy" },
            Some(if copied { &icons::CHECK } else { &icons::COPY }),
            true,
        )
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.copy_text(copy_id.clone(), copy_words.clone(), tx);
        }),
    );
    if has_raw {
        let side = |key: &'static str, label: &'static str, on: bool, raw: bool| {
            el().key(key)
                .role("radio")
                .label(label)
                .checked(on)
                .focusable(true)
                .h(26.0)
                .px(12.0)
                .center()
                .radius(6.0)
                .fill(if on { t.accent } else { Color::TRANSPARENT })
                .focus_ring(1.5, 0.0, t.focus_ring_color())
                .on_press(move |s: &mut AppState| s.quick_extra.result_show_raw = raw)
                .child(
                    text(label)
                        .font(font(12.0, 600.0).lh(16.0))
                        .color(if on { Color::WHITE } else { t.muted })
                        .a11y_hidden(),
                )
        };
        actions = actions.child(
            row()
                .key("qr-result-tabs")
                .padding(2.0)
                .radius(8.0)
                .fill(t.bg)
                .border(1.0, t.border)
                .child(side("qr-res-tab-fixed", "AI", !show_raw, false))
                .child(side("qr-res-tab-raw", "Original", show_raw, true)),
        );
    }
    actions = actions.child(el().grow(1.0));
    if entry.audio_path.is_some() {
        actions = actions.child(
            link_button(t, "qr-result-retry", "Transcribe again").on_press(
                move |s: &mut AppState| {
                    s.review_saved_recording(
                        id.clone(),
                        crate::state::SavedRecordingAction::Transcribe { scope: None },
                    );
                },
            ),
        );
    }
    let open_entry = entry.clone();
    actions = actions
        .child(
            link_button(t, "qr-result-inspect", "Open recording")
                .on_press(move |s: &mut AppState| s.open_history_entry(open_entry.clone())),
        )
        .child(
            link_button(
                t,
                "qr-restyle",
                if s.quick_extra.restyle_busy {
                    "Writing…"
                } else {
                    "Try another style"
                },
            )
            .help("Write what you said again, in another profile")
            .on_press(|s: &mut AppState| {
                if !s.quick_extra.restyle_busy {
                    s.open_menu(DropdownMenu::Restyle, "qr-restyle");
                }
            }),
        );

    col()
        .key("qr-stage-result")
        .w_full()
        .px(24.0)
        .py(18.0)
        .gap(12.0)
        .child(head)
        .child(
            col()
                .key("qr-result-words")
                .w_full()
                .grow(1.0)
                .min_h(120.0)
                .px(4.0)
                .scroll(ScrollSpec::default())
                .child(
                    text(words)
                        .font(font(16.0, 420.0).lh(24.0))
                        .color(t.text)
                        .wrap()
                        .w_full()
                        .selectable(true),
                ),
        )
        .child(actions)
}

/// How long each step of a recording took, for the tooltip over its word count.
fn result_timing(entry: &UiHistoryEntry) -> String {
    let Some(stats) = &entry.dictation_stats else {
        return format!("{} words", fmt_thousands(entry.word_count));
    };
    let mut parts = vec![format!("Transcription: {} ms", stats.transcription_ms)];
    if let Some(ms) = stats.cleanup_ms {
        parts.push(format!("AI cleanup: {ms} ms"));
    }
    if let Some(host) = &stats.remote_host {
        parts.push(format!("Host: {host}"));
    }
    if let Some(ms) = stats.host_ms {
        parts.push(format!("Host processing: {ms} ms"));
    }
    if let Some(ms) = stats.network_ms {
        parts.push(format!("Network: {ms} ms"));
    }
    if let Some(size) = stats.file_size_bytes {
        parts.push(format!("Audio size: {}", format_file_size(size)));
    }
    parts.join(" · ")
}

/// `9:42 AM` today, else `Yesterday` or the date.
fn when_text(created_at: &str) -> String {
    let Ok(stamp) = chrono::DateTime::parse_from_rfc3339(created_at) else {
        return short_timestamp(created_at);
    };
    let then = stamp.with_timezone(&chrono::Local);
    let days = (chrono::Local::now().date_naive() - then.date_naive()).num_days();
    match days {
        0 => then.format("%-I:%M %p").to_string(),
        1 => "Yesterday".to_owned(),
        _ => then.format("%b %-d").to_string(),
    }
}

fn recent_row(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> El {
    let id = entry.id.clone();
    let copy_key = format!("recent-copy-{id}");
    let copied = s.copied_key.as_ref().is_some_and(|(k, _)| k == &copy_key);
    let open_entry = entry.clone();
    let copy_text = entry.text.clone();
    let words = entry.text.split_whitespace().collect::<Vec<_>>().join(" ");

    let mut line = row()
        .key(format!("qr-recent-{id}"))
        .w_full()
        .h(44.0)
        .pl(10.0)
        .pr(6.0)
        .gap(10.0)
        .center_y()
        .radius(10.0)
        .border(1.0, Color::TRANSPARENT)
        .hover_fill(t.surface)
        .hover_border(t.border)
        .motion(MORPH)
        .transition(Transition::offset(0.0, -8.0))
        .role("button")
        .label(format!("Open recording {}", entry.title))
        .focusable(true)
        .focus_ring(1.5, -1.0, t.focus_ring_color())
        .on_press(move |s: &mut AppState| {
            s.open_history_entry(open_entry.clone());
        });
    let profile = entry
        .source_name
        .as_deref()
        .and_then(|name| name.strip_prefix("Quick Record · "))
        .and_then(|name| s.profiles.iter().enumerate().find(|(_, p)| p.name == name));
    if let Some((place, p)) = profile {
        line = line.child(
            icon(profile_icon(&p.icon, &p.name), 18.0).color(profile_tint(t, &p.color, place).ink),
        );
    }
    line.child(
        text(words)
            .font(font(13.0, 420.0).lh(18.0))
            .color(t.body)
            .truncate()
            .grow(1.0),
    )
    .child(
        text(when_text(&entry.created_at))
            .font(font(12.0, 420.0).lh(16.0))
            .color(t.muted),
    )
    .child(
        icon_button(
            t,
            format!("qr-copy-{id}"),
            if copied { "Copied" } else { "Copy" },
            if copied { &icons::CHECK } else { &icons::COPY },
            if copied { t.green_text } else { t.muted },
            28.0,
        )
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.copy_text(copy_key.clone(), copy_text.clone(), tx);
        }),
    )
}

/// The circle that is filled and checked on the chosen tile.
fn check_dot(t: &Theme, on: bool) -> El {
    el().size(18.0, 18.0)
        .center()
        .radius(9.0)
        .border(
            1.0,
            if on {
                t.accent_soft
            } else {
                t.muted.alpha(0.6)
            },
        )
        .fill(if on {
            t.accent_soft
        } else {
            Color::TRANSPARENT
        })
        .motion(motion::SNAPPY)
        .child(
            icon(&icons::CHECK, 13.0)
                .color(t.bg)
                .opacity(if on { 1.0 } else { 0.0 }),
        )
}

/// What every tile shares: one choice of several, outlined when it is the chosen one.
fn tile(t: &Theme, key: String, name: String, on: bool) -> El {
    el().key(key)
        .role("radio")
        .label(name)
        .checked(on)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .radius(12.0)
        .border(
            2.0,
            if on {
                t.accent_soft
            } else {
                Color::TRANSPARENT
            },
        )
        .focus_ring(2.0, -1.0, t.focus_ring_color())
        .motion(motion::SNAPPY)
        .accepts_extensions(AUDIO_DROP_EXTS)
}

fn plain_tile(t: &Theme, on: bool) -> El {
    let tint = profile_tint(t, "blue", 0);
    tile(t, "profile-plain".into(), "Plain dictation".into(), on)
        .w_full()
        .h(66.0)
        .fill(if on {
            blend(t.surface, t.accent, 0.18)
        } else {
            t.surface
        })
        .hover_fill(if on {
            blend(t.surface, t.accent, 0.28)
        } else {
            t.hover
        })
        .on_drop_files(|s: &mut AppState, files, tx| {
            s.enqueue_dropped_media_with_profile(files, String::new(), tx);
        })
        .on_press(|s: &mut AppState| s.choose_start_profile(""))
        .child(
            row()
                .w_full()
                .h_full()
                .px(14.0)
                .gap(12.0)
                .center_y()
                .child(icon(&icons::AUDIO_LINES, 24.0).color(tint.ink))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text("Plain dictation")
                                .font(font(14.7, 600.0).lh(18.0))
                                .color(t.text),
                        )
                        .child(
                            text("Transcription only. No AI cleanup.")
                                .font(font(12.0, 420.0).lh(16.0))
                                .color(t.body)
                                .w_full()
                                .wrap(),
                        ),
                )
                .child(check_dot(t, on)),
        )
}

struct ProfileTile<'a> {
    id: &'a str,
    name: &'a str,
    summary: String,
    mark: &'static rune::Icon,
    tint: ProfileTint,
    on: bool,
    shortcut: &'a str,
}

/// A cleanup profile: click to use it for Start, right-click for more, or drop audio on it.
fn profile_tile(t: &Theme, p: ProfileTile<'_>) -> El {
    let choose = p.id.to_owned();
    let drop = p.id.to_owned();
    let menu = p.id.to_owned();
    let mut top = row()
        .w_full()
        .h(24.0)
        .gap(6.0)
        .center_y()
        .child(icon(p.mark, 24.0).color(p.tint.ink))
        .child(el().grow(1.0));
    if !p.shortcut.is_empty() {
        top = top.child(
            text(p.shortcut.to_owned())
                .font(font(11.0, 600.0).lh(14.0))
                .color(t.body)
                .truncate()
                .min_w(0.0),
        );
    }
    tile(t, format!("profile-{}", p.id), p.name.to_owned(), p.on)
        .h(124.0)
        .fill(p.tint.rest)
        .hover_fill(p.tint.hover)
        .help(format!(
            "Use {} for Start and the record shortcut. Right-click for more.",
            p.name
        ))
        .on_press(move |s: &mut AppState| s.choose_start_profile(&choose))
        .on_secondary_press(move |s: &mut AppState, at, _| {
            s.open_profile_menu(menu.clone(), [at.x, at.y]);
        })
        .on_drop_files(move |s: &mut AppState, files, tx| {
            s.enqueue_dropped_media_with_profile(files, drop.clone(), tx);
        })
        .child(
            col()
                .w_full()
                .h_full()
                .padding(14.0)
                .child(top.child(check_dot(t, p.on)))
                .child(
                    text(p.name.to_owned())
                        .mt(8.0)
                        .w_full()
                        .truncate()
                        .font(font(14.7, 600.0).lh(19.0))
                        .color(t.text),
                )
                .child(
                    text(p.summary)
                        .mt(2.0)
                        .font(font(12.0, 420.0).lh(15.0))
                        .color(t.body)
                        .wrap()
                        .max_lines(2)
                        .w_full(),
                ),
        )
}

/// The first sentence of what a profile asks for, or the starter profiles' own short line.
pub(crate) fn profile_summary(id: &str, instructions: &str) -> String {
    match id {
        "email" if instructions.starts_with("Turn the dictation into a concise") => {
            return "Writes a professional email with a subject line.".to_owned();
        }
        "support-ticket" if instructions.starts_with("Format the dictation as a clear") => {
            return "Creates a ticket with a title and steps to reproduce.".to_owned();
        }
        _ => {}
    }
    let words = instructions
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let end = words
        .match_indices(['.', '!', '?'])
        .map(|(at, _)| at)
        .find(|at| words[at + 1..].starts_with(' ') || at + 1 == words.len());
    match end {
        Some(at) if words[at..].starts_with('.') => words[..at].to_owned(),
        Some(at) => words[..=at].to_owned(),
        None => words,
    }
}

/// The icon picked for a profile, or the one its name suggests.
pub(crate) fn profile_icon(icon: &str, name: &str) -> &'static rune::Icon {
    const BY_WORD: [(&[&str], &rune::Icon); 10] = [
        (
            &[
                "email",
                "emails",
                "e-mail",
                "mail",
                "letter",
                "reply",
                "newsletter",
            ],
            &icons::MAIL,
        ),
        (
            &[
                "bug", "bugs", "ticket", "tickets", "issue", "issues", "support", "incident",
            ],
            &icons::BUG,
        ),
        (
            &[
                "code", "commit", "commits", "prompt", "prompts", "terminal", "command",
                "commands", "pr", "dev",
            ],
            &icons::TERMINAL,
        ),
        (
            &[
                "chat", "message", "messages", "slack", "team", "teams", "discord", "text",
                "texts", "sms", "dm", "comment", "comments",
            ],
            &icons::MESSAGE,
        ),
        (
            &[
                "todo",
                "todos",
                "to-do",
                "task",
                "tasks",
                "checklist",
                "action",
                "actions",
            ],
            &icons::CHECK,
        ),
        (
            &[
                "note", "notes", "bullet", "bullets", "list", "lists", "outline", "agenda",
                "minutes", "summary", "standup",
            ],
            &icons::LIST,
        ),
        (
            &[
                "doc", "docs", "document", "report", "article", "blog", "post", "spec", "proposal",
            ],
            &icons::FILE_TEXT,
        ),
        (&["journal", "diary", "story", "book"], &icons::BOOK),
        (
            &["status", "update", "updates", "progress"],
            &icons::CHART_COLUMN,
        ),
        (
            &[
                "translate",
                "translation",
                "english",
                "spanish",
                "french",
                "german",
                "japanese",
                "portuguese",
            ],
            &icons::GLOBE,
        ),
    ];
    match icon {
        "wand" => &icons::WAND_SPARKLES,
        "mail" => &icons::MAIL,
        "message" => &icons::MESSAGE,
        "send" => &icons::SEND,
        "bug" => &icons::BUG,
        "check" => &icons::CHECK,
        "list" => &icons::LIST,
        "notes" => &icons::NOTEBOOK,
        "file" => &icons::FILE_TEXT,
        "book" => &icons::BOOK,
        "pencil" => &icons::EDIT,
        "typography" => &icons::TYPE_TEXT,
        "terminal" => &icons::TERMINAL,
        "bolt" => &icons::ZAP,
        "users" => &icons::USERS,
        "world" => &icons::GLOBE,
        "chart" => &icons::CHART_COLUMN,
        "star" => &icons::STAR,
        _ => {
            let name = name.to_lowercase();
            let has = |word: &str| {
                name.split(|c: char| !c.is_alphanumeric() && c != '-')
                    .any(|part| part == word)
            };
            BY_WORD
                .iter()
                .find(|(words, _)| words.iter().any(|word| has(word)))
                .map_or(&icons::WAND_SPARKLES, |(_, mark)| *mark)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_shows_its_picked_icon_or_the_one_its_name_suggests() {
        assert_eq!(profile_icon("bug", "Email").name, "bug");
        assert_eq!(profile_icon("", "Quick email").name, "mail");
        assert_eq!(profile_icon("", "Commit message").name, "terminal");
        assert_eq!(profile_icon("", "Prose").name, "wand");
    }

    #[test]
    fn a_profile_is_summed_up_by_its_first_sentence() {
        assert_eq!(
            profile_summary("custom", "Draft a short reply. Include details."),
            "Draft a short reply"
        );
        assert_eq!(
            profile_summary("custom", "Version 1.5 notes"),
            "Version 1.5 notes"
        );
    }

    #[test]
    fn format_media_meta_renders_duration_rate_channels_and_size() {
        let meta = format_media_meta(Some(102.4), Some(48_000), Some(2), 3_565_158);
        assert_eq!(meta, "1:42 · 48 kHz · Stereo · 3.4 MB");

        let mono = format_media_meta(Some(14.0), Some(44_100), Some(1), 512 * 1024);
        assert_eq!(mono, "14s · 44.1 kHz · Mono · 512 KB");
    }

    #[test]
    fn format_remote_hardware_matches_python_and_ts_rules() {
        // Vulkan reports Compute without NVIDIA GPU rows
        let (gpu, mem, comp) =
            format_remote_hardware("vulkan", "", "NVIDIA GeForce RTX 4090", 24576);
        assert_eq!(gpu, None);
        assert_eq!(mem, None);
        assert_eq!(comp.as_deref(), Some("VULKAN"));

        // CUDA reports GPU, formatted GB memory, and FP16 precision
        let (gpu, mem, comp) =
            format_remote_hardware("cuda", "float16", "NVIDIA GeForce RTX 4090", 24576);
        assert_eq!(gpu.as_deref(), Some("NVIDIA GeForce RTX 4090"));
        assert_eq!(mem.as_deref(), Some("24 GB"));
        assert_eq!(comp.as_deref(), Some("CUDA · FP16"));

        // Fractional VRAM keeps one decimal
        let (_, mem, comp) = format_remote_hardware("cuda", "float32", "RTX A2000", 8704);
        assert_eq!(mem.as_deref(), Some("8.5 GB"));
        assert_eq!(comp.as_deref(), Some("CUDA · FP32"));
    }
}
