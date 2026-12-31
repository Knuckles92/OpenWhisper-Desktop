//! Host Mode: what this computer serves to the computers paired with it. Three looks at the same
//! things: Signal flow (audio in, engine, text back), Bento deck (tiles) and Constellation (a map).

use crate::icons;
use crate::pages::remote_panels::{overlay_modal, pending_approval_banner};
use crate::pages::settings_kit::Kit;
use crate::state::{AppState, SettingsPage, ToastTone};
use crate::state_remote::{
    HostActivityTone, HostViewMode, PairModalTab, format_bytes, format_remaining_iso,
    format_sas_spaced, host_service_label,
};
use crate::state_settings::StatsScope;
use crate::theme::{Theme, font};
use crate::widgets::{
    DialogButton, dialog_button, fmt_thousands, link_button, local_day, segment, short_timestamp,
};
use ow_app::controller::UiAppSettingsPatch;
use ow_app::phase8_dtos::RemoteConnectedClient;
use ow_automation::mcp::setup::McpSetupKind;
use rune::{Color, El, LineCap, ScrollSpec, Shape, Tx, canvas_with, col, el, icon, row, text};
use std::f32::consts::{PI, TAU};

const GAP: f32 = 12.0;
const SIDE_PADDING: f32 = 20.0;
/// Under this, every section is as wide as the window.
const TWO_COLUMNS: f32 = 900.0;
const CLIENT_HEIGHT: f32 = 71.0;
const CLIENT_GAP: f32 = 10.0;
const HEADING: f32 = 25.0;

const fn about(view: HostViewMode) -> &'static str {
    match view {
        HostViewMode::Flow => {
            "Audio comes in from paired computers on the left, this computer's engine decodes it in the middle, and text goes back on the right."
        }
        HostViewMode::Deck => {
            "Everything in tiles: sharing, who is connected, this week's numbers, the engine, recent activity and pairing."
        }
        HostViewMode::Map => {
            "This computer at the centre and paired computers around it, by how they reach it."
        }
    }
}

/// What every look shows, read once.
struct Host<'a> {
    s: &'a AppState,
    t: &'a Theme,
    sharing: bool,
    port: u16,
    clients: &'a [RemoteConnectedClient],
    /// How many requests the engine is working on.
    busy: usize,
}

impl Host<'_> {
    fn online(&self) -> impl Iterator<Item = &RemoteConnectedClient> {
        self.clients.iter().filter(|c| c.online)
    }

    /// The host only says how many requests run, so a name is certain with one computer connected.
    fn is_busy(&self, client: &RemoteConnectedClient) -> bool {
        self.busy > 0 && client.online && self.online().count() == 1
    }

    fn status(&self, client: &RemoteConnectedClient) -> String {
        if self.is_busy(client) {
            "Transcribing…".into()
        } else if client.online {
            "Connected".into()
        } else {
            local_day(&client.connected_since).map_or_else(
                || "Not connected".into(),
                |day| format!("Not connected · seen {}", day.format("%b %-d")),
            )
        }
    }
}

fn on_tailscale(client: &RemoteConnectedClient) -> bool {
    client.address == "tailscale" || client.address.starts_with("100.")
}

fn address(client: &RemoteConnectedClient) -> String {
    match client.address.as_str() {
        "tailscale" => "Tailscale".into(),
        address if on_tailscale(client) => format!("Tailscale · {address}"),
        address => address.into(),
    }
}

#[must_use]
pub fn view(s: &AppState, t: &Theme, size: [f32; 2]) -> El {
    let rs = s.remote_status.as_ref();
    let host = Host {
        s,
        t,
        sharing: rs.is_some_and(|r| r.host_mode_enabled),
        port: rs.map_or(47821, |r| r.host_bind_port),
        clients: rs.map_or(&[], |r| r.connected_clients.as_slice()),
        busy: s
            .rem_deep
            .host_telemetry
            .as_ref()
            .map_or(0, |tel| tel.session.busy_count),
    };
    let width = size[0] - SIDE_PADDING * 2.0;
    let look = s.rem_deep.host_view;
    let stage = if width < TWO_COLUMNS {
        stacked(&host, width)
    } else {
        // The page without the title bar, the picker row and the page's own padding.
        let height = size[1] - 33.0 - 54.0 - 14.0;
        match look {
            HostViewMode::Flow => flow(&host, width, height),
            HostViewMode::Deck => deck(&host, height),
            HostViewMode::Map => map(&host, width, height),
        }
    };
    let approval = s
        .rem_deep
        .live_pending_approval
        .as_ref()
        .or_else(|| rs.and_then(|r| r.pending_approval.as_ref()));
    let mut root = col()
        .key("host-dashboard-root")
        .w_full()
        .h_full()
        .fill(t.bg)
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
                        .px(SIDE_PADDING)
                        .pb(14.0)
                        .child(view_bar(t, look, width))
                        .children(approval.map(|request| {
                            pending_approval_banner(t, "host-dash", request, s.rem_deep.host_busy)
                                .mb(GAP)
                        }))
                        .child(stage),
                ),
        );
    // The shell adds shared confirmations and toasts above the remote dialogs.
    if let Some(modal) = overlay_modal(s, t, size) {
        root = root.child(modal);
    }
    root
}

/// What the look shows, and the three looks.
fn view_bar(t: &Theme, look: HostViewMode, width: f32) -> El {
    let picker = row()
        .key("host-views")
        .h(34.0)
        .padding(3.0)
        .gap(3.0)
        .center_y()
        .radius(9.0)
        .border(1.0, t.border)
        .children(HostViewMode::ALL.map(|(mode, label)| {
            segment(t, format!("host-view-{label}"), label, look == mode)
                .grow(0.0)
                .h(27.0)
                .px(14.0)
                .on_press(move |s: &mut AppState| s.rem_deep.host_view = mode)
        }));
    row()
        .w_full()
        .h(54.0)
        .center_y()
        .gap(16.0)
        .justify_between()
        .children((width >= TWO_COLUMNS).then(|| {
            text(about(look))
                .font(font(12.0, 420.0).lh(16.0))
                .color(t.faint)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
        }))
        .child(picker)
}

