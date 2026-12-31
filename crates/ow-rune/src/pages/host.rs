//! Remote Engine Host Mode Dashboard (`HostDashboard.tsx` parity):
//! - Three switchable views: Signal Flow, Bento Deck, and Constellation Map (GPU canvas).
//! - Live GPU/Engine banner with Host Beacon & `RemoteLinkWire` GPU pulse.
//! - Active 6-digit pairing code + Invite link & scannable GPU QR generator.
//! - Incoming SAS pairing approval actions + Paired & Connected Clients table (Rename, Revoke, MCP grant).
//! - Host Stats (`get_host_stats`, `reset_host_stats`) with 7d/30d/All period switcher, GPU sparkline bars,
//!   service breakdown, and recent activity timeline.
//! - Host Storage & Save Folders (`get_host_folders`, `set_host_folder`, `get_host_storage`,
//!   `delete_host_storage`, `recover_host_records`).
//! - Local MCP quick toggle, Nearby LAN/Tailscale scanner, and one-click return to Normal Studio mode.

use crate::app_models::WindowMode;
use crate::icons;
use crate::pages::remote_panels::{
    host_service_chip, host_storage_and_folders_section, invite_card_body, overlay_modal,
    pending_approval_banner, remote_link_wire,
};
use crate::state::{AppState, SettingsGroup, ToastTone};
use crate::state_remote::{
    HostActivityTone, HostViewMode, PairModalTab, RenameModalState, format_bytes, format_hours,
    format_remaining_iso, format_sas_spaced, host_service_label,
};
use crate::theme::{Theme, font};
use crate::widgets::{
    badge, card, danger_button, divider, empty_state, fmt_thousands, heading, pill_button,
    section_label, short_timestamp,
};
use ow_app::controller::UiAppSettingsPatch;
use ow_app::phase8_dtos::RemoteConnectedClient;
use ow_db::host_stats::HostPeriodStats;
use rune::{
    Color, El, LineCap, ScrollSpec, Shape, TextEdit, Tx, canvas_with, col, el, icon, row, text,
};
use std::f32::consts::TAU;

