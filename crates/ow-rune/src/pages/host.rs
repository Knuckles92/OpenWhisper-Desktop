//! Remote Engine Host Mode Dashboard (`HostDashboard.tsx` parity): GPU & loaded speech
//! engine telemetry, pairing code generator, connected clients table, session grants, and
//! nearby OpenWhisper host scanner.

use crate::app_models::WindowMode;
use crate::icons;
use crate::state::{AppState, ToastTone};
use crate::theme::{Theme, font};
use crate::widgets::{badge, card, divider, empty_state, heading, pill_button, section_label};
use rune::{El, ScrollSpec, Tx, col, el, icon, row, text};

#[must_use]
pub fn view(s: &AppState, t: &Theme) -> El {
    let rs = s.remote_status.as_ref();
    let hosting = rs.is_some_and(|r| r.host_mode_enabled);
    let port = rs.map_or(8767, |r| r.host_bind_port);
    let fp = rs
        .and_then(|r| r.host_fingerprint.clone())
        .unwrap_or_else(|| "Not initialized".into());
    let pair_code = rs
        .and_then(|r| r.active_pairing_code.clone())
        .unwrap_or_else(|| "— — —".into());
    let pair_exp = rs
        .and_then(|r| r.active_pairing_code_expires_at.clone())
        .unwrap_or_default();
    let clients = rs.map(|r| r.connected_clients.as_slice()).unwrap_or(&[]);

    let header = row()
        .w_full()
        .px(24.0)
        .py(16.0)
        .center_y()
        .justify_between()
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
                )),
        )
        .child(
            row()
                .gap(8.0)
                .child(
                    pill_button(
                        t,
                        "host-toggle",
                        if hosting {
                            "Stop Host Server"
                        } else {
                            "Start Host Server"
                        },
                        Some(&icons::WIFI),
                        !hosting,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if let Some(b) = s.backend.clone() {
                            b.set_remote_host_mode(!hosting);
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

    let gpu_card = card(t)
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .child(section_label(t, "SHARED SPEECH ENGINE"))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text(
                        s.runtime_status
                            .loaded_model_name
                            .clone()
                            .unwrap_or_else(|| s.settings.selected_model_id.clone()),
                    )
                    .font(font(16.0, 650.0))
                    .color(t.text),
                )
                .child(badge(
                    s.runtime_status.device_active.clone(),
                    t.green_text,
                    t.green_wash,
                )),
        )
        .child(
            text(format!(
                "Runtime: {} · VRAM: {} MB",
                s.runtime_status.runtime_name,
                s.runtime_status.vram_mb.unwrap_or(0)
            ))
            .font(font(12.5, 430.0))
            .color(t.muted),
        )
        .child(
            text(format!("TLS Fingerprint: {fp}"))
                .font(font(11.5, 500.0))
                .color(t.faint)
                .selectable(true),
        );

    let pair_card = card(t)
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(section_label(t, "PAIR NEW CLIENT"))
                .child(if pair_exp.is_empty() {
                    el()
                } else {
                    badge(pair_exp, t.amber_text, t.amber_wash)
                }),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text(pair_code.clone())
                        .font(font(28.0, 750.0))
                        .color(t.accent_soft)
                        .selectable(true),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(
                            pill_button(t, "host-copy-code", "Copy", Some(&icons::COPY), false)
                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                    s.copy_text("host-code", pair_code.clone(), tx);
                                }),
                        )
                        .child(
                            pill_button(
                                t,
                                "host-new-code",
                                "New Code",
                                Some(&icons::REFRESH),
                                true,
                            )
                            .on_press(|s: &mut AppState, tx: &mut Tx| {
                                if let Some(b) = s.backend.clone() {
                                    b.generate_remote_pair_code();
                                } else {
                                    if let Some(r) = &mut s.remote_status {
                                        r.active_pairing_code = Some("719-304".into());
                                    }
                                    s.toast("Generated new pairing code", ToastTone::Success, tx);
                                }
                            }),
                        ),
                ),
        )
        .child(
            text("Enter this one-time code on a laptop or desktop running OpenWhisper to offload speech & AI jobs to this GPU.")
                .font(font(12.0, 420.0).lh(17.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        );

    let mut clients_card = card(t).w_full().gap(10.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "PAIRED CLIENTS"))
            .child(badge(format!("{}", clients.len()), t.muted, t.field)),
    );
    if clients.is_empty() {
        clients_card = clients_card.child(empty_state(
            t,
            &icons::WIFI,
            "No paired clients connected",
            "Generate a pairing code above and connect from another OpenWhisper computer on LAN or Tailscale.",
        ));
    } else {
        for cl in clients {
            clients_card = clients_card.child(
                row()
                    .key(format!("host-cl-{}", cl.id))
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
                            .child(text(cl.name.clone()).font(font(13.0, 600.0)).color(t.text))
                            .child(
                                text(format!("{} · since {}", cl.address, cl.connected_since))
                                    .font(font(11.5, 420.0))
                                    .color(t.faint),
                            ),
                    )
                    .child(badge(
                        if cl.online { "Connected" } else { "Offline" },
                        if cl.online { t.green_text } else { t.muted },
                        if cl.online { t.green_wash } else { t.surface },
                    )),
            );
        }
    }

    let mut nearby_card = card(t).w_full().gap(10.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "NEARBY LAN & TAILSCALE HOSTS"))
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
                        b.scan_remote_hosts();
                    } else {
                        s.remote_extra.scanning_hosts = false;
                    }
                }),
            ),
    );
    if s.remote_extra.nearby_hosts.is_empty() {
        nearby_card = nearby_card.child(
            text("Click Scan Network to discover OpenWhisper Remote Engine hosts on your LAN or Tailscale tailnet.")
                .font(font(12.0, 420.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        );
    } else {
        for h in &s.remote_extra.nearby_hosts {
            nearby_card = nearby_card.child(
                row()
                    .key(format!("nearby-{}", h.address))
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
                            .child(text(h.name.clone()).font(font(13.0, 600.0)).color(t.text))
                            .child(
                                text(h.address.clone())
                                    .font(font(11.5, 420.0))
                                    .color(t.muted),
                            ),
                    )
                    .child(badge(
                        if h.via_tailscale { "Tailscale" } else { "LAN" },
                        t.accent_soft,
                        t.tint,
                    )),
            );
        }
    }

    col()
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
                        .child(row().w_full().gap(16.0).child(gpu_card).child(pair_card))
                        .child(clients_card)
                        .child(nearby_card),
                ),
        )
}