// ---------------------------------------------------------------------------
// The three looks
// ---------------------------------------------------------------------------

fn stacked(host: &Host, width: f32) -> El {
    let half = |a: El, b: El| {
        row()
            .w_full()
            .gap(GAP)
            .child(share(a, 1.0))
            .child(share(b, 1.0))
    };
    let look = host.s.rem_deep.host_view;
    let [transcriptions, speed, audio] = tiles(host);
    col()
        .key("host-stage-narrow")
        .w_full()
        .gap(GAP)
        .child(hero(host, width < 620.0))
        .child(half(connected_tile(host), transcriptions))
        .child(half(audio, speed))
        .children((look == HostViewMode::Map).then(|| constellation(host, width, 380.0)))
        .child(engine_card(host, look == HostViewMode::Flow))
        .child(paired_card(host))
        .child(activity_card(host.s, host.t, 8))
        .child(mcp_card(host.s, host.t))
        .child(records_card(host.s, host.t))
        .child(stats_strip(host.s, host.t))
}

fn share(el: El, part: f32) -> El {
    el.flex_basis(0.0).grow(part).min_w(0.0)
}

fn flow(host: &Host, width: f32, height: f32) -> El {
    let t = host.t;
    let clients = host.clients.len();
    let code = code_card(host);
    let list = clients as f32 * (CLIENT_HEIGHT + CLIENT_GAP);
    let left_needs = HEADING + list + if code.is_some() { 190.0 } else { 0.0 };
    // The middle takes what the banner, the activity and the strip under it leave.
    let middle = (height - 112.0 - 200.0 - 42.0 - 3.0 * GAP)
        .max(HEADING + 377.0)
        .max(left_needs);
    let column = |name: String, links: Vec<El>, body: El| {
        col()
            .h_full()
            .child(
                row()
                    .w_full()
                    .h(HEADING)
                    .gap(8.0)
                    .items_start()
                    .child(
                        text(name)
                            .font(font(12.0, 620.0).lh(18.0))
                            .color(t.muted)
                            .truncate()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .children(links),
            )
            .child(body.w_full().grow(1.0).min_h(0.0))
    };
    let online = host.online().count();
    let left = column(
        if clients == 0 {
            "Paired computers".into()
        } else {
            format!("Paired computers · {online} of {clients} connected")
        },
        vec![
            pair_link(t, "host-new-code", "Pair"),
            manage_link(t, "Manage"),
        ],
        col()
            .gap(CLIENT_GAP)
            .children((clients == 0).then(|| quiet(t, "No computers are paired yet.")))
            .children(host.clients.iter().map(|c| client_card(host, c)))
            .children(code),
    );
    let [transcriptions, speed, audio] = tiles(host);
    let side = 304.0;
    let engine = (width * 0.333).clamp(300.0, 420.0);
    let wires = 57.0;
    let tone_in = |c: &RemoteConnectedClient| {
        if host.is_busy(c) {
            Wire::Live(t.cyan)
        } else if c.online {
            Wire::Ready
        } else {
            Wire::Off
        }
    };
    let ins: Vec<Wire> = host.clients.iter().map(tone_in).collect();
    let outs = vec![
        if host.busy > 0 {
            Wire::Live(t.green)
        } else {
            Wire::Ready
        },
        Wire::Ready,
        Wire::Ready,
    ];
    col()
        .key("host-stage-flow")
        .w_full()
        .gap(GAP + 2.0)
        .child(hero(host, false))
        .child(
            row()
                .w_full()
                .h(middle)
                .child(share(left, 1.0))
                .child(wire_column(t, ins, true).w(wires).h_full())
                .child(column("This computer".into(), vec![], engine_card(host, true)).w(engine))
                .child(wire_column(t, outs, false).w(wires).h_full())
                .child(
                    column(
                        "Sent back".into(),
                        vec![],
                        col()
                            .gap(CLIENT_GAP)
                            .child(share_tall(transcriptions))
                            .child(share_tall(speed))
                            .child(share_tall(audio)),
                    )
                    .w(side),
                ),
        )
        .child(
            row()
                .w_full()
                .min_h(200.0)
                .gap(GAP + 2.0)
                .child(share(activity_card(host.s, t, 5), 1.0))
                .child(mcp_card(host.s, t).w(side)),
        )
        .child(
            row()
                .w_full()
                .gap(GAP + 2.0)
                .child(share(stats_strip(host.s, t), 1.0))
                .child(records_card(host.s, t).w(side)),
        )
}

fn share_tall(el: El) -> El {
    el.flex_basis(0.0).grow(1.0).min_h(0.0)
}

fn deck(host: &Host, height: f32) -> El {
    let (s, t) = (host.s, host.t);
    let [transcriptions, speed, audio] = tiles(host);
    let rest = (height - 128.0 - 2.0 * GAP).max(600.0);
    let line = || row().w_full().gap(GAP);
    col()
        .key("host-stage-deck")
        .w_full()
        .gap(GAP)
        .child(
            line()
                .min_h(128.0)
                .child(share(hero(host, false), 2.0))
                .child(share(connected_tile(host), 1.0))
                .child(share(speed, 1.0)),
        )
        .child(
            line()
                .min_h(rest * 0.44)
                .child(share(connected_card(host), 5.0))
                .child(share(
                    col()
                        .gap(GAP)
                        .child(share_tall(transcriptions).grow(2.0))
                        .child(share_tall(audio).min_h(96.0)),
                    4.0,
                ))
                .child(share(engine_card(host, false), 3.0)),
        )
        .child(
            line()
                .min_h(rest * 0.56)
                .child(share(activity_card(s, t, 8), 5.0))
                .child(share(paired_card(host), 4.0))
                .child(share(
                    col()
                        .gap(GAP)
                        .child(mcp_card(s, t))
                        .child(records_card(s, t))
                        .child(stats_strip(s, t)),
                    3.0,
                )),
        )
}

fn map(host: &Host, width: f32, height: f32) -> El {
    let (s, t) = (host.s, host.t);
    let side = 375.0;
    let room = width - side - GAP - 2.0;
    let code = code_card(host);
    let pairing_height = if code.is_some() { 200.0 } else { 146.0 };
    let map_height = (height - 112.0 - pairing_height - 42.0 - 3.0 * (GAP + 2.0)).max(380.0);
    let [transcriptions, speed, audio] = tiles(host);
    let pair = tile_card(t)
        .key("host-pair-card")
        .gap(10.0)
        .items_start()
        .child(match code {
            Some(code) => code,
            None => pair_button(t),
        })
        .child(manage_link(t, "Manage in Settings"))
        .child(storage_link(t, "Storage & folders"));
    let two = |a: El, b: El| {
        row()
            .w_full()
            .h(90.0)
            .gap(GAP)
            .child(share(a, 1.0))
            .child(share(b, 1.0))
    };
    col()
        .key("host-stage-map")
        .w_full()
        .gap(GAP + 2.0)
        .child(
            row()
                .w_full()
                .gap(GAP + 2.0)
                .child(
                    col()
                        .w(room)
                        .gap(GAP + 2.0)
                        .child(hero(host, false))
                        .child(constellation(host, room, map_height))
                        .child(
                            row()
                                .w_full()
                                .min_h(pairing_height)
                                .gap(GAP + 2.0)
                                .child(share(pair, 2.0))
                                .child(share(mcp_card(s, t), 3.0)),
                        ),
                )
                .child(
                    col()
                        .w(side)
                        .gap(GAP + 2.0)
                        .child(engine_card(host, false))
                        .child(
                            col()
                                .w_full()
                                .gap(GAP)
                                .child(two(connected_tile(host), transcriptions))
                                .child(two(audio, speed)),
                        )
                        .child(activity_card(s, t, 8).grow(1.0)),
                ),
        )
        .child(stats_strip(s, t))
}

// ---------------------------------------------------------------------------
// Shared pieces
// ---------------------------------------------------------------------------

fn tile_card(t: &Theme) -> El {
    col()
        .w_full()
        .px(18.0)
        .py(14.0)
        .radius(12.0)
        .fill(t.surface)
        .border(1.0, t.border)
}

fn title(t: &Theme, words: impl Into<String>) -> El {
    text(words.into())
        .font(font(15.0, 650.0).lh(20.0))
        .color(t.text)
}

fn quiet(t: &Theme, words: impl Into<String>) -> El {
    text(words.into())
        .font(font(13.0, 420.0).lh(17.0))
        .color(t.muted)
        .wrap()
        .w_full()
}

fn dot(color: Color) -> El {
    el().size(8.0, 8.0).shrink_by(0.0).radius(4.0).fill(color)
}

fn open_pairing(s: &mut AppState) {
    s.remote_extra.pair_modal_open = true;
    s.rem_deep.pair_modal_tab = PairModalTab::Host;
    if let Some(b) = s.backend.clone() {
        b.get_remote_invite();
        b.take_startup_invite();
        b.get_remote_tailnet_status();
        b.scan_remote_hosts();
    }
}

fn pair_link(t: &Theme, key: &'static str, words: &str) -> El {
    link_button(t, key, words)
        .shrink_by(0.0)
        .on_press(open_pairing)
}

fn pair_button(t: &Theme) -> El {
    dialog_button(t, "host-new-code", "Pair a computer", DialogButton::Primary)
        .on_press(open_pairing)
}

fn settings_link(t: &Theme, key: &'static str, words: &str, page: SettingsPage) -> El {
    link_button(t, key, words)
        .shrink_by(0.0)
        .on_press(move |s: &mut AppState| crate::pages::settings::open_page(s, page))
}

fn manage_link(t: &Theme, words: &str) -> El {
    settings_link(t, "host-manage", words, SettingsPage::RemoteEngine)
}

fn storage_link(t: &Theme, words: &str) -> El {
    settings_link(t, "host-storage", words, SettingsPage::HostMode)
}

fn hero(host: &Host, narrow: bool) -> El {
    let (s, t) = (host.s, host.t);
    let on = host.sharing;
    let heading = if on {
        format!("Sharing {}", engine_name(s))
    } else {
        "Sharing is off".to_owned()
    };
    let mut lines = Vec::new();
    if on {
        let url = s
            .server_statuses
            .as_ref()
            .map(|all| all.remote_host.url.replace("tls://", ""))
            .filter(|url| !url.is_empty());
        lines.push(match url {
            Some(url) => format!("This computer at {url}"),
            None => format!("This computer on port {}", host.port),
        });
        if let Some(net) = s.rem_deep.tailnet.as_ref().filter(|n| n.state == "running")
            && let Some(address) = &net.address
        {
            lines.push(format!("Tailscale: {} at {address}", net.name));
        }
    } else {
        lines.push(
            "Start sharing so computers you pair can dictate and record meetings with this computer's engine."
                .to_owned(),
        );
    }
    let identity = s
        .remote_status
        .as_ref()
        .and_then(|r| r.host_fingerprint.as_ref())
        .filter(|_| on);
    let toggle = dialog_button(
        t,
        "host-toggle",
        if on { "Stop sharing" } else { "Start sharing" },
        if on {
            DialogButton::Close
        } else {
            DialogButton::Primary
        },
    )
    .on_press(move |s: &mut AppState, tx: &mut Tx| {
        if let Some(b) = s.backend.clone() {
            b.set_remote_host_mode(!on);
        } else {
            if let Some(r) = &mut s.remote_status {
                r.host_mode_enabled = !on;
            }
            s.toast("Toggled Host Mode", ToastTone::Info, tx);
        }
    });
    let body = row()
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .gap(18.0)
        .center_y()
        .child(host_beacon_canvas(t, on))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(heading)
                        .font(font(20.0, 700.0).lh(27.0))
                        .color(t.text)
                        .wrap()
                        .w_full(),
                )
                .children(lines.into_iter().map(|line| {
                    text(line)
                        .font(font(13.0, 440.0).lh(16.0))
                        .color(t.body)
                        .wrap()
                        .w_full()
                }))
                .children(identity.map(|id| {
                    text(format!("Identity {id}"))
                        .font(font(12.0, 420.0).lh(20.0))
                        .color(t.muted)
                        .truncate()
                        .w_full()
                        .selectable(true)
                        .help("A computer that pairs with this one shows the same identity.")
                })),
        );
    (if narrow {
        col().items_start()
    } else {
        row().center_y()
    })
    .key("host-hero-card")
    .w_full()
    .min_h(112.0)
    .px(18.0)
    .py(14.0)
    .gap(14.0)
    .radius(12.0)
    .fill(if on { t.green.alpha(0.11) } else { t.surface })
    .border(1.0, if on { t.green.alpha(0.55) } else { t.border })
    .child(body)
    .child(toggle)
}