#[must_use]
pub fn view(s: &AppState, t: &Theme, size: [f32; 2]) -> El {
    let rs = s.remote_status.as_ref();
    let hosting = rs.is_some_and(|r| r.host_mode_enabled);
    let port = rs.map_or(47821, |r| r.host_bind_port);
    let clients = rs.map(|r| r.connected_clients.as_slice()).unwrap_or(&[]);
    let online_clients: Vec<&RemoteConnectedClient> = clients.iter().filter(|c| c.online).collect();
    let active_view = s.rem_deep.host_view;

    let mut view_switcher = row().gap(4.0).center_y();
    for (mode, label) in HostViewMode::ALL {
        let on = active_view == mode;
        view_switcher = view_switcher.child(
            pill_button(t, format!("host-view-{label}"), label, None, on).on_press(
                move |s: &mut AppState| {
                    s.rem_deep.host_view = mode;
                },
            ),
        );
    }

    let header = row()
        .key("host-header")
        .w_full()
        .px(24.0)
        .py(14.0)
        .center_y()
        .justify_between()
        .gap(12.0)
        .child(
            row()
                .gap(10.0)
                .center_y()
                .child(icon(&icons::SERVER, 20.0).color(t.purple))
                .child(heading(t, "OpenWhisper Host Dashboard"))
                .child(badge(
                    if hosting {
                        format!("Listening :{port}")
                    } else {
                        "Host Stopped".into()
                    },
                    if hosting { t.green_text } else { t.amber_text },
                    if hosting { t.green_wash } else { t.amber_wash },
                ))
                .child(if let Some(tel) = &s.rem_deep.host_telemetry {
                    badge(
                        format!(
                            "Up {}m · {} job(s) · {} active",
                            tel.session.uptime_seconds / 60,
                            tel.session.session_transcriptions,
                            tel.session.busy_count
                        ),
                        t.muted,
                        t.field,
                    )
                } else {
                    el()
                }),
        )
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(view_switcher)
                .child(
                    pill_button(
                        t,
                        "host-refresh-all",
                        "Refresh",
                        Some(&icons::REFRESH),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        s.rem_deep.host_stats_loading = true;
                        s.rem_deep.host_storage_loading = true;
                        s.rem_deep.host_folders_loading = true;
                        if let Some(b) = s.backend.clone() {
                            b.refresh_host_dashboard_bundle();
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "host-clean-temp",
                        if s.rem_deep.host_clean_temp_busy {
                            "Cleaning…"
                        } else {
                            "Clean Temp Files"
                        },
                        Some(&icons::TRASH),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            s.rem_deep.host_clean_temp_busy = true;
                            b.clean_host_temporary_files();
                        }
                    }),
                )
                .child(
                    pill_button(t, "host-open-pair", "Pairing…", Some(&icons::WIFI), false)
                        .on_press(|s: &mut AppState| {
                            s.remote_extra.pair_modal_open = true;
                            s.rem_deep.pair_modal_tab = PairModalTab::Host;
                            if let Some(b) = s.backend.clone() {
                                b.get_remote_invite();
                                b.take_startup_invite();
                                b.get_remote_tailnet_status();
                                b.scan_remote_hosts();
                            }
                        }),
                )
                .child(
                    pill_button(
                        t,
                        "host-toggle",
                        if hosting {
                            "Stop Sharing"
                        } else {
                            "Start Sharing"
                        },
                        Some(&icons::ZAP),
                        !hosting,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if let Some(b) = s.backend.clone() {
                            b.set_remote_host_mode(!hosting);
                            s.rem_deep.push_host_event(
                                if !hosting {
                                    HostActivityTone::Success
                                } else {
                                    HostActivityTone::Muted
                                },
                                if !hosting {
                                    format!("Started sharing speech engine on port {port}")
                                } else {
                                    "Stopped sharing speech engine".into()
                                },
                            );
                        } else {
                            if let Some(r) = &mut s.remote_status {
                                r.host_mode_enabled = !hosting;
                            }
                            s.toast("Toggled Host Mode", ToastTone::Info, tx);
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "host-back-studio",
                        "Back to Studio",
                        Some(&icons::ARROW_LEFT),
                        false,
                    )
                    .on_press(|s: &mut AppState| s.window_mode = WindowMode::Normal),
                ),
        );

    let hero = hero_banner(s, t, hosting, port, clients.len(), online_clients.len());
    let stats = host_stats_card(s, t, clients.len(), online_clients.len());
    let engine = shared_engine_card(s, t);
    let pair = pair_and_invite_card(s, t, hosting);
    let paired_clients = paired_clients_card(t, clients);
    let mcp = mcp_quick_card(s, t);
    let activity = activity_card(s, t);
    let storage_folders = host_storage_and_folders_section(s, t, "dash-host");
    let nearby = nearby_hosts_card(s, t);

    let stage = match active_view {
        HostViewMode::Flow => col()
            .key("host-stage-flow")
            .w_full()
            .gap(16.0)
            .child(
                row()
                    .w_full()
                    .gap(12.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(12.0)
                            .child(section_label(t, "PAIRED COMPUTERS"))
                            .child(pair)
                            .child(paired_clients),
                    )
                    .child(
                        col()
                            .w(66.0)
                            .pt(38.0)
                            .items_center()
                            .gap(6.0)
                            .child(remote_link_wire(
                                t,
                                "host-flow-wire-l",
                                hosting && !online_clients.is_empty(),
                                hosting && online_clients.is_empty(),
                                s.rem_deep.link_activity,
                                rs.map_or(0, |r| r.link_beat),
                                s.rem_deep.link_pulse_phase,
                            ))
                            .child(text("Audio in").font(font(10.0, 520.0)).color(t.faint)),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(12.0)
                            .child(section_label(t, "THIS COMPUTER"))
                            .child(engine)
                            .child(mcp)
                            .child(activity),
                    )
                    .child(
                        col()
                            .w(66.0)
                            .pt(38.0)
                            .items_center()
                            .gap(6.0)
                            .child(remote_link_wire(
                                t,
                                "host-flow-wire-r",
                                hosting && !online_clients.is_empty(),
                                false,
                                s.rem_deep.link_activity,
                                rs.map_or(0, |r| r.link_beat),
                                (s.rem_deep.link_pulse_phase + 0.45) % 1.0,
                            ))
                            .child(text("Text out").font(font(10.0, 520.0)).color(t.faint)),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(12.0)
                            .child(section_label(t, "STATS & STORAGE"))
                            .child(stats),
                    ),
            )
            .child(storage_folders)
            .child(nearby),
        HostViewMode::Deck => col()
            .key("host-stage-deck")
            .w_full()
            .gap(16.0)
            .child(stats)
            .child(
                row()
                    .w_full()
                    .gap(16.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(14.0)
                            .child(paired_clients)
                            .child(activity)
                            .child(nearby),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(14.0)
                            .child(engine)
                            .child(pair)
                            .child(mcp),
                    ),
            )
            .child(storage_folders),
        HostViewMode::Map => col()
            .key("host-stage-map")
            .w_full()
            .gap(16.0)
            .child(
                row()
                    .w_full()
                    .gap(16.0)
                    .child(
                        col()
                            .grow(1.3)
                            .min_w(0.0)
                            .gap(14.0)
                            .child(constellation_map_card(t, hosting, clients))
                            .child(pair)
                            .child(paired_clients),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(14.0)
                            .child(engine)
                            .child(stats)
                            .child(activity)
                            .child(mcp),
                    ),
            )
            .child(storage_folders)
            .child(nearby),
    };

    let mut root = col()
        .key("host-dashboard-root")
        .w_full()
        .h_full()
        .fill(t.bg)
        .child(header)
        .child(divider(t))
        .child(
            col()
                .key("host-dashboard-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .w_full()
                        .px(24.0)
                        .py(18.0)
                        .gap(16.0)
                        .child(hero)
                        .child(stage),
                ),
        );

    // Because `shell.rs` returns `pages::host::view` directly in `WindowMode::Host`,
    // render any active remote overlay modal (Rename, Folder Editor, Recover, Pair Modal)
    // and toasts right above the Host Dashboard!
    if let Some(modal) = overlay_modal(s, t, size) {
        root = root.child(modal);
    }

    if let Some(toast) = &s.toast {
        let (dot_color, border_color) = match toast.tone {
            ToastTone::Success => (t.green, t.green.alpha(0.5)),
            ToastTone::Warning => (t.amber, t.amber.alpha(0.5)),
            ToastTone::Danger => (t.red, t.red.alpha(0.6)),
            ToastTone::Info => (t.accent, t.border_strong),
        };
        root = root.child(
            row()
                .key("host-toast-wrap")
                .pin(Some(0.0), Some(62.0), Some(0.0), None)
                .justify_center()
                .child(
                    row()
                        .key("host-toast")
                        .role("status")
                        .px(16.0)
                        .h(38.0)
                        .gap(9.0)
                        .center()
                        .radius(19.0)
                        .fill(t.surface)
                        .border(1.0, border_color)
                        .shadow(8.0, 24.0, t.shadow)
                        .child(el().size(8.0, 8.0).radius(4.0).fill(dot_color))
                        .child(
                            text(toast.message.clone())
                                .font(font(13.0, 500.0))
                                .color(t.text),
                        ),
                ),
        );
    }

    root
}

// ---------------------------------------------------------------------------
// Hero Banner + Live GPU Host Beacon
// ---------------------------------------------------------------------------