fn engine_name(s: &AppState) -> String {
    s.runtime_status
        .loaded_model_name
        .clone()
        .unwrap_or_else(|| {
            s.models
                .iter()
                .find(|m| m.id == s.settings.selected_model_id)
                .map_or_else(|| s.settings.selected_model_id.clone(), |m| m.name.clone())
        })
}

/// A client on the left of the flow. Rename, access and removal are behind Manage.
fn client_card(host: &Host, client: &RemoteConnectedClient) -> El {
    let t = host.t;
    let busy = host.is_busy(client);
    let ring = if busy { t.cyan } else { t.border_strong };
    let card = row()
        .key(format!("host-cl-{}", client.id))
        .w_full()
        .h(CLIENT_HEIGHT)
        .shrink_by(0.0)
        .px(18.0)
        .gap(18.0)
        .center_y()
        .radius(12.0)
        .child(
            el().size(36.0, 36.0)
                .shrink_by(0.0)
                .center()
                .radius(18.0)
                .fill(t.hover)
                .border(if busy { 2.0 } else { 1.0 }, ring)
                .child(icon(&icons::LAPTOP, 17.0).color(if client.online {
                    t.text
                } else {
                    t.faint
                }))
                .children((client.online && !busy).then(|| {
                    dot(t.green)
                        .size(7.0, 7.0)
                        .pin(None, Some(0.0), Some(0.0), None)
                })),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(client.name.clone())
                        .font(font(14.0, 650.0).lh(18.0))
                        .color(t.text)
                        .truncate()
                        .w_full(),
                )
                .child(
                    text(host.status(client))
                        .font(font(12.0, if busy { 650.0 } else { 440.0 }).lh(16.0))
                        .color(if busy { t.cyan } else { t.muted })
                        .truncate()
                        .w_full(),
                )
                .child(
                    text(address(client))
                        .font(font(12.0, 420.0).lh(16.0))
                        .color(t.faint)
                        .truncate()
                        .w_full(),
                ),
        );
    if client.online {
        card.fill(t.surface)
            .border(1.0, if busy { t.cyan } else { t.border })
    } else {
        card.border(1.0, t.border_strong).border_dash(4.0, 3.0)
    }
}

/// The six digits, while a pairing is open.
fn code_card(host: &Host) -> Option<El> {
    let t = host.t;
    let rs = host.s.remote_status.as_ref()?;
    let code = rs.active_pairing_code.clone().filter(|_| host.sharing)?;
    let expires = rs
        .active_pairing_code_expires_at
        .as_ref()
        .map(|at| format!(" {}.", format_remaining_iso(Some(at))))
        .unwrap_or_default();
    let copied = host
        .s
        .copied_key
        .as_ref()
        .is_some_and(|(k, _)| k == "host-code");
    let shown = format_sas_spaced(&code);
    Some(
        col()
            .key("host-code-card")
            .w_full()
            .shrink_by(0.0)
            .padding(16.0)
            .gap(10.0)
            .radius(12.0)
            .fill(t.accent.alpha(0.16))
            .border(1.0, t.accent.alpha(0.45))
            .child(
                text(shown)
                    .font(font(26.0, 700.0).lh(32.0).tracking(2.0))
                    .color(t.text)
                    .selectable(true),
            )
            .child(quiet(
                t,
                format!("Enter this code on the other computer.{expires}"),
            ))
            .child(
                row()
                    .gap(8.0)
                    .child(
                        dialog_button(
                            t,
                            "host-copy-code",
                            if copied { "Copied" } else { "Copy" },
                            DialogButton::Close,
                        )
                        .h(34.0)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.copy_text("host-code", code.clone(), tx);
                        }),
                    )
                    .child(
                        dialog_button(t, "host-cancel-code", "Cancel", DialogButton::Close)
                            .h(34.0)
                            .on_press(|s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.cancel_remote_pair_code();
                                } else if let Some(r) = &mut s.remote_status {
                                    r.active_pairing_code = None;
                                }
                            }),
                    ),
            ),
    )
}