fn host_beacon_canvas(t: &Theme, active: bool) -> El {
    let ring_col = if active {
        t.green.alpha(0.28)
    } else {
        t.border_strong.alpha(0.25)
    };
    let stroke_col = if active { t.green } else { t.border_strong };
    let fill_col = t.surface;
    let led_top = if active { t.green } else { t.muted };
    let led_bot = if active { t.accent } else { t.muted };
    let bar_col = t.muted;

    canvas_with(move |_, _| {
        let mut sh = Shape::new();
        let cx = 28.0_f32;
        let cy = 28.0_f32;
        if active {
            let outer: Vec<[f32; 2]> = (0..=36)
                .map(|i| {
                    let a = (i as f32 / 36.0) * TAU;
                    [cx + 25.0 * a.cos(), cy + 25.0 * a.sin()]
                })
                .collect();
            let inner: Vec<[f32; 2]> = (0..=36)
                .map(|i| {
                    let a = (i as f32 / 36.0) * TAU;
                    [cx + 19.5 * a.cos(), cy + 19.5 * a.sin()]
                })
                .collect();
            sh = sh
                .stroke(outer, 1.4, ring_col)
                .stroke(inner, 1.6, stroke_col.alpha(0.45));
        }
        // Two stacked server blades
        for (ry, led) in [(16.0_f32, led_top), (30.0_f32, led_bot)] {
            sh = sh
                .rounded_rect([13.0, ry, 30.0, 10.0], 3.0, fill_col)
                .stroke(
                    vec![
                        [13.0, ry],
                        [43.0, ry],
                        [43.0, ry + 10.0],
                        [13.0, ry + 10.0],
                        [13.0, ry],
                    ],
                    1.4,
                    stroke_col,
                )
                .rounded_rect([17.0, ry + 3.0, 4.0, 4.0], 2.0, led)
                .line(
                    [25.0, ry + 5.0],
                    [37.0, ry + 5.0],
                    1.5,
                    LineCap::Round,
                    bar_col,
                );
        }
        sh.view_box(56.0, 56.0)
    })
    .key("host-beacon-canvas")
    .size(56.0, 56.0)
    .a11y_hidden()
}

fn hero_banner(
    s: &AppState,
    t: &Theme,
    hosting: bool,
    port: u16,
    total_clients: usize,
    online_clients: usize,
) -> El {
    let rs = s.remote_status.as_ref();
    let model_name = s
        .runtime_status
        .loaded_model_name
        .clone()
        .unwrap_or_else(|| s.settings.selected_model_id.clone());
    let fp = rs.and_then(|r| r.host_fingerprint.clone());
    let host_url = s
        .server_statuses
        .as_ref()
        .map(|st| st.remote_host.url.replace("tls://", ""))
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| format!("Port {port}"));
    let tailnet = s.rem_deep.tailnet.as_ref();
    let on_ts = tailnet.is_some_and(|tn| tn.state == "running" && tn.address.is_some());

    let mut chips = row()
        .gap(8.0)
        .center_y()
        .child(badge(host_url, t.accent_soft, t.tint));
    if let Some(f) = fp.clone() {
        chips = chips.child(badge(format!("TLS {f}"), t.muted, t.field));
    }
    if on_ts && let Some(tn) = tailnet {
        chips = chips.child(badge(
            format!(
                "Tailscale {}",
                tn.address.as_deref().unwrap_or(tn.name.as_str())
            ),
            t.green_text,
            t.green_wash,
        ));
    }

    card(t)
        .key("host-hero-card")
        .fill(if hosting {
            t.green_wash.mix(t.surface, 0.72)
        } else {
            t.surface
        })
        .border(
            1.0,
            if hosting {
                t.green.alpha(0.45)
            } else {
                t.border
            },
        )
        .gap(12.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(14.0)
                .child(
                    row()
                        .gap(14.0)
                        .center_y()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(host_beacon_canvas(t, hosting))
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(4.0)
                                .child(
                                    text(if hosting {
                                        format!("Sharing {model_name}")
                                    } else {
                                        "Not sharing this computer yet".into()
                                    })
                                    .font(font(17.5, 680.0))
                                    .color(t.text),
                                )
                                .child(
                                    text(if hosting {
                                        format!(
                                            "{online_clients} of {total_clients} paired computer{} connected · {} · VRAM {} MB",
                                            if total_clients == 1 { "" } else { "s" },
                                            s.runtime_status.device_active,
                                            s.runtime_status.vram_mb.unwrap_or(0)
                                        )
                                    } else {
                                        "Turn on Host sharing so your other computers can stream audio here for GPU transcription & AI cleanup.".into()
                                    })
                                    .font(font(12.5, 440.0))
                                    .color(t.muted)
                                    .wrap()
                                    .w_full(),
                                )
                                .child(chips),
                        ),
                )
                .child(
                    col()
                        .w(180.0)
                        .gap(4.0)
                        .items_center()
                        .child(
                            text(if hosting {
                                if online_clients > 0 {
                                    "Link live"
                                } else {
                                    "Listening for peers"
                                }
                            } else {
                                "Host offline"
                            })
                            .font(font(11.0, 560.0))
                            .color(if hosting { t.green_text } else { t.muted }),
                        )
                        .child(remote_link_wire(
                            t,
                            "host-hero-wire",
                            hosting && online_clients > 0,
                            hosting && online_clients == 0,
                            s.rem_deep.link_activity,
                            rs.map_or(0, |r| r.link_beat),
                            s.rem_deep.link_pulse_phase,
                        )),
                ),
        )
}

// ---------------------------------------------------------------------------
// Shared Engine Card (with model quick switcher)
// ---------------------------------------------------------------------------