fn engine_card(host: &Host, scope: bool) -> El {
    let (s, t) = (host.s, host.t);
    let ready = s.runtime_status.ready;
    let installed: Vec<_> = s
        .models
        .iter()
        .filter(|m| m.installed)
        .map(|m| (m.id.clone(), m.name.clone()))
        .collect();
    let kit = Kit { s, t, wide: false };
    let serve = kit.choice_of(
        "host-serve-models",
        "Serve",
        installed,
        &s.settings.selected_model_id,
        true,
        |s, id| {
            let backend = s
                .models
                .iter()
                .find(|m| m.id == id)
                .map(|m| m.backend.clone());
            s.dispatch_patch_settings(UiAppSettingsPatch {
                selected_model_id: Some(id.to_owned()),
                selected_backend: backend,
                ..Default::default()
            });
        },
    );
    tile_card(t)
        .key("host-engine-card")
        .gap(9.0)
        .child(title(t, "Engine"))
        .child(
            row()
                .w_full()
                .gap(11.0)
                .center_y()
                .child(dot(if ready { t.green } else { t.amber }))
                .child(
                    text(engine_name(s))
                        .font(font(17.0, 620.0).lh(22.0))
                        .color(t.text)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        )
        .child(quiet(
            t,
            format!(
                "On {}{}",
                s.runtime_status.device_active,
                if s.settings.streaming_enabled {
                    " · live preview supported"
                } else {
                    ""
                }
            ),
        ))
        .children(scope.then(|| engine_scope(host).grow(1.0).min_h(150.0)))
        .child(
            row()
                .w_full()
                .pt(6.0)
                .gap(12.0)
                .center_y()
                .child(
                    text("Serve")
                        .font(font(13.0, 620.0).lh(18.0))
                        .color(t.muted),
                )
                .child(serve.grow(1.0).min_w(0.0)),
        )
        .children((!scope).then(|| {
            quiet(
                t,
                "Paired computers use this model, and can switch to any of these themselves.",
            )
        }))
}

/// Audio going in and text coming out, moving while the engine works.
fn engine_scope(host: &Host) -> El {
    let (s, t) = (host.s, host.t);
    let busy = host.busy > 0;
    let phase = s.rem_deep.link_pulse_phase;
    let words = match (host.sharing, busy) {
        (false, _) => "Sharing is off",
        (_, true) => "Decoding now",
        _ => "Waiting for audio",
    };
    let who = host.online().find(|c| host.is_busy(c));
    let (cyan, green, rest) = (t.cyan, t.green, t.border_strong);
    let small = |words: &'static str| {
        text(words)
            .font(font(12.5, 420.0).lh(17.0))
            .color(t.faint)
            .w(60.0)
    };
    col()
        .key("host-engine-scope")
        .w_full()
        .px(14.0)
        .py(9.0)
        .radius(9.0)
        .fill(t.bg.alpha(0.55))
        .child(
            row()
                .w_full()
                .justify_between()
                .gap(8.0)
                .child(text(words).font(font(13.0, 650.0).lh(18.0)).color(if busy {
                    t.cyan
                } else {
                    t.faint
                }))
                .children(who.map(|c| {
                    text(c.name.clone())
                        .font(font(13.0, 420.0).lh(18.0))
                        .color(t.muted)
                        .truncate()
                })),
        )
        .child(
            row()
                .w_full()
                .grow(1.6)
                .center_y()
                .child(small("audio in"))
                .child(
                    canvas_with(move |[w, h], _| {
                        let mut shape = Shape::new();
                        let count = (w / 7.0) as usize;
                        for i in 0..count {
                            let x = i as f32 * 7.0 + 2.0;
                            let tall = if busy {
                                let a = (i as f32 * 0.9 + phase * TAU).sin();
                                let b = (i as f32 * 0.37 - phase * TAU).sin();
                                (h * 0.8 * (0.15 + 0.85 * (a * b).abs())).max(4.0)
                            } else {
                                2.0
                            };
                            let bar = [x, (h - tall) / 2.0, if busy { 3.5 } else { 4.0 }, tall];
                            shape = shape.rounded_rect(bar, 1.5, if busy { cyan } else { rest });
                        }
                        shape
                    })
                    .grow(1.0)
                    .h_full()
                    .a11y_hidden(),
                ),
        )
        .child(
            row()
                .w_full()
                .grow(1.0)
                .center_y()
                .child(small("text out"))
                .child(
                    canvas_with(move |[w, h], _| {
                        let mut shape = Shape::new();
                        for (i, part) in [0.93_f32, 0.79, 0.56].into_iter().enumerate() {
                            let y = h / 2.0 + (i as f32 - 1.0) * 12.0 - 2.0;
                            shape = shape.rounded_rect([0.0, y, w * part, 4.0], 2.0, rest);
                            if busy {
                                let done = ((phase * 3.0) - i as f32).clamp(0.0, 1.0);
                                let line = [0.0, y, w * part * done, 4.0];
                                shape = shape.rounded_rect(line, 2.0, green);
                            }
                        }
                        shape
                    })
                    .grow(1.0)
                    .h_full()
                    .a11y_hidden(),
                ),
        )
}

fn stat_tile(t: &Theme, name: &str, tone: Color, value: String, note: String) -> El {
    tile_card(t)
        .px(14.0)
        .py(10.0)
        .child(
            row()
                .w_full()
                .h(20.0)
                .gap(7.0)
                .center_y()
                .child(dot(tone))
                .child(
                    text(name.to_owned())
                        .font(font(12.0, 620.0).lh(17.0))
                        .color(t.muted)
                        .truncate(),
                ),
        )
        .child(
            text(value)
                .font(font(27.0, 700.0).lh(36.0))
                .color(t.text)
                .truncate()
                .w_full(),
        )
        .children((!note.is_empty()).then(|| {
            text(note)
                .font(font(12.0, 420.0).lh(17.0))
                .color(t.muted)
                .truncate()
                .w_full()
        }))
}

/// Transcriptions, speed and audio transcribed, over the last seven days.
fn tiles(host: &Host) -> [El; 3] {
    let t = host.t;
    let week = host
        .s
        .rem_deep
        .host_stats
        .as_ref()
        .and_then(|stats| stats.summary.periods.iter().find(|p| p.key == "week"));
    let seconds = week.map_or(0.0, |p| p.decode_audio_seconds);
    let speed = week
        .filter(|p| p.decode_host_seconds > 0.0)
        .map(|p| p.decode_audio_seconds / p.decode_host_seconds);
    [
        stat_tile(
            t,
            "Transcriptions",
            t.accent,
            fmt_thousands(week.map_or(0, |p| p.transcriptions) as i64),
            "in the last 7 days".into(),
        ),
        stat_tile(
            t,
            "Speed",
            t.amber,
            speed.map_or_else(
                || "—".into(),
                |x| {
                    if x < 10.0 {
                        format!("{x:.1}×")
                    } else {
                        format!("{x:.0}×")
                    }
                },
            ),
            if speed.is_some() {
                "faster than real time".into()
            } else {
                "no requests this week".into()
            },
        ),
        stat_tile(
            t,
            "Audio transcribed",
            t.purple,
            span(seconds),
            String::new(),
        ),
    ]
}

/// "0 s", "14 min" or "2 h 5 min".
fn span(seconds: f64) -> String {
    let minutes = (seconds / 60.0).round() as u64;
    match minutes {
        0 => format!("{} s", seconds.round() as u64),
        1..60 => format!("{minutes} min"),
        _ => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

fn connected_tile(host: &Host) -> El {
    let names: Vec<_> = host.online().map(|c| c.name.as_str()).collect();
    stat_tile(
        host.t,
        "Connected",
        host.t.green,
        names.len().to_string(),
        if names.is_empty() {
            format!("of {} paired", host.clients.len())
        } else {
            names.join(", ")
        },
    )
}

fn count_badge(t: &Theme, count: usize) -> El {
    row().h(17.0).px(10.0).center().fill(t.hover).child(
        text(count.to_string())
            .font(font(11.0, 650.0).lh(15.0))
            .color(t.muted),
    )
}

/// A computer in one of the lists: its name, a line about it, and its state at the right.
fn client_row(
    t: &Theme,
    client: &RemoteConnectedClient,
    note: String,
    state: (String, Color),
) -> El {
    row()
        .w_full()
        .min_h(50.0)
        .px(12.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .fill(t.bg.alpha(0.55))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(client.name.clone())
                        .font(font(14.0, 620.0).lh(18.0))
                        .color(t.text)
                        .truncate()
                        .w_full(),
                )
                .child(
                    text(note)
                        .font(font(12.0, 420.0).lh(16.0))
                        .color(t.muted)
                        .truncate()
                        .w_full(),
                ),
        )
        .child(
            text(state.0)
                .font(font(12.0, 620.0).lh(16.0))
                .color(state.1)
                .nowrap(),
        )
}

fn connected_card(host: &Host) -> El {
    let t = host.t;
    let online: Vec<_> = host.online().collect();
    tile_card(t)
        .key("host-connected-card")
        .gap(10.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(title(t, "Connected now"))
                .child(count_badge(t, online.len())),
        )
        .children(online.is_empty().then(|| {
            quiet(
                t,
                "No computers are connected. A paired computer connects by itself when it needs the engine.",
            )
        }))
        .children(online.into_iter().map(|c| {
            let busy = host.is_busy(c);
            let state = if busy { ("Transcribing…", t.cyan) } else { ("Ready", t.muted) };
            client_row(t, c, address(c), (state.0.into(), state.1))
        }))
}

fn paired_card(host: &Host) -> El {
    let t = host.t;
    tile_card(t)
        .key("host-clients-card")
        .gap(9.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(title(t, "Paired computers"))
                .child(count_badge(t, host.clients.len())),
        )
        .child(
            row()
                .w_full()
                .child(code_card(host).unwrap_or_else(|| pair_button(t))),
        )
        .children(
            host.clients
                .is_empty()
                .then(|| quiet(t, "No computers are paired yet.")),
        )
        .children(host.clients.iter().map(|c| {
            let state = if c.online {
                ("Connected".to_owned(), t.green_text)
            } else {
                (
                    local_day(&c.connected_since).map_or_else(
                        || "Not connected".into(),
                        |day| format!("Seen {}", day.format("%b %-d")),
                    ),
                    t.muted,
                )
            };
            client_row(t, c, address(c), state)
        }))
        .child(
            row()
                .gap(8.0)
                .flex_wrap()
                .child(manage_link(t, "Manage in Settings"))
                .child(storage_link(t, "Storage & folders")),
        )
}

/// How much paired computers keep on this one.
fn records_card(s: &AppState, t: &Theme) -> El {
    let deep = &s.rem_deep;
    let bytes: Option<u64> = deep
        .host_storage
        .as_ref()
        .map(|items| items.iter().map(|i| i.bytes).sum())
        .or_else(|| {
            let folders = deep.host_folders.as_ref()?;
            Some(folders.computers.iter().map(|c| c.bytes).sum())
        });
    strip(t)
        .key("host-records")
        .child(settings_link(
            t,
            "host-records-link",
            "Records kept here",
            SettingsPage::HostMode,
        ))
        .child(el().grow(1.0))
        .child(
            text(bytes.map_or_else(|| "—".into(), format_bytes))
                .font(font(12.0, 440.0).lh(16.0))
                .color(t.muted)
                .nowrap(),
        )
}

fn strip(t: &Theme) -> El {
    row()
        .w_full()
        .min_h(42.0)
        .px(12.0)
        .py(6.0)
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .radius(12.0)
        .fill(t.surface)
        .border(1.0, t.border)
}

fn stats_strip(s: &AppState, t: &Theme) -> El {
    let cleaning = s.rem_deep.host_clean_temp_busy;
    strip(t)
        .key("host-stats-strip")
        .child(
            text("Host totals stay saved across restarts.")
                .font(font(12.0, 420.0).lh(16.0))
                .color(t.muted)
                .wrap()
                .grow(1.0)
                .min_w(150.0),
        )
        .child(
            link_button(
                t,
                "host-clean-temp",
                if cleaning {
                    "Cleaning…"
                } else {
                    "Clean up temporary files"
                },
            )
            .on_press(|s: &mut AppState| {
                if let Some(b) = s.backend.clone() {
                    s.rem_deep.host_clean_temp_busy = true;
                    b.clean_host_temporary_files();
                }
            }),
        )
        .child(
            link_button(t, "host-stats-link", "View full host stats →").on_press(
                |s: &mut AppState| {
                    s.set_deep.stats_scope = StatsScope::Host;
                    s.open_stats();
                },
            ),
        )
}

fn mcp_card(s: &AppState, t: &Theme) -> El {
    let status = s.server_statuses.as_ref().map(|all| &all.mcp_server);
    let running = status.is_some_and(|mcp| mcp.running);
    let url = status
        .filter(|mcp| mcp.running)
        .map(|mcp| format!("{}/mcp", mcp.url.trim_end_matches('/')));
    let copy = |key: &'static str, words: &'static str, kind: McpSetupKind, url: &str| {
        let url = url.to_owned();
        dialog_button(t, key, words, DialogButton::Close)
            .h(36.0)
            .fill(t.hover)
            .on_press(move |s: &mut AppState| {
                if let Some(b) = s.backend.clone() {
                    b.copy_mcp_setup(kind, url.clone());
                }
            })
    };
    tile_card(t)
        .key("host-mcp-card")
        .gap(10.0)
        .items_start()
        .child(
            row()
                .w_full()
                .gap(11.0)
                .center_y()
                .child(dot(if running { t.green } else { t.off }))
                .child(title(t, "MCP"))
                .child(
                    text(if running { "Running" } else { "Off" })
                        .font(font(14.0, 550.0).lh(19.0))
                        .color(if running { t.text } else { t.muted })
                        .grow(1.0),
                )
                .child(
                    dialog_button(
                        t,
                        "host-mcp-toggle",
                        if running { "Turn off" } else { "Turn on" },
                        DialogButton::Close,
                    )
                    .h(36.0)
                    .fill(t.hover)
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.set_server_enabled("mcp_server".into(), !running);
                            let (tone, words) = if running {
                                (HostActivityTone::Muted, "Stopped local MCP server")
                            } else {
                                (HostActivityTone::Success, "Started local MCP server")
                            };
                            s.rem_deep.push_host_event(tone, words);
                        }
                    }),
                ),
        )
        .child(settings_link(
            t,
            "host-mcp-settings",
            "Connect an agent in Settings",
            SettingsPage::Mcp,
        ))
        .children(url.map(|url| {
            row()
                .w_full()
                .gap(8.0)
                .flex_wrap()
                .child(copy(
                    "host-mcp-token",
                    "Copy access token",
                    McpSetupKind::Token,
                    &url,
                ))
                .child(copy(
                    "host-mcp-prompt",
                    "Copy agent install prompt",
                    McpSetupKind::Prompt,
                    &url,
                ))
        }))
}