fn shared_engine_card(s: &AppState, t: &Theme) -> El {
    let rs = s.remote_status.as_ref();
    let fp = rs
        .and_then(|r| r.host_fingerprint.clone())
        .unwrap_or_else(|| "Not initialized".into());

    let mut model_pills = row()
        .key("host-serve-models")
        .w_full()
        .gap(6.0)
        .scroll(ScrollSpec::default());
    for m in s.models.iter().filter(|m| m.installed) {
        let active = s.settings.selected_model_id == m.id;
        let mid = m.id.clone();
        let mname = m.name.clone();
        model_pills = model_pills.child(
            pill_button(
                t,
                format!("host-mdl-{}", m.id),
                m.name.clone(),
                None,
                active,
            )
            .on_press(move |s: &mut AppState| {
                if active {
                    return;
                }
                s.dispatch_patch_settings(UiAppSettingsPatch {
                    selected_model_id: Some(mid.clone()),
                    ..Default::default()
                });
                s.rem_deep.push_host_event(
                    HostActivityTone::Warning,
                    format!("Switched served engine to {mname}"),
                );
            }),
        );
    }

    card(t)
        .key("host-engine-card")
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(section_label(t, "SHARED SPEECH ENGINE"))
                .child(badge(
                    if s.runtime_status.ready {
                        "Ready"
                    } else {
                        "Loading"
                    },
                    if s.runtime_status.ready {
                        t.green_text
                    } else {
                        t.amber_text
                    },
                    if s.runtime_status.ready {
                        t.green_wash
                    } else {
                        t.amber_wash
                    },
                )),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(
                    text(
                        s.runtime_status
                            .loaded_model_name
                            .clone()
                            .unwrap_or_else(|| s.settings.selected_model_id.clone()),
                    )
                    .font(font(15.5, 650.0))
                    .color(t.text)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(badge(
                    s.runtime_status.device_active.clone(),
                    t.green_text,
                    t.green_wash,
                )),
        )
        .child(
            text(format!(
                "Runtime: {} · VRAM: {} MB · {}",
                s.runtime_status.runtime_name,
                s.runtime_status.vram_mb.unwrap_or(0),
                if s.settings.streaming_enabled {
                    "Live preview"
                } else {
                    "Batch only"
                }
            ))
            .font(font(12.0, 430.0))
            .color(t.muted)
            .wrap()
            .w_full(),
        )
        .child(
            col()
                .gap(5.0)
                .child(
                    text("Serve installed model")
                        .font(font(11.5, 560.0))
                        .color(t.muted),
                )
                .child(model_pills),
        )
        .child(
            text(format!("TLS Fingerprint: {fp}"))
                .font(font(11.0, 480.0))
                .color(t.faint)
                .selectable(true),
        )
}

// ---------------------------------------------------------------------------
// Pair Code + Invite Link / QR Card
// ---------------------------------------------------------------------------

fn pair_and_invite_card(s: &AppState, t: &Theme, hosting: bool) -> El {
    let rs = s.remote_status.as_ref();
    let active_code = rs.and_then(|r| r.active_pairing_code.clone());
    let pair_exp = rs.and_then(|r| r.active_pairing_code_expires_at.clone());
    let approval = s
        .rem_deep
        .live_pending_approval
        .as_ref()
        .or_else(|| rs.and_then(|r| r.pending_approval.as_ref()));

    let mut c = card(t).key("host-pair-card").gap(10.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "PAIR NEW CLIENT"))
            .child(if let Some(exp) = &pair_exp {
                badge(format_remaining_iso(Some(exp)), t.amber_text, t.amber_wash)
            } else {
                el()
            }),
    );

    if let Some(req) = approval {
        c = c.child(pending_approval_banner(
            t,
            "host-dash",
            req,
            s.rem_deep.host_busy,
        ));
    }

    let code_display = active_code
        .as_deref()
        .map(format_sas_spaced)
        .unwrap_or_else(|| "— — —".into());
    let copy_val = active_code.clone().unwrap_or_default();

    let mut code_btns = row().gap(6.0);
    if active_code.is_some() {
        code_btns = code_btns
            .child(
                pill_button(t, "host-copy-code", "Copy", Some(&icons::COPY), false).on_press(
                    move |s: &mut AppState, tx: &mut Tx| {
                        s.copy_text("host-code", copy_val.clone(), tx);
                    },
                ),
            )
            .child(
                pill_button(t, "host-cancel-code", "Close", Some(&icons::X), false).on_press(
                    |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.cancel_remote_pair_code();
                        } else if let Some(r) = &mut s.remote_status {
                            r.active_pairing_code = None;
                        }
                    },
                ),
            );
    }
    code_btns = code_btns.child(
        pill_button(t, "host-new-code", "New Code", Some(&icons::KEY), hosting).on_press(
            move |s: &mut AppState, tx: &mut Tx| {
                if !hosting {
                    s.toast("Start Host sharing first", ToastTone::Warning, tx);
                    return;
                }
                if let Some(b) = s.backend.clone() {
                    b.generate_remote_pair_code();
                    s.rem_deep.push_host_event(
                        HostActivityTone::Purple,
                        "Generated 6-digit pairing code",
                    );
                } else {
                    if let Some(r) = &mut s.remote_status {
                        r.active_pairing_code = Some("719304".into());
                    }
                    s.toast("Generated new pairing code", ToastTone::Success, tx);
                }
            },
        ),
    );

    c.child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(
                text(code_display)
                    .font(font(26.0, 750.0))
                    .color(t.accent_soft)
                    .selectable(true),
            )
            .child(code_btns),
    )
    .child(invite_card_body(s, t, "host-dash", hosting))
}

// ---------------------------------------------------------------------------
// Paired Clients Card (with Rename, MCP Grant & Revoke)
// ---------------------------------------------------------------------------