fn activity_card(s: &AppState, t: &Theme, most: usize) -> El {
    let mut rows: Vec<(String, String, Color, String)> = s
        .rem_deep
        .host_events
        .iter()
        .map(|event| {
            let tone = match event.tone {
                HostActivityTone::Success => t.green,
                HostActivityTone::Danger => t.red,
                HostActivityTone::Accent => t.accent,
                HostActivityTone::Purple => t.purple,
                HostActivityTone::Warning => t.amber,
                HostActivityTone::Muted => t.muted,
            };
            (
                event.id.clone(),
                event.at_label.clone(),
                tone,
                event.text.clone(),
            )
        })
        .take(6)
        .collect();
    for (i, work) in s
        .rem_deep
        .host_stats
        .iter()
        .flat_map(|stats| &stats.recent)
        .enumerate()
    {
        let what = host_service_label(&work.kind);
        let words = if !work.success {
            format!("{} · {what} failed", work.client)
        } else if work.audio_seconds > 0.0 {
            format!(
                "{} · {} of audio, back in {:.1} s",
                work.client,
                span(work.audio_seconds),
                work.host_seconds
            )
        } else {
            format!("{} · {what}", work.client)
        };
        rows.push((
            format!("work-{i}-{}", work.at),
            short_timestamp(&work.at),
            if work.success { t.green } else { t.red },
            words,
        ));
    }
    rows.truncate(most);
    let empty = rows.is_empty();
    tile_card(t)
        .key("host-activity-card")
        .gap(8.0)
        .child(title(t, "Recent activity"))
        .children(empty.then(|| {
            quiet(
                t,
                "Nothing yet. Each request from a paired computer shows up here as it happens.",
            )
        }))
        .children(rows.into_iter().map(|(id, when, tone, words)| {
            row()
                .key(format!("host-act-{id}"))
                .w_full()
                .min_h(20.0)
                .gap(10.0)
                .center_y()
                .child(
                    text(when)
                        .font(font(12.0, 420.0).lh(16.0))
                        .color(t.faint)
                        .truncate()
                        .pl(8.0)
                        .w(84.0)
                        .shrink_by(0.0),
                )
                .child(dot(tone))
                .child(
                    text(words)
                        .font(font(13.0, 440.0).lh(17.0))
                        .color(t.body)
                        .wrap()
                        .max_lines(2)
                        .grow(1.0)
                        .min_w(0.0),
                )
        }))
}

// ---------------------------------------------------------------------------
// Drawings
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Wire {
    Live(Color),
    Ready,
    Off,
}

/// Curves from each computer to the engine (`inward`), or from the engine to each number.
fn wire_column(t: &Theme, wires: Vec<Wire>, inward: bool) -> El {
    let rest = t.border_strong;
    canvas_with(move |[w, h], _| {
        let mut shape = Shape::new();
        let count = wires.len() as f32;
        let engine = h - HEADING;
        for (i, wire) in wires.iter().enumerate() {
            let at_engine = HEADING + engine * (i as f32 + 1.0) / (count + 1.0);
            let outside = if inward {
                HEADING + CLIENT_HEIGHT / 2.0 + i as f32 * (CLIENT_HEIGHT + CLIENT_GAP)
            } else {
                HEADING + engine * (i as f32 + 0.5) / count
            };
            let (from, to) = if inward {
                (outside, at_engine)
            } else {
                (at_engine, outside)
            };
            let points: Vec<[f32; 2]> = (0..=24)
                .map(|step| {
                    let x = step as f32 / 24.0;
                    let ease = (1.0 - (x * PI).cos()) / 2.0;
                    [x * w, from + (to - from) * ease]
                })
                .collect();
            let (color, width, dashed) = match wire {
                Wire::Live(color) => (*color, 2.0, true),
                Wire::Ready => (rest, 1.3, false),
                Wire::Off => (rest, 1.0, true),
            };
            if dashed {
                for pair in points.chunks(2) {
                    if let [a, b] = pair {
                        shape = shape.line(*a, *b, width, LineCap::Butt, color);
                    }
                }
            } else {
                shape = shape.stroke(points, width, color);
            }
        }
        shape
    })
    .a11y_hidden()
}