fn paired_clients_card(t: &Theme, clients: &[RemoteConnectedClient]) -> El {
    let mut c = card(t).key("host-clients-card").gap(10.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "PAIRED CLIENTS"))
            .child(badge(
                format!(
                    "{} online / {}",
                    clients.iter().filter(|cl| cl.online).count(),
                    clients.len()
                ),
                t.muted,
                t.field,
            )),
    );

    if clients.is_empty() {
        c = c.child(empty_state(
            t,
            &icons::WIFI,
            "No paired clients connected",
            "Generate a pairing code or invite link above to pair another OpenWhisper computer.",
        ));
    } else {
        for cl in clients {
            let cid_ren = cl.id.clone();
            let cname_ren = cl.name.clone();
            let cid_mcp = cl.id.clone();
            let cid_rev = cl.id.clone();
            let cname_rev = cl.name.clone();
            c = c.child(
                row()
                    .key(format!("host-cl-{}", cl.id))
                    .w_full()
                    .padding(10.0)
                    .center_y()
                    .justify_between()
                    .gap(8.0)
                    .radius(9.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                row()
                                    .gap(6.0)
                                    .center_y()
                                    .child(el().size(7.0, 7.0).radius(4.0).fill(if cl.online {
                                        t.green
                                    } else {
                                        t.border_strong
                                    }))
                                    .child(
                                        text(cl.name.clone())
                                            .font(font(13.0, 620.0))
                                            .color(t.text)
                                            .truncate(),
                                    )
                                    .child(badge(
                                        if cl.online { "Connected" } else { "Offline" },
                                        if cl.online { t.green_text } else { t.muted },
                                        if cl.online { t.green_wash } else { t.surface },
                                    )),
                            )
                            .child(
                                text(format!("{} · {}", cl.address, cl.connected_since))
                                    .font(font(11.5, 420.0))
                                    .color(t.faint)
                                    .truncate(),
                            ),
                    )
                    .child(
                        row()
                            .gap(4.0)
                            .child(
                                pill_button(
                                    t,
                                    format!("host-cl-mcp-{}", cl.id),
                                    "MCP 15m",
                                    Some(&icons::KEY),
                                    false,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        s.rem_deep.mcp_grant_modal_peer = Some(cid_mcp.clone());
                                    },
                                ),
                            )
                            .child(
                                pill_button(
                                    t,
                                    format!("host-cl-ren-{}", cl.id),
                                    "Rename",
                                    Some(&icons::EDIT),
                                    false,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        s.rem_deep.rename_input = TextEdit::new(&cname_ren);
                                        s.rem_deep.rename_modal = Some(RenameModalState {
                                            client_id: Some(cid_ren.clone()),
                                            original_name: cname_ren.clone(),
                                            busy: false,
                                            error: None,
                                        });
                                    },
                                ),
                            )
                            .child(
                                danger_button(
                                    t,
                                    format!("host-cl-rev-{}", cl.id),
                                    "Revoke",
                                    Some(&icons::TRASH),
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        if let Some(b) = s.backend.clone() {
                                            b.revoke_remote_client(
                                                cid_rev.clone(),
                                                cname_rev.clone(),
                                            );
                                        }
                                    },
                                ),
                            ),
                    ),
            );
        }
    }

    c.child(
        row().gap(8.0).child(
            pill_button(
                t,
                "host-open-remote-settings",
                "Open Remote Settings",
                Some(&icons::SLIDERS_HORIZONTAL),
                false,
            )
            .on_press(|s: &mut AppState| {
                s.window_mode = WindowMode::Normal;
                s.settings_open = true;
                s.settings_group = SettingsGroup::Remote;
            }),
        ),
    )
}

// ---------------------------------------------------------------------------
// Host Stats Card (`get_host_stats`, `reset_host_stats`, GPU MiniBars sparkline)
// ---------------------------------------------------------------------------

fn mini_bars_canvas(t: &Theme, key: &str, values: Vec<u64>) -> El {
    let accent = t.accent_soft;
    let dim = t.border_strong;
    canvas_with(move |[cw, ch], _| {
        let mut sh = Shape::new();
        if values.is_empty() {
            return sh;
        }
        let max_v = values.iter().copied().max().unwrap_or(1).max(1) as f32;
        let n = values.len() as f32;
        let gap = 2.0_f32;
        let bw = ((cw - gap * (n - 1.0)) / n).max(2.0);
        for (i, &v) in values.iter().enumerate() {
            let frac = (v as f32 / max_v).max(0.14);
            let bh = (ch * frac).max(3.0);
            let bx = i as f32 * (bw + gap);
            let by = ch - bh;
            sh = sh.rounded_rect([bx, by, bw, bh], 1.5, if v > 0 { accent } else { dim });
        }
        sh
    })
    .key(key.to_string())
    .size(56.0, 22.0)
    .a11y_hidden()
}

fn host_stats_card(s: &AppState, t: &Theme, total_clients: usize, online_clients: usize) -> El {
    let period_key = s.rem_deep.host_stats_period.as_str();
    let period: Option<&HostPeriodStats> = s.rem_deep.host_stats.as_ref().and_then(|st| {
        st.summary
            .periods
            .iter()
            .find(|p| p.key == period_key)
            .or_else(|| st.summary.periods.first())
    });
    let speed = period
        .filter(|p| p.decode_host_seconds > 0.0)
        .map(|p| p.decode_audio_seconds / p.decode_host_seconds)
        .unwrap_or(0.0);
    let trend: Vec<u64> = period
        .and_then(|p| p.services.iter().find(|sv| sv.key == "transcribe"))
        .map(|sv| sv.trend.clone())
        .unwrap_or_default();

    let mut period_pills = row().gap(4.0);
    for (pk, lbl) in [("week", "7d"), ("month", "30d"), ("all", "All")] {
        let on = period_key == pk;
        period_pills = period_pills.child(
            pill_button(t, format!("hs-per-{pk}"), lbl, None, on).on_press(
                move |s: &mut AppState| {
                    s.rem_deep.host_stats_period = pk.into();
                },
            ),
        );
    }

    let mut c = card(t).key("host-stats-card").gap(12.0).child(
        col()
            .w_full()
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .center_y()
                    .justify_between()
                    .gap(8.0)
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(icon(&icons::CHART_COLUMN, 15.0).color(t.accent_soft))
                            .child(section_label(t, "HOST STATS")),
                    )
                    .child(period_pills),
            )
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .center_y()
                    .gap(6.0)
                    .child(
                        pill_button(
                            t,
                            "hs-refresh",
                            if s.rem_deep.host_stats_loading {
                                "…"
                            } else {
                                "Refresh"
                            },
                            Some(&icons::REFRESH),
                            false,
                        )
                        .on_press(|s: &mut AppState| {
                            s.rem_deep.host_stats_loading = true;
                            if let Some(b) = s.backend.clone() {
                                b.get_host_stats();
                            }
                        }),
                    )
                    .child(
                        danger_button(t, "hs-reset", "Reset", Some(&icons::TRASH)).on_press(
                            |s: &mut AppState| {
                                s.rem_deep.reset_host_stats_confirm =
                                    !s.rem_deep.reset_host_stats_confirm;
                            },
                        ),
                    ),
            ),
    );

    if s.rem_deep.reset_host_stats_confirm {
        c = c.child(
            row()
                .key("hs-reset-confirm")
                .w_full()
                .padding(10.0)
                .radius(9.0)
                .fill(t.red_wash)
                .border(1.0, t.red.alpha(0.5))
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(
                    text("Reset all host work statistics? Saved recordings are not affected.")
                        .font(font(12.0, 520.0))
                        .color(t.red_text)
                        .wrap()
                        .grow(1.0),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(
                            pill_button(t, "hs-rst-cancel", "Cancel", None, false).on_press(
                                |s: &mut AppState| s.rem_deep.reset_host_stats_confirm = false,
                            ),
                        )
                        .child(
                            danger_button(t, "hs-rst-go", "Confirm Reset", Some(&icons::TRASH))
                                .on_press(|s: &mut AppState| {
                                    if let Some(b) = s.backend.clone() {
                                        b.reset_host_stats();
                                    }
                                }),
                        ),
                ),
        );
    }

    // 4-tile summary strip (2x2 grid so it works nicely in both Flow column and Bento Deck)
    let tile = |label: &'static str, val: String, sub: String, spark: Option<El>| {
        let mut val_row = row()
            .w_full()
            .center_y()
            .justify_between()
            .child(text(val).font(font(20.0, 720.0)).color(t.text));
        if let Some(sp) = spark {
            val_row = val_row.child(sp);
        }
        col()
            .grow(1.0)
            .min_w(0.0)
            .padding(10.0)
            .radius(10.0)
            .fill(t.field)
            .border(1.0, t.border)
            .gap(3.0)
            .child(text(label).font(font(11.0, 560.0)).color(t.muted))
            .child(val_row)
            .child(
                text(sub)
                    .font(font(11.0, 420.0))
                    .color(t.faint)
                    .wrap()
                    .w_full(),
            )
    };

    c = c
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(tile(
                    "Connected",
                    format!("{online_clients}"),
                    format!("of {total_clients} paired"),
                    None,
                ))
                .child(tile(
                    "Transcriptions",
                    fmt_thousands(period.map_or(0, |p| p.transcriptions) as i64),
                    format!(
                        "{} AI jobs",
                        fmt_thousands(period.map_or(0, |p| p.ai_requests) as i64)
                    ),
                    (!trend.is_empty()).then(|| mini_bars_canvas(t, "hs-spark-bars", trend)),
                )),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(tile(
                    "Audio Decoded",
                    format_hours(period.map_or(0.0, |p| p.decode_audio_seconds)),
                    format!(
                        "{} words served",
                        fmt_thousands(period.map_or(0, |p| p.words) as i64)
                    ),
                    None,
                ))
                .child(tile(
                    "Speed",
                    if speed > 0.0 {
                        if speed < 10.0 {
                            format!("{speed:.1}×")
                        } else {
                            format!("{speed:.0}×")
                        }
                    } else {
                        "—".into()
                    },
                    if speed > 0.0 {
                        "faster than real time".into()
                    } else {
                        "known after first audio".into()
                    },
                    None,
                )),
        );

    if let Some(p) = period
        && !p.service_shares.is_empty()
    {
        let mut svcs = row().w_full().gap(6.0).scroll(ScrollSpec::default());
        for (k, cnt) in &p.service_shares {
            if *cnt > 0 {
                svcs = svcs.child(host_service_chip(t, k, *cnt));
            }
        }
        c = c.child(svcs);
    }

    if let Some(p) = period
        && !p.top_clients.is_empty()
    {
        let mut top_box = col().w_full().gap(4.0).child(
            text("Top Paired Clients")
                .font(font(11.5, 580.0))
                .color(t.muted),
        );
        for (idx, cl) in p.top_clients.iter().take(4).enumerate() {
            top_box = top_box.child(
                row()
                    .key(format!("hs-top-{idx}-{}", cl.name))
                    .w_full()
                    .justify_between()
                    .child(text(cl.name.clone()).font(font(12.0, 560.0)).color(t.body))
                    .child(
                        text(format!(
                            "{} req · {} words",
                            fmt_thousands(cl.requests as i64),
                            fmt_thousands(cl.words as i64)
                        ))
                        .font(font(11.5, 440.0))
                        .color(t.muted),
                    ),
            );
        }
        c = c.child(divider(t)).child(top_box);
    }

    // Stored bytes quick pill
    let stored_bytes: u64 = s
        .rem_deep
        .host_storage
        .as_ref()
        .map(|items| items.iter().map(|i| i.bytes).sum())
        .or_else(|| {
            s.rem_deep
                .host_folders
                .as_ref()
                .map(|f| f.computers.iter().map(|c| c.bytes).sum())
        })
        .unwrap_or(0);
    c.child(
        row()
            .w_full()
            .justify_between()
            .center_y()
            .child(
                text("Records stored on this host")
                    .font(font(11.5, 500.0))
                    .color(t.muted),
            )
            .child(badge(format_bytes(stored_bytes), t.accent_soft, t.tint)),
    )
}