/// This computer in the middle, and a ring for each way computers reach it.
fn constellation(host: &Host, width: f32, height: f32) -> El {
    let t = host.t;
    let mut clients: Vec<_> = host.clients.iter().collect();
    clients.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    clients.truncate(8);
    let center = [width / 2.0, height / 2.0];
    let outer = (height / 2.0 - 40.0).min(width / 2.0 - 160.0).max(90.0);
    let inner = outer * 0.56;
    let count = clients.len().max(1) as f32;
    let nodes: Vec<([f32; 2], bool, bool)> = clients
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let angle = -PI / 4.0 + TAU * i as f32 / count;
            let radius = if on_tailscale(c) { outer } else { inner };
            let at = [
                center[0] + angle.cos() * radius,
                center[1] + angle.sin() * radius,
            ];
            (at, c.online, host.is_busy(c))
        })
        .collect();
    let (rest, green, cyan) = (t.border_strong, t.green, t.cyan);
    let sharing = host.sharing;
    let lines = nodes.clone();
    let drawing = canvas_with(move |_, _| {
        let ring = |[x, y]: [f32; 2], radius: f32| -> Vec<[f32; 2]> {
            (0..=72)
                .map(|i| {
                    let a = i as f32 / 72.0 * TAU;
                    [x + radius * a.cos(), y + radius * a.sin()]
                })
                .collect()
        };
        let mut shape = Shape::new().stroke(ring(center, outer), 1.0, rest).stroke(
            ring(center, inner),
            1.0,
            rest,
        );
        for (at, online, busy) in &lines {
            let color = match (sharing && *online, busy) {
                (true, true) => cyan,
                (true, false) => green.alpha(0.7),
                _ => rest,
            };
            shape = shape.line(
                center,
                *at,
                if *online { 1.6 } else { 1.0 },
                LineCap::Round,
                color,
            );
        }
        shape
    })
    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
    .a11y_hidden();
    let caption = |words: &'static str, radius: f32| {
        row()
            .absolute(center[0] - 60.0, center[1] - radius - 9.0)
            .w(120.0)
            .center()
            .child(
                text(words)
                    .font(font(11.0, 650.0).lh(18.0).tracking(1.0))
                    .color(t.faint)
                    .px(8.0)
                    .fill(t.bg.mix(t.surface, 0.45)),
            )
    };
    let hub_color = if sharing { t.green } else { t.border_strong };
    let hub = el()
        .absolute(center[0] - 32.0, center[1] - 32.0)
        .size(64.0, 64.0)
        .center()
        .radius(32.0)
        .fill(t.bg.mix(hub_color, 0.3))
        .border(2.0, hub_color)
        .child(icon(&icons::SERVER, 30.0).color(t.text));
    let mut stage = tile_card(t)
        .key("host-constellation-card")
        .padding(0.0)
        .h(height)
        .clip_rounded(12.0)
        .fill(t.surface.alpha(0.45))
        .child(drawing)
        .child(caption("TAILSCALE", outer))
        .child(caption("YOUR NETWORK", inner))
        .child(hub);
    for (client, (at, online, busy)) in clients.iter().zip(&nodes) {
        let tone = if *busy { t.cyan } else { t.border_strong };
        let right = at[0] >= center[0];
        stage = stage
            .child(
                el().absolute(at[0] - 19.0, at[1] - 19.0)
                    .size(38.0, 38.0)
                    .center()
                    .radius(19.0)
                    .fill(t.surface)
                    .border(if *busy { 2.0 } else { 1.0 }, tone)
                    .child(icon(&icons::LAPTOP, 18.0).color(if *online { t.text } else { t.faint }))
                    .children((*online && !*busy).then(|| {
                        dot(t.green)
                            .size(7.0, 7.0)
                            .pin(None, Some(0.0), Some(0.0), None)
                    })),
            )
            .child(
                row()
                    .key(format!("host-node-{}", client.id))
                    .absolute(
                        if right {
                            at[0] + 28.0
                        } else {
                            at[0] - 28.0 - 190.0
                        },
                        at[1] - 23.0,
                    )
                    .w(190.0)
                    .children((!right).then(|| el().grow(1.0)))
                    .child(
                        col()
                            .max_w(190.0)
                            .px(11.0)
                            .py(5.0)
                            .radius(8.0)
                            .fill(t.surface)
                            .border(1.0, tone)
                            .child(
                                text(client.name.clone())
                                    .font(font(14.0, 620.0).lh(18.0))
                                    .color(if *online { t.text } else { t.muted })
                                    .truncate(),
                            )
                            .child(
                                text(host.status(client))
                                    .font(font(12.5, 420.0).lh(17.0))
                                    .color(if *busy { t.cyan } else { t.muted })
                                    .truncate(),
                            ),
                    ),
            );
    }
    stage.child(
        row()
            .pin(None, None, Some(16.0), Some(12.0))
            .gap(7.0)
            .center_y()
            .child(dot(t.cyan).size(6.0, 6.0))
            .child(quiet(t, "audio in").w(56.0).nowrap())
            .child(dot(t.green).size(6.0, 6.0))
            .child(quiet(t, "text back").w(60.0).nowrap()),
    )
}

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