// ---------------------------------------------------------------------------
// Constellation Radial Network Map (GPU Canvas)
// ---------------------------------------------------------------------------

fn constellation_map_card(t: &Theme, hosting: bool, clients: &[RemoteConnectedClient]) -> El {
    let mut map_clients: Vec<RemoteConnectedClient> = clients.to_vec();
    map_clients.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    map_clients.truncate(6);
    let has_tailnet = map_clients.iter().any(|c| c.address == "tailscale");

    let border_col = t.border_strong;
    let green = t.green;
    let accent = t.accent_soft;
    let surface = t.surface;
    let field = t.field;
    let nodes: Vec<(bool, bool)> = map_clients
        .iter()
        .map(|c| (c.online, c.address == "tailscale"))
        .collect();

    let map_canvas = canvas_with(move |_, _| {
        let mut sh = Shape::new();
        let cx = 230.0_f32;
        let cy = 170.0_f32;
        let local_r = if has_tailnet { 88.0_f32 } else { 118.0_f32 };
        let ts_r = 142.0_f32;

        let ring = |r: f32| -> Vec<[f32; 2]> {
            (0..=48)
                .map(|i| {
                    let a = (i as f32 / 48.0) * TAU;
                    [cx + r * a.cos(), cy + r * a.sin()]
                })
                .collect()
        };

        if has_tailnet {
            sh = sh.stroke(ring(ts_r), 1.0, accent.alpha(0.35));
        }
        sh = sh.stroke(ring(local_r), 1.2, border_col.alpha(0.65));

        let n = nodes.len();
        for (idx, &(online, via_ts)) in nodes.iter().enumerate() {
            let extra = if n == 4 {
                std::f32::consts::FRAC_PI_4
            } else {
                0.0
            };
            let angle = (idx as f32 / n.max(1) as f32) * TAU + extra;
            let r = if via_ts { ts_r } else { local_r };
            let nx = cx + angle.cos() * r;
            let ny = cy + angle.sin() * r;
            let line_col = if online && hosting {
                green
            } else {
                border_col.alpha(0.6)
            };
            sh = sh
                .line(
                    [cx, cy],
                    [nx, ny],
                    if online { 2.0 } else { 1.1 },
                    LineCap::Round,
                    line_col,
                )
                .rounded_rect([nx - 14.0, ny - 14.0, 28.0, 28.0], 14.0, surface)
                .stroke(
                    (0..=24)
                        .map(|i| {
                            let a = (i as f32 / 24.0) * TAU;
                            [nx + 14.0 * a.cos(), ny + 14.0 * a.sin()]
                        })
                        .collect::<Vec<[f32; 2]>>(),
                    1.6,
                    if online { green } else { border_col },
                )
                .rounded_rect(
                    [nx - 4.0, ny - 4.0, 8.0, 8.0],
                    4.0,
                    if online { green } else { border_col },
                );
        }

        // Center host hub
        let hub_col = if hosting { green } else { border_col };
        sh = sh
            .rounded_rect([cx - 28.0, cy - 28.0, 56.0, 56.0], 28.0, field)
            .stroke(ring(28.0), 2.2, hub_col)
            .rounded_rect([cx - 10.0, cy - 8.0, 20.0, 6.0], 2.0, hub_col)
            .rounded_rect([cx - 10.0, cy + 2.0, 20.0, 6.0], 2.0, accent);

        sh.view_box(460.0, 340.0)
    })
    .key("host-constellation-canvas")
    .w_full()
    .h(300.0)
    .a11y_hidden();

    let mut legend = row().w_full().gap(8.0).scroll(ScrollSpec::default());
    for cl in &map_clients {
        legend = legend.child(
            badge(
                format!(
                    "{} · {}",
                    cl.name,
                    if cl.online { "Online" } else { "Offline" }
                ),
                if cl.online { t.green_text } else { t.muted },
                if cl.online { t.green_wash } else { t.field },
            )
            .key(format!("const-leg-{}", cl.id)),
        );
    }

    card(t)
        .key("host-constellation-card")
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(section_label(t, "NETWORK CONSTELLATION"))
                .child(badge(
                    if has_tailnet {
                        "LAN + Tailscale"
                    } else {
                        "Local Network"
                    },
                    t.accent_soft,
                    t.tint,
                )),
        )
        .child(map_canvas)
        .child(legend)
}

// ---------------------------------------------------------------------------
// Local MCP Quick Card & Recent Activity Timeline
// ---------------------------------------------------------------------------

fn mcp_quick_card(s: &AppState, t: &Theme) -> El {
    let mcp_running = s
        .server_statuses
        .as_ref()
        .is_some_and(|st| st.mcp_server.running);
    let mcp_url = s
        .server_statuses
        .as_ref()
        .filter(|st| st.mcp_server.running)
        .map(|st| format!("{}/mcp", st.mcp_server.url))
        .unwrap_or_default();

    let mut c = card(t).key("host-mcp-card").gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(el().size(8.0, 8.0).radius(4.0).fill(if mcp_running {
                        t.green
                    } else {
                        t.border_strong
                    }))
                    .child(section_label(t, "LOCAL MCP SERVER"))
                    .child(badge(
                        if mcp_running { "Running" } else { "Off" },
                        if mcp_running { t.green_text } else { t.muted },
                        if mcp_running { t.green_wash } else { t.field },
                    )),
            )
            .child(
                pill_button(
                    t,
                    "host-mcp-toggle",
                    if mcp_running { "Turn off" } else { "Turn on" },
                    Some(&icons::TERMINAL),
                    !mcp_running,
                )
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.set_server_enabled("mcp_server".into(), !mcp_running);
                        s.rem_deep.push_host_event(
                            if !mcp_running {
                                HostActivityTone::Success
                            } else {
                                HostActivityTone::Muted
                            },
                            if !mcp_running {
                                "Started local MCP server"
                            } else {
                                "Stopped local MCP server"
                            },
                        );
                    }
                }),
            ),
    );
    if mcp_running && !mcp_url.is_empty() {
        c = c.child(
            text(mcp_url)
                .font(font(11.5, 480.0))
                .color(t.accent_soft)
                .selectable(true),
        );
    }
    c
}

fn activity_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t)
        .key("host-activity-card")
        .gap(8.0)
        .child(section_label(t, "RECENT ACTIVITY"));

    let mut rows: Vec<(String, String, Color, String)> = Vec::new();
    for ev in s.rem_deep.host_events.iter().take(6) {
        let dot = match ev.tone {
            HostActivityTone::Success => t.green,
            HostActivityTone::Danger => t.red,
            HostActivityTone::Accent => t.accent,
            HostActivityTone::Purple => t.purple,
            HostActivityTone::Warning => t.amber,
            HostActivityTone::Muted => t.muted,
        };
        rows.push((ev.id.clone(), ev.at_label.clone(), dot, ev.text.clone()));
    }
    if let Some(st) = &s.rem_deep.host_stats {
        for (idx, work) in st.recent.iter().take(8).enumerate() {
            let dot = if work.success { t.accent } else { t.red };
            let detail = if work.success {
                if work.audio_seconds > 0.0 {
                    format!(
                        "{} for {} · {} s audio in {:.1} s",
                        host_service_label(&work.kind),
                        work.client,
                        work.audio_seconds.round() as i64,
                        work.host_seconds
                    )
                } else {
                    format!("{} for {}", host_service_label(&work.kind), work.client)
                }
            } else {
                format!(
                    "{} for {} failed",
                    host_service_label(&work.kind),
                    work.client
                )
            };
            rows.push((
                format!("work-{idx}-{}", work.at),
                short_timestamp(&work.at),
                dot,
                detail,
            ));
        }
    }

    if rows.is_empty() {
        c = c.child(
            text("No host activity yet. Incoming requests and pairing events appear here.")
                .font(font(12.0, 420.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        );
    } else {
        for (id, when, dot, label) in rows.into_iter().take(8) {
            c = c.child(
                row()
                    .key(format!("host-act-{id}"))
                    .w_full()
                    .py(3.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(when)
                            .font(font(11.0, 480.0))
                            .color(t.faint)
                            .w(74.0)
                            .truncate(),
                    )
                    .child(el().size(7.0, 7.0).radius(4.0).fill(dot))
                    .child(
                        text(label)
                            .font(font(12.0, 460.0))
                            .color(t.body)
                            .truncate()
                            .grow(1.0),
                    ),
            );
        }
    }
    c
}

// ---------------------------------------------------------------------------
// Nearby LAN & Tailscale Hosts Scanner Card
// ---------------------------------------------------------------------------

fn nearby_hosts_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t).key("host-nearby-card").gap(10.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "NEARBY LAN & TAILSCALE HOSTS"))
            .child(
                row()
                    .gap(6.0)
                    .child(
                        pill_button(t, "host-scan-sweep", "Sweep Subnet", None, false).on_press(
                            |s: &mut AppState| {
                                s.remote_extra.scanning_hosts = true;
                                if let Some(b) = s.backend.clone() {
                                    b.scan_remote_hosts_sweep(true);
                                } else {
                                    s.remote_extra.scanning_hosts = false;
                                }
                            },
                        ),
                    )
                    .child(
                        pill_button(
                            t,
                            "host-scan-nearby",
                            if s.remote_extra.scanning_hosts {
                                "Scanning…"
                            } else {
                                "Scan Network"
                            },
                            Some(&icons::SEARCH),
                            false,
                        )
                        .on_press(|s: &mut AppState| {
                            s.remote_extra.scanning_hosts = true;
                            if let Some(b) = s.backend.clone() {
                                b.scan_remote_hosts_sweep(false);
                            } else {
                                s.remote_extra.scanning_hosts = false;
                            }
                        }),
                    ),
            ),
    );
    if s.remote_extra.nearby_hosts.is_empty() {
        c = c.child(
            text("Click Scan Network to discover OpenWhisper Remote Engine hosts on your LAN or Tailscale tailnet.")
                .font(font(12.0, 420.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        );
    } else {
        for h in &s.remote_extra.nearby_hosts {
            let h_addr = h.address.clone();
            c = c.child(
                row()
                    .key(format!("nearby-{}", h.id))
                    .w_full()
                    .padding(10.0)
                    .center_y()
                    .justify_between()
                    .radius(9.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        col()
                            .gap(2.0)
                            .child(
                                row()
                                    .gap(6.0)
                                    .center_y()
                                    .child(
                                        text(h.name.clone()).font(font(13.0, 600.0)).color(t.text),
                                    )
                                    .child(badge(
                                        format!(
                                            "{} · {}ms",
                                            if h.via_tailscale { "Tailscale" } else { "LAN" },
                                            h.latency_ms
                                        ),
                                        t.accent_soft,
                                        t.tint,
                                    )),
                            )
                            .child(
                                text(format!("{} · {}", h.address, h.engine_label))
                                    .font(font(11.5, 420.0))
                                    .color(t.muted),
                            ),
                    )
                    .child(
                        pill_button(
                            t,
                            format!("nearby-pair-{}", h.id),
                            "Pair…",
                            Some(&icons::PLUG),
                            false,
                        )
                        .on_press(move |s: &mut AppState| {
                            s.remote_pair_host_input = TextEdit::new(&h_addr);
                            s.remote_extra.pair_modal_open = true;
                            s.rem_deep.pair_modal_tab = PairModalTab::Client;
                        }),
                    ),
            );
        }
    }
    c
}
