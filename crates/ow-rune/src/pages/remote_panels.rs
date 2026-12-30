//! Native Rune UI parity for Remote Engine:
//! - `overlay_modal`: RemotePairModal (LAN/Tailscale discovery, manual address + 6-digit code,
//!   SAS verification, PairingRecovery, Invite link read/accept, standalone incoming approval,
//!   Rename computer, Host Save Folder editor, Recover Host Records, MCP Grant picker,
//!   Paired Meeting reader, and Host Models & Runtimes manager).
//! - `settings_extra_cards`: Rich cards mounted inside Settings → Remote Engine covering
//!   Remote Routes & Jobs, Paired Engine Controls, Host Models summary, Paired Records browser,
//!   Record Transfer, Remote Sharing & Invites, Session Grants, Host Storage & Folders, and
//!   Recover Host Records.

use crate::app_models::WindowMode;
use crate::icons;
use crate::state::{AppState, ToastTone};
use crate::state_remote::{
    HostFolderEditorState, HostModelConfirmAction, HostModelConfirmOp, PairModalTab,
    RemoteHostPrefsPatch, RenameModalState, dependency_state_label, device_display_name,
    engine_display_name, evaluate_host_model, family_display_name, format_bytes, format_hours,
    format_remaining_iso, format_sas_spaced, format_short_fingerprint, host_service_label,
    job_warning, parse_qr_svg_runs,
};
use crate::theme::{Theme, font};
use crate::widgets::{
    badge, card, danger_button, divider, empty_state, fmt_duration_ms, fmt_thousands, icon_button,
    modal_shell, pill_button, ref_chip, scroll_area, section_label, short_timestamp,
    single_line_input, switch,
};
use ow_app::phase8_dtos::{RemotePairingSave, RemotePendingApproval};
use ow_core::host_jobs::{HostJob, RouteChange};
use ow_core::host_records::HostedKind;
use ow_remote::backend::RemoteActivity;
use ow_remote::controls::{Changes, ControlRequest, EngineControls};
use ow_remote::host_folders::{ComputerFolder, HostFolderChange};
use ow_remote::models::{Job as HostModelJob, Model, ModelCatalog, ModelRequest};
use ow_remote::wire::HostModelInfo;
use rune::{
    Color, El, LineCap, ScrollSpec, Shape, TextEdit, Tx, canvas_with, col, el, icon, row, text,
};

// ---------------------------------------------------------------------------
// Shared GPU Visuals: RemoteLinkWire & QR Code Canvas
// ---------------------------------------------------------------------------

/// GPU-rendered `RemoteLinkWire` pulse bar (mirrors `RemoteLinkWire.tsx`).
#[must_use]
pub fn remote_link_wire(
    t: &Theme,
    key: &str,
    connected: bool,
    connecting: bool,
    activity: RemoteActivity,
    beat: u64,
    phase: f32,
) -> El {
    let base_color = if connected {
        t.green.alpha(0.32)
    } else if connecting {
        t.amber.alpha(0.35)
    } else {
        t.border_strong.alpha(0.65)
    };
    let active_color = if connected {
        if activity.waiting_for_room {
            t.amber
        } else if activity.busy {
            t.accent
        } else {
            t.green
        }
    } else if connecting {
        t.amber
    } else {
        t.muted
    };
    let accent = t.accent_soft;
    let busy = activity.busy;
    let replies = activity.replies;

    canvas_with(move |[cw, ch], _| {
        let mut sh = Shape::new();
        let cy = ch * 0.5;
        let pad = 8.0_f32;
        let x0 = pad;
        let x1 = (cw - pad).max(x0 + 4.0);
        let span = x1 - x0;

        // Track rail
        sh = sh.line([x0, cy], [x1, cy], 2.5, LineCap::Round, base_color);

        // Endpoint caps
        sh = sh
            .rounded_rect([x0 - 3.5, cy - 3.5, 7.0, 7.0], 3.5, active_color)
            .rounded_rect([x1 - 3.5, cy - 3.5, 7.0, 7.0], 3.5, active_color);

        if connected {
            // Subtle continuous carrier glow
            let p = ((phase + (beat % 10) as f32 * 0.1) % 1.0).clamp(0.0, 1.0);
            let px = x0 + span * p;
            sh = sh
                .rounded_rect(
                    [px - 14.0, cy - 3.0, 28.0, 6.0],
                    3.0,
                    active_color.alpha(0.45),
                )
                .rounded_rect([px - 5.0, cy - 2.5, 10.0, 5.0], 2.5, active_color);

            if busy {
                // Dual outbound request pulses
                let p2 = (p + 0.5) % 1.0;
                let px2 = x0 + span * p2;
                sh = sh.rounded_rect([px2 - 9.0, cy - 3.5, 18.0, 7.0], 3.5, accent);
            } else if replies > 0 {
                // Return confirmation tick moving right -> left
                let ret_p = 1.0 - ((phase * 0.75 + (replies % 7) as f32 * 0.14) % 1.0);
                let rx = x0 + span * ret_p;
                sh = sh.rounded_rect(
                    [rx - 6.0, cy - 2.5, 12.0, 5.0],
                    2.5,
                    active_color.alpha(0.85),
                );
            }
        } else if connecting {
            // Three travelling probe dots
            for i in 0..3 {
                let frac = ((phase + i as f32 * 0.33) % 1.0).clamp(0.05, 0.95);
                let dx = x0 + span * frac;
                sh = sh.rounded_rect([dx - 3.0, cy - 3.0, 6.0, 6.0], 3.0, active_color);
            }
        } else {
            // Offline dashed breaks
            let segs = 6usize;
            for i in 0..segs {
                let sx = x0 + span * (i as f32 + 0.5) / segs as f32;
                sh = sh.rounded_rect([sx - 2.0, cy - 1.5, 4.0, 3.0], 1.5, base_color);
            }
        }
        sh
    })
    .key(key.to_string())
    .w_full()
    .h(18.0)
    .a11y_hidden()
}

/// GPU-rendered scannable QR code canvas parsed directly from `ow_remote::qr::svg`.
#[must_use]
pub fn qr_code_canvas(key: &str, qr_svg: &str, size: f32) -> El {
    let parsed = parse_qr_svg_runs(qr_svg);
    el().key(key.to_string())
        .size(size, size)
        .radius(10.0)
        .fill(Color::WHITE)
        .padding(4.0)
        .child(
            canvas_with(move |[cw, ch], _| {
                let mut sh = Shape::new().rounded_rect([0.0, 0.0, cw, ch], 6.0, Color::WHITE);
                if let Some(qr) = &parsed {
                    let dim = cw.min(ch);
                    let cell = dim / qr.side;
                    let ox = (cw - dim) * 0.5;
                    let oy = (ch - dim) * 0.5;
                    let ink = Color::srgb(0x0f172a);
                    for &[x, y, w] in &qr.runs {
                        sh = sh.rect([ox + x * cell, oy + y * cell, w * cell, cell], ink);
                    }
                }
                sh
            })
            .w_full()
            .h_full()
            .a11y_hidden(),
        )
}

fn progress_bar(t: &Theme, key: &str, frac: f32, fill_color: Color) -> El {
    let f = frac.clamp(0.0, 1.0);
    let rem = (1.0 - f).max(0.0001);
    row()
        .key(key.to_string())
        .w_full()
        .h(7.0)
        .radius(4.0)
        .fill(t.field)
        .border(1.0, t.border)
        .child(
            el().grow(f.max(0.0001))
                .h_full()
                .radius(3.0)
                .fill(fill_color),
        )
        .child(el().grow(rem).h_full())
}

// ---------------------------------------------------------------------------
// Public Overlay Modal Entrypoint (hooked into shell.rs AND pages/host.rs)
// ---------------------------------------------------------------------------

#[must_use]
pub fn overlay_modal(s: &AppState, t: &Theme, size: [f32; 2]) -> Option<El> {
    if let Some(confirm) = &s.rem_deep.model_confirm {
        return Some(host_model_confirm_modal(t, confirm, size));
    }
    if let Some(rename) = &s.rem_deep.rename_modal {
        return Some(rename_computer_modal(s, t, rename, size));
    }
    if let Some((raw_link, preview)) = &s.rem_deep.invite_preview {
        return Some(invite_preview_modal(s, t, raw_link, preview, size));
    }
    if let Some(ed) = &s.rem_deep.folder_editor {
        return Some(host_folder_editor_modal(s, t, ed, size));
    }
    if s.rem_deep.recover_modal.open {
        return Some(recover_host_records_modal(s, t, size));
    }
    if let Some(peer_id) = &s.rem_deep.mcp_grant_modal_peer {
        return Some(mcp_grant_modal(s, t, peer_id, size));
    }
    if let Some(meeting) = &s.rem_deep.viewing_paired_meeting {
        return Some(paired_meeting_modal(s, t, meeting, size));
    }
    if s.rem_deep.host_models_open {
        return Some(host_models_modal(s, t, size));
    }
    if s.remote_extra.pair_modal_open {
        return Some(remote_pair_modal(s, t, size));
    }
    // Standalone incoming SAS pairing approval modal when Host Dashboard & Pair Modal aren't open.
    if s.window_mode != WindowMode::Host {
        let approval = s.rem_deep.live_pending_approval.as_ref().or_else(|| {
            s.remote_status
                .as_ref()
                .and_then(|r| r.pending_approval.as_ref())
        });
        if let Some(req) = approval {
            return Some(standalone_approval_modal(s, t, req, size));
        }
    }
    None
}

/// Dismiss the top-most Remote Engine overlay modal (returns `true` if one was closed).
pub fn dismiss_top_overlay(s: &mut AppState) -> bool {
    if s.rem_deep.model_confirm.is_some() {
        s.rem_deep.model_confirm = None;
        return true;
    }
    if s.rem_deep.rename_modal.is_some() {
        s.rem_deep.rename_modal = None;
        return true;
    }
    if s.rem_deep.invite_preview.is_some() {
        s.rem_deep.invite_preview = None;
        return true;
    }
    if s.rem_deep.folder_editor.is_some() {
        s.rem_deep.folder_editor = None;
        return true;
    }
    if s.rem_deep.recover_modal.open {
        s.rem_deep.recover_modal.open = false;
        return true;
    }
    if s.rem_deep.mcp_grant_modal_peer.is_some() {
        s.rem_deep.mcp_grant_modal_peer = None;
        return true;
    }
    if s.rem_deep.viewing_paired_meeting.is_some() {
        s.rem_deep.viewing_paired_meeting = None;
        return true;
    }
    if s.rem_deep.host_models_open {
        s.rem_deep.host_models_open = false;
        return true;
    }
    if s.remote_extra.pair_modal_open {
        s.remote_extra.pair_modal_open = false;
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Public Settings Remote Tab Extra Cards Entrypoint
// ---------------------------------------------------------------------------

#[must_use]
pub fn settings_extra_cards(s: &AppState, t: &Theme) -> Option<El> {
    let rs = s.remote_status.as_ref();
    let paired_host = rs
        .and_then(|r| r.paired_host_name.clone())
        .or_else(|| s.settings.remote_paired_host.clone());
    let has_paired = paired_host.is_some();
    let hosting = rs.is_some_and(|r| r.host_mode_enabled);

    let mut stack = col()
        .key("remote-settings-extra-cards")
        .w_full()
        .gap(14.0)
        .child(quick_actions_and_tailnet_card(s, t, has_paired));

    if let Some(save) = rs.and_then(|r| r.pending_pairing_save.as_ref()) {
        stack = stack.child(pairing_recovery_card(
            s,
            t,
            "set-pair-rec",
            save,
            paired_host.as_deref(),
        ));
    }

    stack = stack.child(use_invite_card(s, t, "set-use-invite"));

    if let Some(host_name) = paired_host.as_deref() {
        stack = stack
            .child(remote_routes_card(s, t, host_name))
            .child(paired_engine_controls_card(s, t, host_name))
            .child(paired_records_and_transfer_card(s, t, host_name));
    }

    stack = stack
        .child(remote_sharing_and_clients_card(s, t, hosting))
        .child(host_storage_and_folders_section(s, t, "set-host"));

    Some(stack)
}

// ---------------------------------------------------------------------------
// Shared Reusable Sections (Invites, Pending Approval, Pairing Recovery, Host Storage)
// ---------------------------------------------------------------------------

#[must_use]
pub fn pending_approval_banner(
    t: &Theme,
    key_prefix: &str,
    approval: &RemotePendingApproval,
    busy: bool,
) -> El {
    let req_allow = approval.request_id.clone();
    let req_deny = approval.request_id.clone();
    col()
        .key(format!("{key_prefix}-approval-{}", approval.request_id))
        .w_full()
        .padding(14.0)
        .gap(10.0)
        .radius(12.0)
        .fill(t.amber_wash)
        .border(1.0, t.amber.alpha(0.6))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon(&icons::SHIELD, 16.0).color(t.amber_text))
                        .child(
                            text(format!(
                                "Incoming pair request from {}",
                                approval.client_name
                            ))
                            .font(font(13.5, 650.0))
                            .color(t.text),
                        ),
                )
                .child(badge(
                    format_remaining_iso(Some(&approval.expires_at)),
                    t.amber_text,
                    t.surface,
                )),
        )
        .child(
            row()
                .w_full()
                .center()
                .py(6.0)
                .radius(9.0)
                .fill(t.surface)
                .border(1.0, t.border)
                .child(
                    text(format_sas_spaced(&approval.sas_code))
                        .font(font(26.0, 750.0))
                        .color(t.accent_soft)
                        .selectable(true),
                ),
        )
        .child(
            text(format!(
                "From {}. Approve only if this 6-digit code matches the requesting computer.",
                approval.client_address
            ))
            .font(font(12.0, 430.0))
            .color(t.body)
            .wrap()
            .w_full(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    danger_button(
                        t,
                        format!("{key_prefix}-deny-{}", approval.request_id),
                        "Deny",
                        Some(&icons::X),
                    )
                    .on_press(move |s: &mut AppState| {
                        if busy {
                            return;
                        }
                        s.rem_deep.host_busy = true;
                        if let Some(b) = s.backend.clone() {
                            b.respond_remote_pair_approval(req_deny.clone(), false);
                        } else {
                            s.rem_deep.live_pending_approval = None;
                            s.rem_deep.host_busy = false;
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        format!("{key_prefix}-allow-{}", approval.request_id),
                        if busy {
                            "Approving…"
                        } else {
                            "Allow Pairing"
                        },
                        Some(&icons::CHECK),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        if busy {
                            return;
                        }
                        s.rem_deep.host_busy = true;
                        if let Some(b) = s.backend.clone() {
                            b.respond_remote_pair_approval(req_allow.clone(), true);
                        } else {
                            s.rem_deep.live_pending_approval = None;
                            s.rem_deep.host_busy = false;
                        }
                    }),
                ),
        )
}

#[must_use]
pub fn invite_card_body(s: &AppState, t: &Theme, key_prefix: &str, hosting: bool) -> El {
    let invite = s.rem_deep.invite.as_ref();
    let invite_busy = s.rem_deep.invite_busy;

    let invite_action = if invite.is_some() {
        pill_button(
            t,
            format!("{key_prefix}-inv-end"),
            "End invite",
            Some(&icons::X),
            false,
        )
        .on_press(|s: &mut AppState| {
            if let Some(b) = s.backend.clone() {
                b.close_remote_invite();
            } else {
                s.rem_deep.invite = None;
            }
        })
    } else {
        pill_button(
            t,
            format!("{key_prefix}-inv-open"),
            if invite_busy {
                "Creating…"
            } else {
                "Create invite"
            },
            Some(&icons::EXTERNAL_LINK),
            hosting,
        )
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if !hosting {
                s.toast("Turn on Host sharing first", ToastTone::Warning, tx);
                return;
            }
            if s.rem_deep.invite_busy {
                return;
            }
            s.rem_deep.invite_busy = true;
            if let Some(b) = s.backend.clone() {
                b.open_remote_invite();
            } else {
                s.rem_deep.invite_busy = false;
                s.toast("Unavailable in offline demo", ToastTone::Info, tx);
            }
        })
    };

    let mut box_el = col()
        .key(format!("{key_prefix}-invite-box"))
        .w_full()
        .padding(12.0)
        .gap(10.0)
        .radius(11.0)
        .fill(t.field)
        .border(1.0, t.border)
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(
                    col()
                        .w_full()
                        .gap(3.0)
                        .child(
                            row()
                                .w_full()
                                .gap(6.0)
                                .center_y()
                                .child(icon(&icons::SCAN, 14.0).color(t.accent_soft))
                                .child(
                                    text("Invite a computer (Web page + QR + Link)")
                                        .font(font(13.0, 620.0))
                                        .color(t.text)
                                        .wrap()
                                        .grow(1.0)
                                        .min_w(0.0),
                                ),
                        )
                        .child(
                            text("Opens a temporary 15-minute page on your network that pairs one computer.")
                                .font(font(11.5, 420.0))
                                .color(t.muted)
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(row().w_full().flex_wrap().gap(6.0).child(invite_action)),
        );

    if let Some(inv) = invite {
        let page_copy = inv.page.clone();
        let link_copy = inv.link.clone();
        let code_copy = inv.code.clone();
        let copy_page_key = format!("{key_prefix}-inv-page");
        let copy_link_key = format!("{key_prefix}-inv-link");
        let mut details = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(6.0)
            .child(
                text("Open this address on the other computer, scan the QR code, or paste the invite link:")
                    .font(font(12.0, 440.0))
                    .color(t.body)
                    .wrap()
                    .w_full(),
            )
            .child(
                text(inv.page.clone())
                    .font(font(12.5, 600.0))
                    .color(t.accent_soft)
                    .selectable(true)
                    .wrap()
                    .w_full(),
            )
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(badge(
                        format!("Code {}", format_sas_spaced(&code_copy)),
                        t.accent_soft,
                        t.tint,
                    ))
                    .child(badge(
                        format_remaining_iso(Some(&inv.expires_at)),
                        t.amber_text,
                        t.amber_wash,
                    )),
            )
            .child(
                row()
                    .gap(6.0)
                    .child(
                        pill_button(
                            t,
                            format!("{key_prefix}-copy-page"),
                            "Copy page address",
                            Some(&icons::COPY),
                            false,
                        )
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.copy_text(copy_page_key.clone(), page_copy.clone(), tx);
                        }),
                    )
                    .child(
                        pill_button(
                            t,
                            format!("{key_prefix}-copy-link"),
                            "Copy invite link",
                            Some(&icons::SEND),
                            true,
                        )
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.copy_text(copy_link_key.clone(), link_copy.clone(), tx);
                        }),
                    ),
            );
        if !inv.link.is_empty() {
            details = details.child(
                text(inv.link.clone())
                    .font(font(11.0, 420.0))
                    .color(t.faint)
                    .truncate()
                    .w_full()
                    .selectable(true),
            );
        }

        let mut content = row().w_full().gap(14.0).center_y();
        if !inv.qr.is_empty() {
            content = content.child(qr_code_canvas(
                &format!("{key_prefix}-qr-canvas"),
                &inv.qr,
                118.0,
            ));
        }
        content = content.child(details);
        box_el = box_el.child(content);
    }

    box_el
}

fn pairing_recovery_card(
    s: &AppState,
    t: &Theme,
    key_prefix: &str,
    save: &RemotePairingSave,
    current_host: Option<&str>,
) -> El {
    let save_retry = save.clone();
    let save_discard = save.clone();
    let busy = s.rem_deep.pair_save_busy;

    let mut c = card(t)
        .key(format!("{key_prefix}-save-rec"))
        .fill(t.amber_wash)
        .border(1.0, t.amber.alpha(0.55))
        .gap(8.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(icon(&icons::KEY, 15.0).color(t.amber_text))
                .child(
                    text(format!("Finish pairing with {}", save.host_name))
                        .font(font(13.5, 650.0))
                        .color(t.text),
                ),
        )
        .child(
            text(format!("{} · {}", save.address, save.fingerprint))
                .font(font(11.5, 500.0))
                .color(t.muted),
        )
        .child(
            text("The host approved this computer, but the credential store could not save the key yet. Unlock your keychain/keyring and retry here.")
                .font(font(12.0, 420.0))
                .color(t.body)
                .wrap()
                .w_full(),
        );
    if let Some(cur) = current_host {
        c = c.child(
            text(format!(
                "Saving this key will replace your pairing with {cur}."
            ))
            .font(font(12.0, 520.0))
            .color(t.amber_text),
        );
    }
    if let Some(err) = &s.rem_deep.pair_save_error {
        c = c.child(
            text(err.clone())
                .font(font(12.0, 520.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }
    c.child(
        row()
            .gap(8.0)
            .child(
                pill_button(
                    t,
                    format!("{key_prefix}-retry-save"),
                    if busy {
                        "Saving…"
                    } else {
                        "Retry saving key"
                    },
                    Some(&icons::CHECK),
                    true,
                )
                .on_press(move |s: &mut AppState| {
                    if s.rem_deep.pair_save_busy {
                        return;
                    }
                    s.rem_deep.pair_save_busy = true;
                    if let Some(b) = s.backend.clone() {
                        b.resolve_pairing_save(save_retry.clone(), true);
                    }
                }),
            )
            .child(
                danger_button(
                    t,
                    format!("{key_prefix}-discard-save"),
                    "Discard key",
                    Some(&icons::TRASH),
                )
                .on_press(move |s: &mut AppState| {
                    if s.rem_deep.pair_save_busy {
                        return;
                    }
                    s.rem_deep.pair_save_busy = true;
                    if let Some(b) = s.backend.clone() {
                        b.resolve_pairing_save(save_discard.clone(), false);
                    }
                }),
            ),
    )
}

fn use_invite_card(s: &AppState, t: &Theme, key_prefix: &str) -> El {
    let has_text = !s.rem_deep.invite_paste_input.text.trim().is_empty();
    card(t)
        .key(format!("{key_prefix}-card"))
        .gap(8.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(icon(&icons::SEND, 14.0).color(t.accent_soft))
                .child(section_label(t, "USE AN INVITE LINK")),
        )
        .child(
            text("Paste an invite link copied from another OpenWhisper computer (openwhisper://pair…).")
                .font(font(12.0, 420.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        format!("{key_prefix}-input"),
                        "openwhisper://pair…",
                        &s.rem_deep.invite_paste_input,
                        |s| &mut s.rem_deep.invite_paste_input,
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(
                        t,
                        format!("{key_prefix}-read"),
                        "Continue",
                        Some(&icons::CHEVRON_RIGHT),
                        has_text,
                    )
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        let raw = s.rem_deep.invite_paste_input.text.trim().to_string();
                        if raw.is_empty() {
                            s.toast("Paste an invite link first", ToastTone::Warning, tx);
                            return;
                        }
                        if let Some(b) = s.backend.clone() {
                            b.read_remote_invite(raw);
                        } else {
                            s.toast("Invite parsing requires live backend", ToastTone::Info, tx);
                        }
                    }),
                ),
        )
}

/// Host Storage Limits, Save Folders & Recover Host Records card (used in Settings AND Host Dashboard).
#[must_use]
pub fn host_storage_and_folders_section(s: &AppState, t: &Theme, key_prefix: &str) -> El {
    let folders_state = s.rem_deep.host_folders.as_ref();
    let prefs = &s.rem_deep.host_prefs;
    let keep_records = prefs.keep_records;
    let total_bytes: u64 = folders_state
        .map(|f| f.computers.iter().map(|c| c.bytes).sum())
        .or_else(|| {
            s.rem_deep
                .host_storage
                .as_ref()
                .map(|st| st.iter().map(|x| x.bytes).sum())
        })
        .unwrap_or(0);
    let main_path = folders_state
        .map(|f| {
            if f.main.is_empty() {
                "Default folders".to_string()
            } else {
                f.main.clone()
            }
        })
        .unwrap_or_else(|| "Click Refresh to inspect folders".into());
    let has_main_custom = folders_state.is_some_and(|f| !f.main.is_empty());

    let mut c = card(t)
        .key(format!("{key_prefix}-storage-card"))
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon(&icons::HARD_DRIVE, 15.0).color(t.amber_text))
                        .child(section_label(t, "HOST STORAGE & SAVE FOLDERS"))
                        .child(badge(format_bytes(total_bytes), t.muted, t.field)),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(
                            pill_button(
                                t,
                                format!("{key_prefix}-folders-refresh"),
                                if s.rem_deep.host_folders_loading {
                                    "Loading…"
                                } else {
                                    "Refresh"
                                },
                                Some(&icons::REFRESH),
                                false,
                            )
                            .on_press(|s: &mut AppState| {
                                s.rem_deep.host_folders_loading = true;
                                s.rem_deep.host_storage_loading = true;
                                if let Some(b) = s.backend.clone() {
                                    b.get_host_folders();
                                    b.get_host_storage();
                                    b.load_remote_host_prefs();
                                }
                            }),
                        )
                        .child(
                            pill_button(
                                t,
                                format!("{key_prefix}-recover-open"),
                                "Recover Records…",
                                Some(&icons::HISTORY),
                                false,
                            )
                            .on_press(|s: &mut AppState| {
                                s.rem_deep.recover_modal.open = true;
                                s.rem_deep.recover_modal.error = None;
                                s.rem_deep.recover_modal.owner_id = None;
                                s.rem_deep.recover_modal.device_id = None;
                                if let Some(b) = s.backend.clone() {
                                    s.rem_deep.host_folders_loading = true;
                                    b.get_host_folders();
                                }
                            }),
                        ),
                ),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("Keep records from paired computers")
                                .font(font(13.0, 560.0))
                                .color(t.text),
                        )
                        .child(
                            text("Allow paired computers to store dictations, meetings, and walkthroughs here. Set 0 GB for unlimited.")
                                .font(font(11.5, 420.0))
                                .color(t.muted)
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(switch(
                    t,
                    format!("{key_prefix}-keep-rec-sw"),
                    "Keep records from paired computers",
                    keep_records,
                    move |s, _| {
                        s.rem_deep.host_prefs.keep_records = !keep_records;
                        if let Some(b) = s.backend.clone() {
                            b.patch_remote_host_prefs(RemoteHostPrefsPatch {
                                keep_records: Some(!keep_records),
                                ..Default::default()
                            });
                        }
                    },
                )),
        );

    if keep_records || total_bytes > 0 {
        c = c.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            text("All computers limit (GB, 0 = unlimited)")
                                .font(font(11.5, 500.0))
                                .color(t.muted),
                        )
                        .child(single_line_input(
                            t,
                            format!("{key_prefix}-max-gb"),
                            "0",
                            &s.rem_deep.host_max_gb_input,
                            |s| &mut s.rem_deep.host_max_gb_input,
                        )),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            text("Each computer limit (GB)")
                                .font(font(11.5, 500.0))
                                .color(t.muted),
                        )
                        .child(single_line_input(
                            t,
                            format!("{key_prefix}-client-gb"),
                            "0",
                            &s.rem_deep.host_client_gb_input,
                            |s| &mut s.rem_deep.host_client_gb_input,
                        )),
                )
                .child(
                    pill_button(
                        t,
                        format!("{key_prefix}-save-limits"),
                        "Save Limits",
                        Some(&icons::SAVE),
                        false,
                    )
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        let total_gb = s
                            .rem_deep
                            .host_max_gb_input
                            .text
                            .trim()
                            .parse::<u32>()
                            .unwrap_or(0);
                        let per_gb = s
                            .rem_deep
                            .host_client_gb_input
                            .text
                            .trim()
                            .parse::<u32>()
                            .unwrap_or(0);
                        if let Some(b) = s.backend.clone() {
                            b.patch_remote_host_prefs(RemoteHostPrefsPatch {
                                max_storage_gb: Some(total_gb),
                                max_client_storage_gb: Some(per_gb),
                                ..Default::default()
                            });
                            s.toast("Saved host storage limits", ToastTone::Success, tx);
                        }
                    }),
                ),
        );
    }

    c = c.child(divider(t));

    // Main Host Folder row
    let main_affected_count: usize = folders_state
        .map(|f| {
            f.computers
                .iter()
                .filter(|comp| !comp.custom)
                .map(|comp| comp.records)
                .sum()
        })
        .unwrap_or(0);
    let main_affected_bytes: u64 = folders_state
        .map(|f| {
            f.computers
                .iter()
                .filter(|comp| !comp.custom)
                .map(|comp| comp.bytes)
                .sum()
        })
        .unwrap_or(0);
    let cur_main_for_edit = folders_state.map(|f| f.main.clone()).unwrap_or_default();

    let mut main_actions = row().gap(6.0).child(
        pill_button(
            t,
            format!("{key_prefix}-main-folder-chg"),
            "Change…",
            Some(&icons::FOLDER),
            false,
        )
        .on_press(move |s: &mut AppState| {
            s.rem_deep.folder_path_input = TextEdit::new(&cur_main_for_edit);
            s.rem_deep.folder_editor = Some(HostFolderEditorState {
                device_id: None,
                computer_name: "Main host folder".into(),
                reset: false,
                affected_records: main_affected_count,
                affected_bytes: main_affected_bytes,
                busy: false,
                error: None,
            });
        }),
    );
    if has_main_custom {
        main_actions = main_actions.child(
            pill_button(
                t,
                format!("{key_prefix}-main-folder-rst"),
                "Use default",
                None,
                false,
            )
            .on_press(move |s: &mut AppState| {
                s.rem_deep.folder_path_input = TextEdit::new("");
                s.rem_deep.folder_editor = Some(HostFolderEditorState {
                    device_id: None,
                    computer_name: "Main host folder".into(),
                    reset: true,
                    affected_records: main_affected_count,
                    affected_bytes: main_affected_bytes,
                    busy: false,
                    error: None,
                });
            }),
        );
    }

    c = c.child(
        row()
            .key(format!("{key_prefix}-main-folder-row"))
            .w_full()
            .padding(10.0)
            .radius(9.0)
            .fill(t.field)
            .border(1.0, t.border)
            .center_y()
            .justify_between()
            .gap(8.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text("Main host folder")
                            .font(font(13.0, 620.0))
                            .color(t.text),
                    )
                    .child(
                        text(main_path)
                            .font(font(11.5, 420.0))
                            .color(t.muted)
                            .truncate()
                            .w_full()
                            .selectable(true),
                    ),
            )
            .child(main_actions),
    );

    // Per-computer folder & storage rows
    if let Some(fstate) = folders_state {
        if fstate.computers.is_empty() {
            c = c.child(
                text("Paired computers and stored records will appear here once connected.")
                    .font(font(12.0, 420.0))
                    .color(t.muted),
            );
        } else {
            for comp in &fstate.computers {
                c = c.child(computer_folder_row(
                    s,
                    t,
                    key_prefix,
                    comp,
                    !fstate.main.is_empty(),
                    &fstate.computers,
                ));
            }
        }
    } else if let Some(storage_rows) = &s.rem_deep.host_storage {
        for st in storage_rows {
            let del_id = st.device_id.clone();
            let del_name = st.name.clone();
            let del_cnt = st.records;
            c = c.child(
                row()
                    .key(format!("{key_prefix}-st-{}", st.device_id))
                    .w_full()
                    .padding(10.0)
                    .radius(9.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .center_y()
                    .justify_between()
                    .child(
                        col()
                            .gap(2.0)
                            .child(text(st.name.clone()).font(font(13.0, 600.0)).color(t.text))
                            .child(
                                text(format!(
                                    "{} records · {}",
                                    st.records,
                                    format_bytes(st.bytes)
                                ))
                                .font(font(11.5, 420.0))
                                .color(t.muted),
                            ),
                    )
                    .child(
                        danger_button(
                            t,
                            format!("{key_prefix}-st-del-{}", st.device_id),
                            "Delete",
                            Some(&icons::TRASH),
                        )
                        .on_press(move |s: &mut AppState| {
                            s.rem_deep.delete_storage_confirm =
                                Some((del_id.clone(), del_name.clone(), del_cnt));
                        }),
                    ),
            );
        }
    }

    if let Some((dev_id, dev_name, rec_count)) = &s.rem_deep.delete_storage_confirm {
        let confirm_id = dev_id.clone();
        c = c.child(
            row()
                .key(format!("{key_prefix}-del-st-confirm"))
                .w_full()
                .padding(10.0)
                .radius(9.0)
                .fill(t.red_wash)
                .border(1.0, t.red.alpha(0.5))
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(
                    text(format!(
                        "Delete all {rec_count} stored records from {dev_name}? This cannot be undone."
                    ))
                    .font(font(12.0, 540.0))
                    .color(t.red_text)
                    .wrap()
                    .grow(1.0),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(
                            pill_button(
                                t,
                                format!("{key_prefix}-del-st-cancel"),
                                "Cancel",
                                None,
                                false,
                            )
                            .on_press(|s: &mut AppState| {
                                s.rem_deep.delete_storage_confirm = None;
                            }),
                        )
                        .child(
                            danger_button(
                                t,
                                format!("{key_prefix}-del-st-go"),
                                "Confirm Delete",
                                Some(&icons::TRASH),
                            )
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.delete_host_storage(confirm_id.clone());
                                }
                            }),
                        ),
                ),
        );
    }

    if let Some(notice) = &s.rem_deep.recover_modal.notice {
        c = c.child(
            text(notice.clone())
                .font(font(12.0, 500.0))
                .color(t.green_text)
                .wrap()
                .w_full(),
        );
    }

    c
}

fn computer_folder_row(
    _s: &AppState,
    t: &Theme,
    key_prefix: &str,
    comp: &ComputerFolder,
    has_main: bool,
    all: &[ComputerFolder],
) -> El {
    let badge_lbl = if comp.custom {
        "Custom"
    } else if has_main {
        "Main"
    } else {
        "Default"
    };
    let mut meta = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(
                    text(comp.name.clone())
                        .font(font(13.0, 620.0))
                        .color(t.text),
                )
                .child(badge(
                    badge_lbl,
                    if comp.custom { t.accent_soft } else { t.muted },
                    if comp.custom { t.tint } else { t.surface },
                )),
        )
        .child(
            text(format!(
                "{} record{} · {}",
                comp.records,
                if comp.records == 1 { "" } else { "s" },
                format_bytes(comp.bytes)
            ))
            .font(font(11.5, 420.0))
            .color(t.muted),
        );
    if !comp.paired {
        let short_id: String = comp.device_id.chars().take(8).collect();
        let status_note = match &comp.assigned_to {
            Some(target_id) => {
                let target_name = all
                    .iter()
                    .find(|c| &c.device_id == target_id)
                    .map(|c| c.name.as_str())
                    .unwrap_or(target_id.as_str());
                format!("{short_id} · Access granted to {target_name}")
            }
            None => format!("{short_id} · Unpaired"),
        };
        meta = meta.child(
            text(status_note)
                .font(font(11.0, 500.0))
                .color(t.amber_text),
        );
    }
    if !comp.folder.is_empty() {
        meta = meta.child(
            text(comp.folder.clone())
                .font(font(11.0, 420.0))
                .color(t.faint)
                .truncate()
                .w_full()
                .selectable(true),
        );
    }

    let edit_id = comp.device_id.clone();
    let edit_name = comp.name.clone();
    let edit_path = if comp.custom {
        comp.folder.clone()
    } else {
        String::new()
    };
    let edit_recs = comp.records;
    let edit_bytes = comp.bytes;

    let mut actions = row().gap(6.0).child(
        pill_button(
            t,
            format!("{key_prefix}-cf-chg-{}", comp.device_id),
            "Change…",
            Some(&icons::FOLDER),
            false,
        )
        .on_press(move |s: &mut AppState| {
            s.rem_deep.folder_path_input = TextEdit::new(&edit_path);
            s.rem_deep.folder_editor = Some(HostFolderEditorState {
                device_id: Some(edit_id.clone()),
                computer_name: edit_name.clone(),
                reset: false,
                affected_records: edit_recs,
                affected_bytes: edit_bytes,
                busy: false,
                error: None,
            });
        }),
    );

    if comp.custom {
        let rst_id = comp.device_id.clone();
        let rst_name = comp.name.clone();
        actions = actions.child(
            pill_button(
                t,
                format!("{key_prefix}-cf-rst-{}", comp.device_id),
                "Use default",
                None,
                false,
            )
            .on_press(move |s: &mut AppState| {
                s.rem_deep.folder_path_input = TextEdit::new("");
                s.rem_deep.folder_editor = Some(HostFolderEditorState {
                    device_id: Some(rst_id.clone()),
                    computer_name: rst_name.clone(),
                    reset: true,
                    affected_records: edit_recs,
                    affected_bytes: edit_bytes,
                    busy: false,
                    error: None,
                });
            }),
        );
    }

    if comp.records > 0 {
        let del_id = comp.device_id.clone();
        let del_name = comp.name.clone();
        actions = actions.child(
            danger_button(
                t,
                format!("{key_prefix}-cf-del-{}", comp.device_id),
                "Delete",
                Some(&icons::TRASH),
            )
            .on_press(move |s: &mut AppState| {
                s.rem_deep.delete_storage_confirm =
                    Some((del_id.clone(), del_name.clone(), edit_recs));
            }),
        );
    }

    row()
        .key(format!("{key_prefix}-cf-{}", comp.device_id))
        .w_full()
        .padding(10.0)
        .radius(9.0)
        .fill(t.field)
        .border(1.0, t.border)
        .center_y()
        .justify_between()
        .gap(8.0)
        .child(meta)
        .child(actions)
}

// ---------------------------------------------------------------------------
// Settings Extra Cards Implementation
// ---------------------------------------------------------------------------

fn quick_actions_and_tailnet_card(s: &AppState, t: &Theme, has_paired: bool) -> El {
    let tailnet = s.rem_deep.tailnet.as_ref();
    let on_tailnet = tailnet.is_some_and(|tn| tn.state == "running" && tn.address.is_some());
    let tailnet_summary = match tailnet {
        Some(tn) if tn.state == "running" => format!(
            "Tailscale connected: {} ({})",
            if tn.name.is_empty() {
                "this computer"
            } else {
                &tn.name
            },
            tn.address.as_deref().unwrap_or("active")
        ),
        Some(tn) => format!("Tailscale status: {}", tn.state),
        None => "Check Tailscale status to pair computers securely away from home.".into(),
    };

    card(t)
        .key("remote-quick-actions-card")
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
                        .child(
                            pill_button(
                                t,
                                "set-open-pair-modal",
                                "Pair / Manage Remote Host…",
                                Some(&icons::WIFI),
                                true,
                            )
                            .on_press(|s: &mut AppState| {
                                s.remote_extra.pair_modal_open = true;
                                s.rem_deep.pair_modal_tab = PairModalTab::Client;
                                if let Some(b) = s.backend.clone() {
                                    b.refresh_remote_status_async();
                                    b.get_remote_tailnet_status();
                                    b.get_remote_invite();
                                    b.take_startup_invite();
                                    s.remote_extra.scanning_hosts = true;
                                    b.scan_remote_hosts_sweep(false);
                                }
                            }),
                        )
                        .child(
                            pill_button(
                                t,
                                "set-open-host-dash",
                                "Open Host Dashboard",
                                Some(&icons::SERVER),
                                false,
                            )
                            .on_press(|s: &mut AppState| {
                                s.settings_open = false;
                                s.window_mode = WindowMode::Host;
                                if let Some(b) = s.backend.clone() {
                                    b.refresh_host_dashboard_bundle();
                                }
                            }),
                        ),
                )
                .child(
                    pill_button(
                        t,
                        "set-remote-refresh-all",
                        "Refresh All",
                        Some(&icons::REFRESH),
                        false,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.rem_deep.tailnet_loading = true;
                        if let Some(b) = s.backend.clone() {
                            b.refresh_remote_settings_bundle(has_paired);
                        }
                    }),
                ),
        )
        .child(divider(t))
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
                        .grow(1.0)
                        .min_w(0.0)
                        .child(icon(&icons::GLOBE, 15.0).color(if on_tailnet {
                            t.green_text
                        } else {
                            t.accent_soft
                        }))
                        .child(
                            text(tailnet_summary)
                                .font(font(12.0, 500.0))
                                .color(t.body)
                                .truncate()
                                .grow(1.0),
                        ),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(
                            pill_button(
                                t,
                                "set-tailnet-check",
                                if s.rem_deep.tailnet_loading {
                                    "Checking…"
                                } else {
                                    "Check Tailscale"
                                },
                                Some(&icons::REFRESH),
                                false,
                            )
                            .on_press(|s: &mut AppState| {
                                s.rem_deep.tailnet_loading = true;
                                if let Some(b) = s.backend.clone() {
                                    b.get_remote_tailnet_status();
                                }
                            }),
                        )
                        .child(if !on_tailnet {
                            pill_button(
                                t,
                                "set-tailscale-dl",
                                "Get Tailscale",
                                Some(&icons::EXTERNAL_LINK),
                                false,
                            )
                            .on_press(|s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.open_tailscale_download();
                                }
                            })
                        } else {
                            el()
                        }),
                ),
        )
}

fn remote_routes_card(s: &AppState, t: &Theme, host_name: &str) -> El {
    let rs = s.remote_status.as_ref();
    let jobs_info = s.rem_deep.remote_jobs.as_ref();
    let fp = rs
        .and_then(|r| r.paired_fingerprint.clone())
        .or_else(|| jobs_info.map(|j| j.fingerprint.clone()))
        .unwrap_or_default();
    let dictating = s.settings.selected_backend == "remote";
    let meeting_on_host = jobs_info.is_some_and(|j| j.meeting_on_host);
    let live = dictating && rs.is_some_and(|r| r.connected);
    let connected = live
        || (jobs_info.is_some_and(|j| j.problem.is_none()) && !rs.is_some_and(|r| r.reconnecting));
    let route_label = if rs.is_some_and(|r| r.via_tailscale) {
        "Tailscale"
    } else {
        "LAN"
    };
    let latency_label = rs
        .and_then(|r| r.link_latency_ms)
        .map(|ms| {
            if ms == 0 {
                "<1 ms · ".into()
            } else {
                format!("{ms} ms · ")
            }
        })
        .unwrap_or_default();

    let mut routed_count = usize::from(dictating) + usize::from(meeting_on_host);
    if let Some(info) = jobs_info {
        routed_count += info.jobs.iter().filter(|j| j.on_host).count();
    }

    let host_owned = host_name.to_string();
    let host_for_rename = host_name.to_string();
    let fp_all = fp.clone();

    let mut c = card(t)
        .key("remote-routes-card")
        .gap(12.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(section_label(t, "PAIRED COMPUTER & JOB ROUTING"))
                .child(
                    row()
                        .gap(6.0)
                        .child(
                            pill_button(
                                t,
                                "routes-check-btn",
                                if s.rem_deep.jobs_checking {
                                    "Checking…"
                                } else {
                                    "Check Services"
                                },
                                Some(&icons::REFRESH),
                                false,
                            )
                            .on_press(|s: &mut AppState| {
                                s.rem_deep.jobs_checking = true;
                                if let Some(b) = s.backend.clone() {
                                    b.get_remote_jobs();
                                }
                            }),
                        )
                        .child(
                            pill_button(
                                t,
                                "routes-host-stats-btn",
                                if s.rem_deep.paired_host_stats_loading {
                                    "Loading…"
                                } else {
                                    "Host Stats"
                                },
                                Some(&icons::CHART_COLUMN),
                                s.rem_deep.paired_host_stats_open,
                            )
                            .on_press(|s: &mut AppState| {
                                s.rem_deep.paired_host_stats_open =
                                    !s.rem_deep.paired_host_stats_open;
                                if s.rem_deep.paired_host_stats_open
                                    && let Some(b) = s.backend.clone()
                                {
                                    s.rem_deep.paired_host_stats_loading = true;
                                    b.get_paired_host_stats();
                                }
                            }),
                        )
                        .child(
                            pill_button(
                                t,
                                "routes-rename-btn",
                                "Rename",
                                Some(&icons::EDIT),
                                false,
                            )
                            .on_press(move |s: &mut AppState| {
                                s.rem_deep.rename_input = TextEdit::new(&host_for_rename);
                                s.rem_deep.rename_modal = Some(RenameModalState {
                                    client_id: None,
                                    original_name: host_for_rename.clone(),
                                    busy: false,
                                    error: None,
                                });
                            }),
                        )
                        .child(
                            danger_button(t, "routes-forget-btn", "Forget", Some(&icons::TRASH))
                                .on_press(|s: &mut AppState| {
                                    s.rem_deep.forget_host_confirm =
                                        !s.rem_deep.forget_host_confirm;
                                }),
                        ),
                ),
        )
        // Visual Link Banner with live GPU RemoteLinkWire
        .child(
            row()
                .w_full()
                .padding(12.0)
                .radius(11.0)
                .fill(t.field)
                .border(1.0, t.border)
                .center_y()
                .gap(12.0)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon(&icons::MONITOR, 18.0).color(t.muted))
                        .child(
                            col()
                                .gap(1.0)
                                .child(text("This computer").font(font(12.5, 620.0)).color(t.text))
                                .child(
                                    text(
                                        jobs_info
                                            .map(|j| j.local_name.clone())
                                            .unwrap_or_else(|| "Local".into()),
                                    )
                                    .font(font(11.0, 420.0))
                                    .color(t.faint),
                                ),
                        ),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .items_center()
                        .gap(2.0)
                        .child(
                            text(format!(
                                "{routed_count} job{} sent over",
                                if routed_count == 1 { "" } else { "s" }
                            ))
                            .font(font(11.0, 560.0))
                            .color(t.muted),
                        )
                        .child(remote_link_wire(
                            t,
                            "routes-link-wire",
                            connected,
                            rs.is_some_and(|r| r.reconnecting) || s.rem_deep.jobs_checking,
                            s.rem_deep.link_activity,
                            rs.map_or(0, |r| r.link_beat),
                            s.rem_deep.link_pulse_phase,
                        ))
                        .child(
                            text(format!("{latency_label}{route_label}"))
                                .font(font(11.0, 440.0))
                                .color(t.faint),
                        ),
                )
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon(&icons::SERVER, 18.0).color(t.accent_soft))
                        .child(
                            col()
                                .gap(1.0)
                                .child(
                                    text(host_owned.clone())
                                        .font(font(12.5, 620.0))
                                        .color(t.text),
                                )
                                .child(
                                    text(if connected {
                                        "Connected"
                                    } else if s.rem_deep.jobs_checking {
                                        "Checking…"
                                    } else {
                                        "Paired"
                                    })
                                    .font(font(11.0, 520.0))
                                    .color(if connected {
                                        t.green_text
                                    } else {
                                        t.amber_text
                                    }),
                                ),
                        ),
                ),
        );

    if let Some(addr) = rs.and_then(|r| r.paired_host_address.as_deref()) {
        let mut id_text = format!("Paired at {addr}");
        if let Some(ts) = rs.and_then(|r| r.tailscale_fallback.as_deref()) {
            id_text.push_str(&format!(" · Tailscale fallback: {ts}"));
        }
        if !fp.is_empty() {
            id_text.push_str(&format!(" · ID {}", format_short_fingerprint(&fp)));
        }
        c = c.child(
            text(id_text)
                .font(font(11.0, 450.0))
                .color(t.faint)
                .selectable(true)
                .wrap()
                .w_full(),
        );
    }

    if s.rem_deep.forget_host_confirm {
        let fp_forget = fp.clone();
        c = c.child(
            row()
                .key("forget-host-confirm-bar")
                .w_full()
                .padding(10.0)
                .radius(9.0)
                .fill(t.red_wash)
                .border(1.0, t.red.alpha(0.5))
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(
                    text(format!(
                        "Forget {host_name}? You'll need to pair again. Saved records stay in place."
                    ))
                    .font(font(12.0, 520.0))
                    .color(t.red_text)
                    .wrap()
                    .grow(1.0),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(
                            pill_button(t, "forget-cancel", "Cancel", None, false)
                                .on_press(|s: &mut AppState| s.rem_deep.forget_host_confirm = false),
                        )
                        .child(
                            danger_button(
                                t,
                                "forget-confirm-go",
                                "Forget Host",
                                Some(&icons::TRASH),
                            )
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    if dictating && !fp_forget.is_empty() {
                                        b.move_remote_routes(RouteChange {
                                            fingerprint: fp_forget.clone(),
                                            to_host: false,
                                            dictation: true,
                                            meetings: false,
                                            ai: Vec::new(),
                                            meeting_services: None,
                                        });
                                    }
                                    b.forget_remote_host();
                                }
                            }),
                        ),
                ),
        );
    }

    // Inline Paired Host Stats panel (`get_paired_host_stats`)
    if s.rem_deep.paired_host_stats_open {
        c = c.child(paired_host_stats_panel(s, t, host_name));
    }

    if let Some(err) = &s.rem_deep.jobs_error {
        c = c.child(
            text(err.clone())
                .font(font(12.0, 500.0))
                .color(t.amber_text)
                .wrap()
                .w_full(),
        );
    }

    // Bulk "Send all to <host>" action when jobs are available
    let movable_ai: Vec<HostJob> = jobs_info
        .map(|info| {
            info.jobs
                .iter()
                .filter(|j| j.offered && !j.on_host && j.available != Some(false))
                .map(|j| j.id)
                .collect()
        })
        .unwrap_or_default();
    let can_send_any = !fp.is_empty()
        && (!dictating || !meeting_on_host || !movable_ai.is_empty())
        && !s.rem_deep.jobs_busy;
    if can_send_any {
        let send_dict = !dictating;
        let send_mtg = !meeting_on_host;
        let send_ai = movable_ai.clone();
        let meeting_services = jobs_info.map(|j| j.meeting_offered);
        c = c.child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Which computer does each job?")
                        .font(font(12.5, 600.0))
                        .color(t.text),
                )
                .child(
                    pill_button(
                        t,
                        "routes-send-all",
                        format!("Send all ready jobs to {host_name}"),
                        Some(&icons::SEND),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.rem_deep.jobs_busy = true;
                        if let Some(b) = s.backend.clone() {
                            b.move_remote_routes(RouteChange {
                                fingerprint: fp_all.clone(),
                                to_host: true,
                                dictation: send_dict,
                                meetings: send_mtg,
                                ai: send_ai.clone(),
                                meeting_services: if send_ai.contains(&HostJob::MeetingAi) {
                                    meeting_services
                                } else {
                                    None
                                },
                            });
                        }
                    }),
                ),
        );
    }

    // Dictation row
    let fp_dict = fp.clone();
    c = c.child(route_job_row(
        t,
        "route-dictation",
        &icons::MIC,
        t.accent_soft,
        "Dictation",
        if dictating {
            rs.map(|r| {
                if r.link_engine.is_empty() {
                    format!("Engine selected on {host_name}")
                } else {
                    format!("{} ({})", r.link_engine, r.link_device)
                }
            })
            .unwrap_or_else(|| format!("Routed to {host_name}"))
        } else {
            s.runtime_status
                .loaded_model_name
                .clone()
                .unwrap_or_else(|| s.settings.selected_model_id.clone())
        },
        None,
        dictating,
        host_name,
        s.rem_deep.jobs_busy || fp.is_empty(),
        move |s, to_host| {
            s.rem_deep.jobs_busy = true;
            if let Some(b) = s.backend.clone() {
                b.move_remote_routes(RouteChange {
                    fingerprint: fp_dict.clone(),
                    to_host,
                    dictation: true,
                    meetings: false,
                    ai: Vec::new(),
                    meeting_services: None,
                });
            }
        },
    ));

    // Meetings speech row
    let fp_mtg = fp.clone();
    let local_mtg_label = jobs_info
        .map(|j| j.local_meeting_model.clone())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "Local speech model".into());
    c = c.child(route_job_row(
        t,
        "route-meetings",
        &icons::USERS,
        t.amber_text,
        "Meetings speech",
        if meeting_on_host {
            format!("Runs on {host_name} · asks before each meeting")
        } else {
            local_mtg_label
        },
        None,
        meeting_on_host,
        host_name,
        s.rem_deep.jobs_busy || fp.is_empty(),
        move |s, to_host| {
            s.rem_deep.jobs_busy = true;
            if let Some(b) = s.backend.clone() {
                b.move_remote_routes(RouteChange {
                    fingerprint: fp_mtg.clone(),
                    to_host,
                    dictation: false,
                    meetings: true,
                    ai: Vec::new(),
                    meeting_services: None,
                });
            }
        },
    ));

    // AI / Walkthrough / Meeting AI jobs (`move_remote_job`)
    if let Some(info) = jobs_info {
        for job in &info.jobs {
            if !job.offered && !job.on_host {
                continue;
            }
            let (title, mark, tone) = match job.id {
                HostJob::TextCleanup => (
                    "AI cleanup & rewrites",
                    &icons::WAND_SPARKLES,
                    t.purple_text,
                ),
                HostJob::FastJudgments => ("Fast judgments", &icons::ZAP, t.green_text),
                HostJob::WalkthroughWriteup => {
                    ("Walkthrough write-ups", &icons::FILE_TEXT, t.accent_soft)
                }
                HostJob::MeetingAi => ("Meeting AI & speaker ID", &icons::USERS, t.purple_text),
            };
            let detail = if job.on_host {
                if !job.with.is_empty() {
                    format!("{} on {host_name} — no local API key needed", job.with)
                } else {
                    format!("Runs on {host_name}")
                }
            } else if job.runs_here {
                "Uses this computer's own AI provider".into()
            } else {
                "Off on this computer".into()
            };
            let warning = job_warning(job, info, host_name);
            let job_id = job.id;
            let fp_job = fp.clone();
            c = c.child(route_job_row(
                t,
                &format!("route-job-{}", job.id.key()),
                mark,
                tone,
                title,
                detail,
                warning,
                job.on_host,
                host_name,
                s.rem_deep.jobs_busy || fp.is_empty(),
                move |s, to_host| {
                    s.rem_deep.jobs_busy = true;
                    if let Some(b) = s.backend.clone() {
                        b.move_remote_job(job_id, to_host, fp_job.clone());
                    }
                },
            ));
        }
    }

    c
}

#[allow(clippy::too_many_arguments)]
fn route_job_row(
    t: &Theme,
    key: &str,
    mark: &'static rune::Icon,
    tone: Color,
    title: &str,
    detail: String,
    warning: Option<String>,
    on_host: bool,
    host_name: &str,
    disabled: bool,
    on_select: impl Fn(&mut AppState, bool) + Clone + 'static,
) -> El {
    let to_local = on_select.clone();
    let to_remote = on_select;
    let mut left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(title.to_string())
                .font(font(13.0, 600.0))
                .color(t.text),
        )
        .child(
            text(detail)
                .font(font(11.5, 420.0))
                .color(t.muted)
                .truncate()
                .w_full(),
        );
    if let Some(warn) = warning {
        left = left.child(
            text(warn)
                .font(font(11.0, 520.0))
                .color(t.amber_text)
                .wrap()
                .w_full(),
        );
    }

    row()
        .key(key.to_string())
        .w_full()
        .padding(10.0)
        .radius(9.0)
        .fill(t.field)
        .border(1.0, t.border)
        .center_y()
        .justify_between()
        .gap(10.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .grow(1.0)
                .min_w(0.0)
                .child(icon(mark, 15.0).color(tone))
                .child(left),
        )
        .child(
            row()
                .gap(4.0)
                .child(
                    pill_button(t, format!("{key}-local"), "This PC", None, !on_host).on_press(
                        move |s: &mut AppState| {
                            if !disabled && on_host {
                                to_local(s, false);
                            }
                        },
                    ),
                )
                .child(
                    pill_button(t, format!("{key}-host"), host_name, None, on_host).on_press(
                        move |s: &mut AppState| {
                            if !disabled && !on_host {
                                to_remote(s, true);
                            }
                        },
                    ),
                ),
        )
}

fn paired_host_stats_panel(s: &AppState, t: &Theme, host_name: &str) -> El {
    let mut box_el = col()
        .key("paired-host-stats-panel")
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(10.0)
        .fill(t.sunken)
        .border(1.0, t.border)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text(format!("{host_name} Shared Host Statistics"))
                        .font(font(12.5, 620.0))
                        .color(t.text),
                )
                .child(
                    pill_button(
                        t,
                        "paired-stats-refresh",
                        "Refresh",
                        Some(&icons::REFRESH),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        s.rem_deep.paired_host_stats_loading = true;
                        if let Some(b) = s.backend.clone() {
                            b.get_paired_host_stats();
                        }
                    }),
                ),
        );

    if let Some(err) = &s.rem_deep.paired_host_stats_error {
        box_el = box_el.child(
            text(err.clone())
                .font(font(12.0, 500.0))
                .color(t.amber_text)
                .wrap()
                .w_full(),
        );
    } else if let Some(st) = &s.rem_deep.paired_host_stats {
        let speed = if st.host_seconds_all_time > 0.0 {
            format!(
                "{:.1}× realtime",
                st.audio_seconds_all_time / st.host_seconds_all_time
            )
        } else {
            "—".into()
        };
        box_el = box_el.child(
            row()
                .w_full()
                .gap(8.0)
                .child(mini_metric(
                    t,
                    "All-time words",
                    fmt_thousands(st.words_all_time as i64),
                ))
                .child(mini_metric(
                    t,
                    "Requests served",
                    fmt_thousands(st.requests_all_time as i64),
                ))
                .child(mini_metric(
                    t,
                    "Audio decoded",
                    format_hours(st.audio_seconds_all_time),
                ))
                .child(mini_metric(t, "Avg speed", speed)),
        );
    } else {
        box_el = box_el.child(
            text(if s.rem_deep.paired_host_stats_loading {
                "Fetching statistics from paired host…"
            } else {
                "Click Refresh to fetch shared statistics from this host."
            })
            .font(font(12.0, 420.0))
            .color(t.muted),
        );
    }
    box_el
}

fn mini_metric(t: &Theme, label: &str, value: String) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .padding(8.0)
        .radius(8.0)
        .fill(t.surface)
        .border(1.0, t.border)
        .gap(2.0)
        .child(
            text(label.to_string())
                .font(font(10.5, 500.0))
                .color(t.muted),
        )
        .child(
            text(value)
                .font(font(14.0, 680.0))
                .color(t.accent_soft)
                .truncate(),
        )
}

fn paired_engine_controls_card(s: &AppState, t: &Theme, host_name: &str) -> El {
    let controls = s.rem_deep.engine_controls.as_ref();
    let busy = s.rem_deep.engine_controls_busy;

    let mut c = card(t).key("paired-engine-controls-card").gap(10.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .gap(8.0)
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(icon(&icons::CPU, 15.0).color(t.purple_text))
                    .child(section_label(t, "PAIRED ENGINE CONTROLS & HOST MODELS")),
            )
            .child(
                row()
                    .gap(6.0)
                    .child(
                        pill_button(
                            t,
                            "pe-refresh-btn",
                            if busy {
                                "Reading…"
                            } else {
                                "Inspect Host Engine"
                            },
                            Some(&icons::REFRESH),
                            false,
                        )
                        .on_press(|s: &mut AppState| {
                            s.rem_deep.engine_controls_busy = true;
                            if let Some(b) = s.backend.clone() {
                                b.remote_engine_request(ControlRequest::Inspect);
                            }
                        }),
                    )
                    .child(
                        pill_button(
                            t,
                            "pe-manage-models-btn",
                            "Manage Host Models…",
                            Some(&icons::DOWNLOAD),
                            true,
                        )
                        .on_press(|s: &mut AppState| {
                            s.rem_deep.host_models_open = true;
                            s.rem_deep.model_catalog_busy = true;
                            let scope = s.rem_deep.model_catalog.as_ref().map(|c| c.scope.clone());
                            if let Some(b) = s.backend.clone() {
                                b.remote_model_request(ModelRequest::ModelCatalog { scope });
                            }
                        }),
                    ),
            ),
    );

    if let Some(err) = &s.rem_deep.engine_controls_error {
        c = c.child(
            text(err.clone())
                .font(font(12.0, 500.0))
                .color(t.amber_text)
                .wrap()
                .w_full(),
        );
    }

    if let Some(ctrl) = controls {
        c = c.child(engine_controls_body(t, ctrl, busy));
    } else {
        c = c.child(
            text(format!(
                "Click Inspect Host Engine to read and switch {host_name}'s speech model, compute device, language, or transcript style remotely."
            ))
            .font(font(12.0, 420.0))
            .color(t.muted)
            .wrap()
            .w_full(),
        );
    }

    c
}

fn engine_controls_body(t: &Theme, ctrl: &EngineControls, busy: bool) -> El {
    let mut body = col().w_full().gap(10.0);

    // Current running summary
    let status_text = if ctrl.available {
        format!(
            "Active: {} · {} {}",
            if ctrl.engine.label.is_empty() {
                &ctrl.engine.model
            } else {
                &ctrl.engine.label
            },
            device_display_name(&ctrl.device),
            if ctrl.compute_type.is_empty() {
                String::new()
            } else {
                format!("({})", ctrl.compute_type)
            }
        )
    } else {
        "No ready speech model on host".into()
    };
    body = body.child(
        row()
            .w_full()
            .padding(10.0)
            .radius(9.0)
            .fill(t.field)
            .border(1.0, t.border)
            .center_y()
            .justify_between()
            .child(text(status_text).font(font(12.5, 600.0)).color(t.text))
            .child(badge(
                if ctrl.can_manage {
                    "Model management ON"
                } else {
                    "Downloads locked on host"
                },
                if ctrl.can_manage {
                    t.green_text
                } else {
                    t.muted
                },
                if ctrl.can_manage {
                    t.green_wash
                } else {
                    t.surface
                },
            )),
    );

    // Ready models selector chips (`ControlRequest::Select`)
    if !ctrl.models.is_empty() {
        let mut model_row = row()
            .key("pe-models-row")
            .w_full()
            .gap(6.0)
            .scroll(ScrollSpec::default());
        for (idx, m) in ctrl.models.iter().enumerate() {
            let active =
                ctrl.available && ctrl.engine.family == m.family && ctrl.engine.model == m.model;
            let scope = ctrl.scope.clone();
            let cur_fam = ctrl.engine.family.clone();
            let cur_mod = ctrl.engine.model.clone();
            let target = HostModelInfo {
                family: m.family.clone(),
                model: m.model.clone(),
                label: m.label.clone(),
            };
            let label = if m.label.is_empty() {
                m.model.clone()
            } else {
                m.label.clone()
            };
            model_row = model_row.child(
                pill_button(t, format!("pe-mod-{idx}-{}", m.model), label, None, active).on_press(
                    move |s: &mut AppState| {
                        if busy || active {
                            return;
                        }
                        s.rem_deep.engine_controls_busy = true;
                        if let Some(b) = s.backend.clone() {
                            b.remote_engine_request(ControlRequest::Select {
                                scope: scope.clone(),
                                family: cur_fam.clone(),
                                model: cur_mod.clone(),
                                target: target.clone(),
                            });
                        }
                    },
                ),
            );
        }
        body = body.child(
            col()
                .gap(5.0)
                .child(
                    text("Host Speech Model")
                        .font(font(11.5, 580.0))
                        .color(t.muted),
                )
                .child(model_row),
        );
    }

    // Compute device chips (`ControlRequest::Configure`)
    if ctrl.can_configure && !ctrl.runtime.devices.is_empty() {
        let mut dev_row = row().key("pe-dev-row").gap(6.0);
        for dev in &ctrl.runtime.devices {
            let on = ctrl.runtime.selected.device == *dev;
            let scope = ctrl.scope.clone();
            let fam = ctrl.engine.family.clone();
            let model = ctrl.engine.model.clone();
            let dev_val = dev.clone();
            dev_row = dev_row.child(
                pill_button(
                    t,
                    format!("pe-dev-{dev}"),
                    device_display_name(dev),
                    None,
                    on,
                )
                .on_press(move |s: &mut AppState| {
                    if busy || on {
                        return;
                    }
                    s.rem_deep.engine_controls_busy = true;
                    if let Some(b) = s.backend.clone() {
                        b.remote_engine_request(ControlRequest::Configure {
                            scope: scope.clone(),
                            family: fam.clone(),
                            model: model.clone(),
                            settings: Changes {
                                device: Some(dev_val.clone()),
                                ..Default::default()
                            },
                        });
                    }
                }),
            );
        }
        body = body.child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(text("Host Device").font(font(12.0, 560.0)).color(t.muted))
                .child(dev_row),
        );
    }

    // Precision chips (Whisper compute_type when advertised by host)
    if ctrl.can_configure
        && ctrl.engine.family == "local_whisper"
        && let Some(precisions) = ctrl
            .runtime
            .compute_types
            .get(&ctrl.runtime.selected.device)
        && !precisions.is_empty()
    {
        let mut prec_row = row().key("pe-prec-row").gap(6.0);
        for prec in precisions {
            let on = ctrl.runtime.selected.compute_type == *prec;
            let scope = ctrl.scope.clone();
            let fam = ctrl.engine.family.clone();
            let model = ctrl.engine.model.clone();
            let prec_val = prec.clone();
            let label = if prec == "auto" {
                "Auto".into()
            } else {
                prec.clone()
            };
            prec_row = prec_row.child(
                pill_button(t, format!("pe-prec-{prec}"), label, None, on).on_press(
                    move |s: &mut AppState| {
                        if busy || on {
                            return;
                        }
                        s.rem_deep.engine_controls_busy = true;
                        if let Some(b) = s.backend.clone() {
                            b.remote_engine_request(ControlRequest::Configure {
                                scope: scope.clone(),
                                family: fam.clone(),
                                model: model.clone(),
                                settings: Changes {
                                    compute_type: Some(prec_val.clone()),
                                    ..Default::default()
                                },
                            });
                        }
                    },
                ),
            );
        }
        body = body.child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(text("Precision").font(font(12.0, 560.0)).color(t.muted))
                .child(prec_row),
        );
    }

    // Language chips (up to 12 quick pills)
    if ctrl.can_configure && !ctrl.runtime.languages.is_empty() {
        let mut lang_row = row()
            .key("pe-lang-row")
            .w_full()
            .gap(6.0)
            .scroll(ScrollSpec::default());
        for lang in ctrl.runtime.languages.iter().take(12) {
            let on = ctrl.runtime.selected.language == *lang;
            let scope = ctrl.scope.clone();
            let fam = ctrl.engine.family.clone();
            let model = ctrl.engine.model.clone();
            let lang_val = lang.clone();
            lang_row = lang_row.child(
                pill_button(
                    t,
                    format!("pe-lang-{lang}"),
                    ow_core::catalog::language_label(lang),
                    None,
                    on,
                )
                .on_press(move |s: &mut AppState| {
                    if busy || on {
                        return;
                    }
                    s.rem_deep.engine_controls_busy = true;
                    if let Some(b) = s.backend.clone() {
                        b.remote_engine_request(ControlRequest::Configure {
                            scope: scope.clone(),
                            family: fam.clone(),
                            model: model.clone(),
                            settings: Changes {
                                language: Some(lang_val.clone()),
                                ..Default::default()
                            },
                        });
                    }
                }),
            );
        }
        body = body.child(
            col()
                .gap(5.0)
                .child(text("Host Language").font(font(11.5, 580.0)).color(t.muted))
                .child(lang_row),
        );
    }

    // Transcript style (e.g., Cohere Transcribe: Verbatim / Clean)
    if ctrl.can_configure && !ctrl.runtime.transcript_styles.is_empty() {
        let mut style_row = row().key("pe-style-row").gap(6.0);
        for st in &ctrl.runtime.transcript_styles {
            let on = ctrl.runtime.selected.transcript_style == *st;
            let scope = ctrl.scope.clone();
            let fam = ctrl.engine.family.clone();
            let model = ctrl.engine.model.clone();
            let st_val = st.clone();
            let label = match st.as_str() {
                "clean" => "Clean",
                "verbatim" => "Verbatim",
                other => other,
            };
            style_row = style_row.child(
                pill_button(t, format!("pe-style-{st}"), label, None, on).on_press(
                    move |s: &mut AppState| {
                        if busy || on {
                            return;
                        }
                        s.rem_deep.engine_controls_busy = true;
                        if let Some(b) = s.backend.clone() {
                            b.remote_engine_request(ControlRequest::Configure {
                                scope: scope.clone(),
                                family: fam.clone(),
                                model: model.clone(),
                                settings: Changes {
                                    transcript_style: Some(st_val.clone()),
                                    ..Default::default()
                                },
                            });
                        }
                    },
                ),
            );
        }
        body = body.child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Transcript Style")
                        .font(font(12.0, 560.0))
                        .color(t.muted),
                )
                .child(style_row),
        );
    }

    body.child(
        text(format!(
            "Changes apply to {} and every computer connected to it.",
            ctrl.host
        ))
        .font(font(11.0, 420.0))
        .color(t.faint),
    )
}

fn paired_records_and_transfer_card(s: &AppState, t: &Theme, host_name: &str) -> El {
    let kind = s.rem_deep.paired_records_kind;
    let mut c = card(t)
        .key("paired-records-transfer-card")
        .gap(12.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon(&icons::HISTORY, 15.0).color(t.accent_soft))
                        .child(section_label(t, "PAIRED RECORDS & RECORD TRANSFER")),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(
                            pill_button(
                                t,
                                "pr-tab-dict",
                                "Dictations",
                                None,
                                kind == HostedKind::Dictation,
                            )
                            .on_press(|s: &mut AppState| {
                                s.rem_deep.paired_records_kind = HostedKind::Dictation;
                                s.rem_deep.paired_records_loading = true;
                                let q = s.rem_deep.paired_records_query.text.clone();
                                if let Some(b) = s.backend.clone() {
                                    b.list_paired_records(HostedKind::Dictation, q, 30);
                                }
                            }),
                        )
                        .child(
                            pill_button(
                                t,
                                "pr-tab-mtg",
                                "Meetings",
                                None,
                                kind == HostedKind::Meeting,
                            )
                            .on_press(|s: &mut AppState| {
                                s.rem_deep.paired_records_kind = HostedKind::Meeting;
                                s.rem_deep.paired_records_loading = true;
                                let q = s.rem_deep.paired_records_query.text.clone();
                                if let Some(b) = s.backend.clone() {
                                    b.list_paired_records(HostedKind::Meeting, q, 30);
                                }
                            }),
                        ),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "pr-search-input",
                        "Filter copies stored on paired host…",
                        &s.rem_deep.paired_records_query,
                        |s| &mut s.rem_deep.paired_records_query,
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(
                        t,
                        "pr-browse-load",
                        if s.rem_deep.paired_records_loading {
                            "Loading…"
                        } else {
                            "Browse Host Copies"
                        },
                        Some(&icons::SEARCH),
                        false,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.rem_deep.paired_records_loading = true;
                        let q = s.rem_deep.paired_records_query.text.clone();
                        if let Some(b) = s.backend.clone() {
                            b.list_paired_records(kind, q, 30);
                        }
                    }),
                ),
        );

    if let Some(err) = &s.rem_deep.paired_records_error {
        c = c.child(
            text(err.clone())
                .font(font(12.0, 500.0))
                .color(t.amber_text)
                .wrap()
                .w_full(),
        );
    }

    if let Some(list) = &s.rem_deep.paired_records {
        let scope = list.scope.clone();
        match kind {
            HostedKind::Dictation => {
                if list.dictations.is_empty() {
                    c = c.child(
                        text(format!("No hosted dictations found on {}.", list.host))
                            .font(font(12.0, 420.0))
                            .color(t.muted),
                    );
                } else {
                    for d in list.dictations.iter().take(15) {
                        let has_audio = list.recordings.contains(&d.id);
                        let play_scope = scope.clone();
                        let play_id = d.id.clone();
                        let del_scope = scope.clone();
                        let del_id = d.id.clone();
                        let copy_id = format!("pr-copy-{}", d.id);
                        let copy_txt = d.text.clone();
                        let mut btns = row().gap(4.0).center_y();
                        if has_audio {
                            btns = btns.child(
                                icon_button(
                                    t,
                                    format!("pr-play-{}", d.id),
                                    "Play paired recording",
                                    &icons::PLAY,
                                    t.accent_soft,
                                    28.0,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        if let Some(b) = s.backend.clone() {
                                            b.play_paired_record(
                                                play_scope.clone(),
                                                HostedKind::Dictation,
                                                play_id.clone(),
                                            );
                                        }
                                    },
                                ),
                            );
                        }
                        btns = btns
                            .child(
                                icon_button(
                                    t,
                                    format!("pr-cp-{}", d.id),
                                    "Copy transcript",
                                    &icons::COPY,
                                    t.muted,
                                    28.0,
                                )
                                .on_press(
                                    move |s: &mut AppState, tx: &mut Tx| {
                                        s.copy_text(copy_id.clone(), copy_txt.clone(), tx);
                                    },
                                ),
                            )
                            .child(
                                icon_button(
                                    t,
                                    format!("pr-del-{}", d.id),
                                    "Delete copy from host",
                                    &icons::TRASH,
                                    t.red_text,
                                    28.0,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        if let Some(b) = s.backend.clone() {
                                            b.delete_paired_record(
                                                del_scope.clone(),
                                                HostedKind::Dictation,
                                                del_id.clone(),
                                            );
                                        }
                                    },
                                ),
                            );
                        c = c.child(
                            row()
                                .key(format!("pr-dict-{}", d.id))
                                .w_full()
                                .padding(9.0)
                                .radius(9.0)
                                .fill(t.field)
                                .border(1.0, t.border)
                                .center_y()
                                .justify_between()
                                .gap(8.0)
                                .child(
                                    col()
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .gap(2.0)
                                        .child(
                                            row()
                                                .gap(6.0)
                                                .center_y()
                                                .child(
                                                    text(d.title.clone())
                                                        .font(font(12.5, 600.0))
                                                        .color(t.text)
                                                        .truncate(),
                                                )
                                                .child(if let Some(r) = &d.reference {
                                                    ref_chip(s, t, "pr", r)
                                                } else {
                                                    el()
                                                }),
                                        )
                                        .child(
                                            text(d.text.clone())
                                                .font(font(11.5, 420.0))
                                                .color(t.muted)
                                                .truncate()
                                                .w_full(),
                                        ),
                                )
                                .child(btns),
                        );
                    }
                }
            }
            HostedKind::Meeting => {
                if list.meetings.is_empty() {
                    c = c.child(
                        text(format!("No hosted meetings found on {}.", list.host))
                            .font(font(12.0, 420.0))
                            .color(t.muted),
                    );
                } else {
                    for m in list.meetings.iter().take(15) {
                        let open_scope = scope.clone();
                        let open_id = m.id.clone();
                        let play_scope = scope.clone();
                        let play_id = m.id.clone();
                        let del_scope = scope.clone();
                        let del_id = m.id.clone();
                        c =
                            c.child(
                                row()
                                    .key(format!("pr-mtg-{}", m.id))
                                    .w_full()
                                    .padding(9.0)
                                    .radius(9.0)
                                    .fill(t.field)
                                    .border(1.0, t.border)
                                    .center_y()
                                    .justify_between()
                                    .gap(8.0)
                                    .child(
                                        col()
                                            .grow(1.0)
                                            .min_w(0.0)
                                            .gap(2.0)
                                            .child(
                                                text(m.title.clone())
                                                    .font(font(12.5, 600.0))
                                                    .color(t.text)
                                                    .truncate(),
                                            )
                                            .child(
                                                text(format!(
                                                    "{} · {} words · {} speakers",
                                                    short_timestamp(&m.started_at),
                                                    m.word_count,
                                                    m.speaker_count
                                                ))
                                                .font(font(11.5, 420.0))
                                                .color(t.muted),
                                            ),
                                    )
                                    .child(
                                        row()
                                            .gap(4.0)
                                            .child(
                                                pill_button(
                                                    t,
                                                    format!("pr-mtg-open-{}", m.id),
                                                    "Open",
                                                    Some(&icons::BOOK),
                                                    false,
                                                )
                                                .on_press(move |s: &mut AppState| {
                                                    s.rem_deep.paired_meeting_loading = true;
                                                    if let Some(b) = s.backend.clone() {
                                                        b.get_paired_meeting(
                                                            open_scope.clone(),
                                                            open_id.clone(),
                                                        );
                                                    }
                                                }),
                                            )
                                            .child(
                                                icon_button(
                                                    t,
                                                    format!("pr-mtg-play-{}", m.id),
                                                    "Play paired meeting audio",
                                                    &icons::PLAY,
                                                    t.accent_soft,
                                                    28.0,
                                                )
                                                .on_press(move |s: &mut AppState| {
                                                    if let Some(b) = s.backend.clone() {
                                                        b.play_paired_record(
                                                            play_scope.clone(),
                                                            HostedKind::Meeting,
                                                            play_id.clone(),
                                                        );
                                                    }
                                                }),
                                            )
                                            .child(
                                                icon_button(
                                                    t,
                                                    format!("pr-mtg-del-{}", m.id),
                                                    "Delete paired meeting",
                                                    &icons::TRASH,
                                                    t.red_text,
                                                    28.0,
                                                )
                                                .on_press(move |s: &mut AppState| {
                                                    if let Some(b) = s.backend.clone() {
                                                        b.delete_paired_record(
                                                            del_scope.clone(),
                                                            HostedKind::Meeting,
                                                            del_id.clone(),
                                                        );
                                                    }
                                                }),
                                            ),
                                    ),
                            );
                    }
                }
            }
        }
    }

    c = c
        .child(divider(t))
        .child(record_transfer_widget(s, t, "set-tx", host_name));

    c
}

fn record_transfer_widget(s: &AppState, t: &Theme, key_prefix: &str, host_name: &str) -> El {
    let open_kind = s.rem_deep.transfer_open_kind.as_deref();
    let busy = s.rem_deep.transfer_busy;
    let mut box_el = col().key(format!("{key_prefix}-root")).w_full().gap(8.0);

    if let Some(kind) = open_kind {
        let kind_owned = kind.to_string();
        let include_audio = s.rem_deep.transfer_include_audio;
        let sel_count = s.rem_deep.transfer_selected.len();

        box_el = box_el.child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text(format!("Send a copy to {host_name}"))
                        .font(font(13.0, 620.0))
                        .color(t.text),
                )
                .child(
                    row()
                        .gap(4.0)
                        .child(transfer_kind_pill(
                            t,
                            key_prefix,
                            "dictation",
                            "Dictations",
                            kind,
                        ))
                        .child(transfer_kind_pill(
                            t, key_prefix, "meeting", "Meetings", kind,
                        ))
                        .child(transfer_kind_pill(
                            t,
                            key_prefix,
                            "walkthrough",
                            "Walkthroughs",
                            kind,
                        )),
                ),
        );

        let mut list_box = col()
            .key(format!("{key_prefix}-cand-list"))
            .w_full()
            .max_h(190.0)
            .gap(4.0)
            .scroll(ScrollSpec::default());

        match &s.rem_deep.transfer_candidates {
            None => {
                list_box = list_box.child(
                    text("Loading local records…")
                        .font(font(12.0, 420.0))
                        .color(t.muted),
                );
            }
            Some(rows) if rows.is_empty() => {
                list_box = list_box.child(
                    text("No local records of this type available to transfer.")
                        .font(font(12.0, 420.0))
                        .color(t.muted),
                );
            }
            Some(rows) => {
                for r in rows.iter().take(25) {
                    let checked = s.rem_deep.transfer_selected.contains(&r.id);
                    let row_id = r.id.clone();
                    list_box = list_box.child(
                        row()
                            .key(format!("{key_prefix}-cand-{}", r.id))
                            .role("checkbox")
                            .checked(checked)
                            .focusable(true)
                            .w_full()
                            .padding(8.0)
                            .gap(8.0)
                            .center_y()
                            .radius(8.0)
                            .fill(if checked { t.tint } else { t.field })
                            .border(1.0, if checked { t.accent } else { t.border })
                            .on_press(move |s: &mut AppState| {
                                if let Some(pos) = s
                                    .rem_deep
                                    .transfer_selected
                                    .iter()
                                    .position(|x| x == &row_id)
                                {
                                    s.rem_deep.transfer_selected.remove(pos);
                                } else {
                                    s.rem_deep.transfer_selected.push(row_id.clone());
                                }
                            })
                            .child(
                                icon(
                                    if checked {
                                        &icons::CHECK
                                    } else {
                                        &icons::BOX_OUTLINE
                                    },
                                    14.0,
                                )
                                .color(if checked {
                                    t.accent_soft
                                } else {
                                    t.muted
                                }),
                            )
                            .child(
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .gap(1.0)
                                    .child(
                                        text(if r.title.is_empty() {
                                            "Untitled".into()
                                        } else {
                                            r.title.clone()
                                        })
                                        .font(font(12.5, 580.0))
                                        .color(t.text)
                                        .truncate(),
                                    )
                                    .child(
                                        text(format!(
                                            "{} · {}",
                                            short_timestamp(&r.date),
                                            r.detail
                                        ))
                                        .font(font(11.0, 420.0))
                                        .color(t.muted),
                                    ),
                            ),
                    );
                }
            }
        }
        box_el = box_el.child(list_box);

        // Pagination controls (25 per page)
        let has_more = s
            .rem_deep
            .transfer_candidates
            .as_ref()
            .is_some_and(|rows| rows.len() > 25);
        if s.rem_deep.transfer_offset > 0 || has_more {
            let k_prev = kind_owned.clone();
            let k_next = kind_owned.clone();
            let cur_off = s.rem_deep.transfer_offset;
            box_el = box_el.child(
                row()
                    .gap(6.0)
                    .child(
                        pill_button(t, format!("{key_prefix}-pg-prev"), "Newer", None, false)
                            .on_press(move |s: &mut AppState| {
                                if cur_off >= 25 && s.rem_deep.transfer_selected.is_empty() {
                                    let next_off = cur_off - 25;
                                    s.rem_deep.transfer_offset = next_off;
                                    s.rem_deep.transfer_candidates = None;
                                    if let Some(b) = s.backend.clone() {
                                        b.load_transfer_candidates(k_prev.clone(), next_off);
                                    }
                                }
                            }),
                    )
                    .child(
                        pill_button(t, format!("{key_prefix}-pg-next"), "Older", None, false)
                            .on_press(move |s: &mut AppState| {
                                if has_more && s.rem_deep.transfer_selected.is_empty() {
                                    let next_off = cur_off + 25;
                                    s.rem_deep.transfer_offset = next_off;
                                    s.rem_deep.transfer_candidates = None;
                                    if let Some(b) = s.backend.clone() {
                                        b.load_transfer_candidates(k_next.clone(), next_off);
                                    }
                                }
                            }),
                    ),
            );
        }

        // Include audio option + Submit/Cancel
        let audio_note = if kind == "walkthrough" {
            text("Includes screenshots and documents. Audio stays here.")
                .font(font(11.5, 420.0))
                .color(t.muted)
        } else {
            row()
                .gap(8.0)
                .center_y()
                .child(switch(
                    t,
                    format!("{key_prefix}-audio-sw"),
                    "Include audio",
                    include_audio,
                    move |s, _| {
                        s.rem_deep.transfer_include_audio = !include_audio;
                    },
                ))
                .child(
                    text(if kind == "meeting" {
                        "Include audio and meeting screenshots"
                    } else {
                        "Include audio"
                    })
                    .font(font(12.0, 500.0))
                    .color(t.body),
                )
        };

        let send_kind = kind_owned.clone();
        box_el = box_el.child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(audio_note)
                .child(
                    row()
                        .gap(6.0)
                        .child(
                            pill_button(t, format!("{key_prefix}-cancel"), "Cancel", None, false)
                                .on_press(|s: &mut AppState| {
                                    s.rem_deep.transfer_open_kind = None;
                                    s.rem_deep.transfer_selected.clear();
                                    s.rem_deep.transfer_candidates = None;
                                }),
                        )
                        .child(
                            pill_button(
                                t,
                                format!("{key_prefix}-send"),
                                if busy {
                                    "Sending…".into()
                                } else {
                                    format!("Send selected ({sel_count})")
                                },
                                Some(&icons::UPLOAD),
                                sel_count > 0,
                            )
                            .on_press(move |s: &mut AppState| {
                                if s.rem_deep.transfer_busy
                                    || s.rem_deep.transfer_selected.is_empty()
                                {
                                    return;
                                }
                                let ids = s.rem_deep.transfer_selected.clone();
                                let inc_audio = s.rem_deep.transfer_include_audio;
                                s.rem_deep.transfer_busy = true;
                                if let Some(b) = s.backend.clone() {
                                    b.transfer_remote_records(ids, send_kind.clone(), inc_audio);
                                }
                            }),
                        ),
                ),
        );
    } else {
        box_el = box_el.child(
            row()
                .gap(8.0)
                .child(
                    pill_button(
                        t,
                        format!("{key_prefix}-choose"),
                        "Copy Records to Host…",
                        Some(&icons::UPLOAD),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        s.rem_deep.transfer_open_kind = Some("dictation".into());
                        s.rem_deep.transfer_offset = 0;
                        s.rem_deep.transfer_selected.clear();
                        s.rem_deep.transfer_candidates = None;
                        s.rem_deep.transfer_message = None;
                        if let Some(b) = s.backend.clone() {
                            b.load_transfer_candidates("dictation".into(), 0);
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        format!("{key_prefix}-bring-back"),
                        if busy {
                            "Bringing back…"
                        } else {
                            "Bring Back Remote Dictations"
                        },
                        Some(&icons::DOWNLOAD),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        if s.rem_deep.transfer_busy {
                            return;
                        }
                        s.rem_deep.transfer_busy = true;
                        if let Some(b) = s.backend.clone() {
                            b.bring_back_remote_dictations();
                        }
                    }),
                ),
        );
    }

    if let Some(msg) = &s.rem_deep.transfer_message {
        box_el = box_el.child(
            text(msg.clone())
                .font(font(12.0, 500.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        );
    }

    box_el
}

fn transfer_kind_pill(
    t: &Theme,
    key_prefix: &str,
    kind: &'static str,
    label: &'static str,
    active_kind: &str,
) -> El {
    let on = active_kind == kind;
    pill_button(t, format!("{key_prefix}-tk-{kind}"), label, None, on).on_press(
        move |s: &mut AppState| {
            if s.rem_deep.transfer_busy {
                return;
            }
            s.rem_deep.transfer_open_kind = Some(kind.into());
            s.rem_deep.transfer_offset = 0;
            s.rem_deep.transfer_selected.clear();
            s.rem_deep.transfer_candidates = None;
            s.rem_deep.transfer_include_audio = false;
            if let Some(b) = s.backend.clone() {
                b.load_transfer_candidates(kind.into(), 0);
            }
        },
    )
}

fn remote_sharing_and_clients_card(s: &AppState, t: &Theme, hosting: bool) -> El {
    let rs = s.remote_status.as_ref();
    let code = rs.and_then(|r| r.active_pairing_code.clone());
    let code_exp = rs.and_then(|r| r.active_pairing_code_expires_at.clone());
    let clients = rs.map(|r| r.connected_clients.as_slice()).unwrap_or(&[]);
    let approval = s
        .rem_deep
        .live_pending_approval
        .as_ref()
        .or_else(|| rs.and_then(|r| r.pending_approval.as_ref()));
    let prefs = &s.rem_deep.host_prefs;
    let duration_mins = s.rem_deep.session_duration_mins;

    let mut c = card(t).key("remote-sharing-clients-card").gap(12.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(icon(&icons::SERVER, 15.0).color(t.purple_text))
                    .child(section_label(t, "REMOTE SHARING, INVITES & PAIRED CLIENTS")),
            )
            .child(if code.is_some() {
                danger_button(t, "set-cancel-code", "Close Pairing Code", Some(&icons::X)).on_press(
                    |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.cancel_remote_pair_code();
                        } else if let Some(r) = &mut s.remote_status {
                            r.active_pairing_code = None;
                        }
                    },
                )
            } else {
                pill_button(
                    t,
                    "set-gen-code",
                    "Generate 6-Digit Code",
                    Some(&icons::KEY),
                    hosting,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if !hosting {
                        s.toast("Enable Host sharing first", ToastTone::Warning, tx);
                        return;
                    }
                    if let Some(b) = s.backend.clone() {
                        b.generate_remote_pair_code();
                    }
                })
            }),
    );

    if let Some(pair_code) = code {
        let code_copy = pair_code.clone();
        c = c.child(
            row()
                .key("set-active-code-box")
                .w_full()
                .padding(12.0)
                .radius(10.0)
                .fill(t.tint)
                .border(1.0, t.accent.alpha(0.5))
                .center_y()
                .justify_between()
                .child(
                    col()
                        .gap(2.0)
                        .child(
                            text("Active One-Time Pairing Code")
                                .font(font(11.5, 580.0))
                                .color(t.accent_soft),
                        )
                        .child(
                            text(format_sas_spaced(&pair_code))
                                .font(font(24.0, 750.0))
                                .color(t.text)
                                .selectable(true),
                        ),
                )
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(badge(
                            format_remaining_iso(code_exp.as_deref()),
                            t.amber_text,
                            t.amber_wash,
                        ))
                        .child(
                            pill_button(t, "set-copy-code", "Copy", Some(&icons::COPY), false)
                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                    s.copy_text("set-pair-code", code_copy.clone(), tx);
                                }),
                        ),
                ),
        );
    }

    if let Some(req) = approval {
        c = c.child(pending_approval_banner(
            t,
            "set-share",
            req,
            s.rem_deep.host_busy,
        ));
    }

    // Invite link & QR generator
    c = c.child(invite_card_body(s, t, "set-share", hosting));

    // Connected / Paired clients list with Rename & Revoke
    c = c.child(divider(t)).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(
                text(format!(
                    "Paired clients ({} online of {})",
                    clients.iter().filter(|cl| cl.online).count(),
                    clients.len()
                ))
                .font(font(12.5, 620.0))
                .color(t.text),
            )
            .child(badge(format!("{}", clients.len()), t.muted, t.field)),
    );

    if clients.is_empty() {
        c = c.child(
            text(
                "No paired computers yet. Generate a code or invite above to pair another device.",
            )
            .font(font(12.0, 420.0))
            .color(t.muted),
        );
    } else {
        for cl in clients {
            let cid_ren = cl.id.clone();
            let cname_ren = cl.name.clone();
            let cid_rev = cl.id.clone();
            let cname_rev = cl.name.clone();
            c = c.child(
                row()
                    .key(format!("set-client-{}", cl.id))
                    .w_full()
                    .padding(10.0)
                    .radius(9.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .center_y()
                    .justify_between()
                    .gap(8.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                row()
                                    .gap(6.0)
                                    .center_y()
                                    .child(
                                        text(cl.name.clone()).font(font(13.0, 620.0)).color(t.text),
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
                                    .color(t.muted)
                                    .truncate(),
                            ),
                    )
                    .child(
                        row()
                            .gap(6.0)
                            .child(
                                pill_button(
                                    t,
                                    format!("set-cl-ren-{}", cl.id),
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
                                    format!("set-cl-rev-{}", cl.id),
                                    "Revoke",
                                    Some(&icons::TRASH),
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        s.rem_deep.revoke_client_confirm =
                                            Some((cid_rev.clone(), cname_rev.clone()));
                                    },
                                ),
                            ),
                    ),
            );
        }
    }

    if let Some((rev_id, rev_name)) = &s.rem_deep.revoke_client_confirm {
        let confirm_id = rev_id.clone();
        let confirm_name = rev_name.clone();
        c = c.child(
            row()
                .key("set-revoke-client-confirm")
                .w_full()
                .padding(10.0)
                .radius(9.0)
                .fill(t.red_wash)
                .border(1.0, t.red.alpha(0.5))
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(
                    text(format!(
                        "Remove pairing for {rev_name}? Stored records remain on disk."
                    ))
                    .font(font(12.0, 520.0))
                    .color(t.red_text)
                    .grow(1.0)
                    .wrap(),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(
                            pill_button(t, "rev-cl-cancel", "Cancel", None, false).on_press(
                                |s: &mut AppState| s.rem_deep.revoke_client_confirm = None,
                            ),
                        )
                        .child(
                            danger_button(t, "rev-cl-go", "Confirm Revoke", Some(&icons::TRASH))
                                .on_press(move |s: &mut AppState| {
                                    if let Some(b) = s.backend.clone() {
                                        b.revoke_remote_client(
                                            confirm_id.clone(),
                                            confirm_name.clone(),
                                        );
                                    }
                                }),
                        ),
                ),
        );
    }

    // Read-only Session Grants (History & MCP with duration selector + revoke)
    let hist_grant = rs.map(|r| &r.history_grant);
    let mcp_grant = rs.map(|r| &r.mcp_grant);
    let hist_active = hist_grant.is_some_and(|g| g.active);
    let mcp_active = mcp_grant.is_some_and(|g| g.active);
    let default_peer = rs
        .and_then(|r| r.paired_host_name.clone())
        .or_else(|| clients.first().map(|c| c.id.clone()));

    let mut dur_row = row().gap(4.0).center_y();
    for mins in [5u32, 15, 30, 60] {
        let on = duration_mins == mins;
        dur_row = dur_row.child(
            pill_button(t, format!("grant-dur-{mins}"), format!("{mins}m"), None, on)
                .on_press(move |s: &mut AppState| s.rem_deep.session_duration_mins = mins),
        );
    }

    let peer_hist = default_peer.clone();
    let first_client_id = clients.first().map(|c| c.id.clone());

    c = c
        .child(divider(t))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(section_label(t, "TEMPORARY SESSION GRANTS (READ-ONLY)"))
                .child(dur_row),
        )
        .child(
            row()
                .key("set-grant-history-row")
                .w_full()
                .padding(10.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("Peer History Session (up to 20 dictations)")
                                .font(font(12.5, 600.0))
                                .color(t.text),
                        )
                        .child(
                            text(format_remaining_iso(
                                hist_grant.and_then(|g| g.expires_at.as_deref()),
                            ))
                            .font(font(11.5, 440.0))
                            .color(if hist_active {
                                t.green_text
                            } else {
                                t.muted
                            }),
                        ),
                )
                .child(if hist_active {
                    pill_button(t, "set-rev-hist", "Revoke", Some(&icons::X), false).on_press(
                        |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.revoke_remote_session("history".into());
                            }
                        },
                    )
                } else {
                    pill_button(
                        t,
                        "set-gr-hist",
                        format!("Grant {duration_mins}m"),
                        Some(&icons::CLOCK),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        let mins = s.rem_deep.session_duration_mins;
                        if let Some(b) = s.backend.clone() {
                            b.grant_remote_session("history".into(), peer_hist.clone(), Some(mins));
                        }
                    })
                }),
        )
        .child(
            row()
                .key("set-grant-mcp-row")
                .w_full()
                .padding(10.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(format!(
                                "Read-Only Peer MCP Session (Port {})",
                                mcp_grant.map_or(8767, |g| g.port)
                            ))
                            .font(font(12.5, 600.0))
                            .color(t.text),
                        )
                        .child(
                            text(format_remaining_iso(
                                mcp_grant.and_then(|g| g.expires_at.as_deref()),
                            ))
                            .font(font(11.5, 440.0))
                            .color(if mcp_active {
                                t.green_text
                            } else {
                                t.muted
                            }),
                        ),
                )
                .child(if mcp_active {
                    pill_button(t, "set-rev-mcp", "Revoke", Some(&icons::X), false).on_press(
                        |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.revoke_remote_session("mcp".into());
                            }
                        },
                    )
                } else {
                    pill_button(
                        t,
                        "set-gr-mcp",
                        format!("Grant {duration_mins}m"),
                        Some(&icons::KEY),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(cid) = first_client_id.clone() {
                            s.rem_deep.mcp_grant_modal_peer = Some(cid);
                        } else if let Some(b) = s.backend.clone() {
                            let mins = s.rem_deep.session_duration_mins;
                            b.grant_remote_session("mcp".into(), default_peer.clone(), Some(mins));
                        }
                    })
                }),
        );

    // Host Sharing Permissions (`RemoteHostPanel.tsx`)
    c = c
        .child(divider(t))
        .child(section_label(t, "WHAT PAIRED COMPUTERS CAN USE ON THIS HOST"))
        .child(host_perm_switch(
            t,
            "hp-model-mgmt",
            "Manage models & runtimes remotely",
            "Allow paired computers to download models, install runtimes, and change the shared speech model.",
            prefs.model_management,
            |p, v| p.model_management = Some(v),
            |p, v| p.model_management = v,
        ))
        .child(host_perm_switch(
            t,
            "hp-cleanup",
            "AI cleanup and rewrites",
            "Share this computer's configured AI text cleanup provider.",
            prefs.text_cleanup,
            |p, v| p.text_cleanup = Some(v),
            |p, v| p.text_cleanup = v,
        ))
        .child(host_perm_switch(
            t,
            "hp-mtg-ai",
            "Meeting AI and speaker ID",
            "Share this computer's meeting note taker and speaker diarization.",
            prefs.meeting_ai,
            |p, v| p.meeting_ai = Some(v),
            |p, v| p.meeting_ai = v,
        ))
        .child(host_perm_switch(
            t,
            "hp-judge",
            "Fast judgments",
            "Share fast LLM classification / routing judgments.",
            prefs.fast_judgments,
            |p, v| p.fast_judgments = Some(v),
            |p, v| p.fast_judgments = v,
        ))
        .child(host_perm_switch(
            t,
            "hp-wt",
            "Walkthrough write-ups",
            "Share AI write-up generation for paired walkthroughs.",
            prefs.walkthrough_writeup,
            |p, v| p.walkthrough_writeup = Some(v),
            |p, v| p.walkthrough_writeup = v,
        ))
        .child(host_perm_switch(
            t,
            "hp-ask",
            "Agent Ask (Quick Answer without tools)",
            "Allow paired computers to ask a local coding agent without tool execution.",
            prefs.agent_ask,
            |p, v| p.agent_ask = Some(v),
            |p, v| p.agent_ask = v,
        ))
        .child(host_perm_switch(
            t,
            "hp-hide-names",
            "Hide computer names in shared host stats",
            "Paired computers see each other as Computer 1, Computer 2 in shared statistics.",
            prefs.hide_stats_names,
            |p, v| p.hide_stats_names = Some(v),
            |p, v| p.hide_stats_names = v,
        ))
        .child(host_perm_switch(
            t,
            "hp-ts-trust",
            "Pair my Tailscale computers without a code",
            "Devices signed in as the same personal Tailscale owner can pair directly.",
            prefs.tailscale_trust,
            |p, v| p.tailscale_trust = Some(v),
            |p, v| p.tailscale_trust = v,
        ))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(
                    text(if hosting {
                        "Host TLS Port (stop sharing to change)"
                    } else {
                        "Host TLS Port (1–65535)"
                    })
                    .font(font(12.0, 520.0))
                    .color(t.muted),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(
                            single_line_input(
                                t,
                                "hp-port-input",
                                "47821",
                                &s.rem_deep.host_port_input,
                                |s| &mut s.rem_deep.host_port_input,
                            )
                            .w(96.0),
                        )
                        .child(
                            pill_button(t, "hp-port-save", "Save Port", None, false).on_press(
                                move |s: &mut AppState, tx: &mut Tx| {
                                    if hosting {
                                        s.toast(
                                            "Stop Host sharing before changing the port",
                                            ToastTone::Warning,
                                            tx,
                                        );
                                        return;
                                    }
                                    match s.rem_deep.host_port_input.text.trim().parse::<u16>() {
                                        Ok(p) if p >= 1 => {
                                            if let Some(b) = s.backend.clone() {
                                                b.patch_remote_host_prefs(RemoteHostPrefsPatch {
                                                    host_port: Some(p),
                                                    ..Default::default()
                                                });
                                                s.toast(
                                                    format!("Saved host port {p}"),
                                                    ToastTone::Success,
                                                    tx,
                                                );
                                            }
                                        }
                                        _ => s.toast(
                                            "Enter a port between 1 and 65535",
                                            ToastTone::Warning,
                                            tx,
                                        ),
                                    }
                                },
                            ),
                        ),
                ),
        );

    c
}

fn host_perm_switch(
    t: &Theme,
    key: &'static str,
    title: &'static str,
    detail: &'static str,
    on: bool,
    set_patch: fn(&mut RemoteHostPrefsPatch, bool),
    set_local: fn(&mut crate::state_remote::RemoteHostPrefs, bool),
) -> El {
    row()
        .key(key)
        .w_full()
        .py(4.0)
        .center_y()
        .justify_between()
        .gap(12.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(text(title).font(font(12.5, 560.0)).color(t.text))
                .child(
                    text(detail)
                        .font(font(11.5, 420.0))
                        .color(t.muted)
                        .wrap()
                        .w_full(),
                ),
        )
        .child(switch(t, format!("{key}-sw"), title, on, move |s, _| {
            let next = !on;
            set_local(&mut s.rem_deep.host_prefs, next);
            let mut patch = RemoteHostPrefsPatch::default();
            set_patch(&mut patch, next);
            if let Some(b) = s.backend.clone() {
                b.patch_remote_host_prefs(patch);
            }
        }))
}

// ---------------------------------------------------------------------------
// Full RemotePairModal (`RemotePairModal.tsx` parity)
// ---------------------------------------------------------------------------

fn remote_pair_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let dw = (w - 48.0).min(860.0);
    let dh = (h - 48.0).min(680.0);
    let tab = s.rem_deep.pair_modal_tab;
    let rs = s.remote_status.as_ref();

    let role_tabs = row()
        .w_full()
        .gap(8.0)
        .child(
            pill_button(
                t,
                "pm-tab-client",
                match rs.and_then(|r| r.paired_host_name.as_deref()) {
                    Some(name) => format!("Use Remote Host · {name}"),
                    None => "Use a Remote Host".into(),
                },
                Some(&icons::WIFI),
                tab == PairModalTab::Client,
            )
            .grow(1.0)
            .on_press(|s: &mut AppState| {
                s.rem_deep.pair_modal_tab = PairModalTab::Client;
            }),
        )
        .child(
            pill_button(
                t,
                "pm-tab-host",
                if rs.is_some_and(|r| r.host_mode_enabled) {
                    format!(
                        "Host Mode · Sharing :{}",
                        rs.map_or(47821, |r| r.host_bind_port)
                    )
                } else {
                    "Host Mode (Share This PC)".into()
                },
                Some(&icons::SERVER),
                tab == PairModalTab::Host,
            )
            .grow(1.0)
            .on_press(|s: &mut AppState| {
                s.rem_deep.pair_modal_tab = PairModalTab::Host;
                if let Some(b) = s.backend.clone() {
                    b.get_remote_invite();
                }
            }),
        );

    let tab_body = match tab {
        PairModalTab::Client => pair_modal_client_tab(s, t),
        PairModalTab::Host => pair_modal_host_tab(s, t),
    };

    let body = col()
        .w_full()
        .h_full()
        .child(
            col()
                .w_full()
                .px(20.0)
                .py(12.0)
                .gap(8.0)
                .child(
                    text("Mutually authenticated TLS WebSocket (/openwhisper/v1/engine) on LAN or Tailscale")
                        .font(font(12.0, 440.0))
                        .color(t.muted),
                )
                .child(role_tabs),
        )
        .child(divider(t))
        .child(scroll_area(
            "pair-modal-scroll",
            col().w_full().padding(20.0).gap(14.0).child(tab_body),
        ));

    modal_shell(
        t,
        "remote-pair-modal",
        "Remote Engine & Host Mode",
        (dw, dh),
        |s, _| {
            if let Some(ch) = s.rem_deep.pair_challenge.take()
                && let Some(b) = s.backend.clone()
            {
                b.confirm_remote_pair(ch.request_id, false);
            }
            s.rem_deep.pair_busy = false;
            s.remote_extra.pair_modal_open = false;
        },
        body,
    )
}

fn pair_modal_client_tab(s: &AppState, t: &Theme) -> El {
    let rs = s.remote_status.as_ref();
    let mut stack = col().key("pm-client-stack").w_full().gap(12.0);

    // Pending credential-store recovery
    if let Some(save) = rs.and_then(|r| r.pending_pairing_save.as_ref()) {
        stack = stack.child(pairing_recovery_card(
            s,
            t,
            "pm-rec",
            save,
            rs.and_then(|r| r.paired_host_name.as_deref()),
        ));
    }

    // Currently paired host card + 15-min History & MCP grants + Record Transfer
    if let Some(host_name) = rs.and_then(|r| r.paired_host_name.as_deref()) {
        let connected = rs.is_some_and(|r| r.connected);
        let addr = rs
            .and_then(|r| r.paired_host_address.as_deref())
            .unwrap_or("—");
        let via_ts = rs.is_some_and(|r| r.via_tailscale);
        let hist_active = rs.is_some_and(|r| r.history_grant.active);
        let mcp_active = rs.is_some_and(|r| r.mcp_grant.active);
        let peer_for_hist = Some(host_name.to_string());
        let peer_for_mcp = Some(host_name.to_string());
        let fp = rs
            .and_then(|r| r.paired_fingerprint.clone())
            .unwrap_or_default();

        let mut paired_card = card(t)
            .key("pm-paired-host-card")
            .gap(10.0)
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
                            .gap(3.0)
                            .child(
                                row()
                                    .gap(6.0)
                                    .center_y()
                                    .child(icon(&icons::SERVER, 15.0).color(if connected {
                                        t.green_text
                                    } else {
                                        t.amber_text
                                    }))
                                    .child(
                                        text(host_name.to_string())
                                            .font(font(14.0, 650.0))
                                            .color(t.text),
                                    )
                                    .child(badge(
                                        if connected {
                                            "Connected"
                                        } else {
                                            "Paired (Offline)"
                                        },
                                        if connected {
                                            t.green_text
                                        } else {
                                            t.amber_text
                                        },
                                        if connected {
                                            t.green_wash
                                        } else {
                                            t.amber_wash
                                        },
                                    ))
                                    .child(if via_ts {
                                        badge("Tailscale", t.accent_soft, t.tint)
                                    } else {
                                        el()
                                    }),
                            )
                            .child(
                                text(format!("wss://{addr}/openwhisper/v1/engine"))
                                    .font(font(11.5, 440.0))
                                    .color(t.muted)
                                    .selectable(true),
                            ),
                    )
                    .child(
                        row()
                            .gap(6.0)
                            .child(
                                pill_button(
                                    t,
                                    "pm-use-dict",
                                    "Use for Dictation",
                                    Some(&icons::MIC),
                                    true,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        if !fp.is_empty()
                                            && let Some(b) = s.backend.clone()
                                        {
                                            b.move_remote_routes(RouteChange {
                                                fingerprint: fp.clone(),
                                                to_host: true,
                                                dictation: true,
                                                meetings: false,
                                                ai: Vec::new(),
                                                meeting_services: None,
                                            });
                                        }
                                    },
                                ),
                            )
                            .child(
                                danger_button(
                                    t,
                                    "pm-forget-host",
                                    "Forget Host",
                                    Some(&icons::TRASH),
                                )
                                .on_press(|s: &mut AppState| {
                                    s.confirm_dialog = Some(crate::state::ConfirmDialogState {
                                        title: "Forget paired remote host?".into(),
                                        message: "This removes the saved TLS pairing and returns dictation and AI routing to this computer.".into(),
                                        confirm_label: "Forget Host".into(),
                                        danger: true,
                                        action: crate::state::ConfirmAction::ForgetRemoteHost,
                                    });
                                }),
                            ),
                    ),
            )
            .child(remote_link_wire(
                t,
                "pm-link-wire",
                connected,
                rs.is_some_and(|r| r.reconnecting),
                s.rem_deep.link_activity,
                rs.map_or(0, |r| r.link_beat),
                s.rem_deep.link_pulse_phase,
            ))
            .child(divider(t))
            // Peer History 15m Grant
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
                                text("Peer History Session (Read-Only · 15 min)")
                                    .font(font(12.5, 600.0))
                                    .color(t.text),
                            )
                            .child(
                                text(format!(
                                    "Temporarily browse up to 20 saved dictations from {host_name}."
                                ))
                                .font(font(11.5, 420.0))
                                .color(t.muted),
                            ),
                    )
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(badge(
                                format_remaining_iso(
                                    rs.and_then(|r| r.history_grant.expires_at.as_deref()),
                                ),
                                if hist_active { t.green_text } else { t.muted },
                                if hist_active { t.green_wash } else { t.field },
                            ))
                            .child(if hist_active {
                                pill_button(t, "pm-rev-hist", "Revoke", None, false).on_press(
                                    |s: &mut AppState| {
                                        if let Some(b) = s.backend.clone() {
                                            b.revoke_remote_session("history".into());
                                        }
                                    },
                                )
                            } else {
                                pill_button(t, "pm-gr-hist", "Grant 15m", None, true).on_press(
                                    move |s: &mut AppState| {
                                        if let Some(b) = s.backend.clone() {
                                            b.grant_remote_session(
                                                "history".into(),
                                                peer_for_hist.clone(),
                                                Some(15),
                                            );
                                        }
                                    },
                                )
                            }),
                    ),
            );

        if hist_active {
            let mut ph_box = col()
                .key("pm-peer-history-box")
                .w_full()
                .padding(10.0)
                .gap(6.0)
                .radius(9.0)
                .fill(t.sunken)
                .border(1.0, t.border)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            text(format!(
                                "Peer History ({} items · read-only)",
                                s.rem_deep.peer_history.len()
                            ))
                            .font(font(12.0, 620.0))
                            .color(t.text),
                        )
                        .child(
                            pill_button(
                                t,
                                "pm-ph-refresh",
                                if s.rem_deep.peer_history_loading {
                                    "Loading…"
                                } else {
                                    "Refresh"
                                },
                                Some(&icons::REFRESH),
                                false,
                            )
                            .on_press(|s: &mut AppState| {
                                s.rem_deep.peer_history_loading = true;
                                if let Some(b) = s.backend.clone() {
                                    b.list_peer_history(Some(20));
                                }
                            }),
                        ),
                );
            if s.rem_deep.peer_history.is_empty() {
                ph_box = ph_box.child(
                    text("No peer dictations available in this 15-minute session.")
                        .font(font(11.5, 420.0))
                        .color(t.muted),
                );
            } else {
                for item in s.rem_deep.peer_history.iter().take(12) {
                    let cp_key = format!("pm-ph-cp-{}", item.id);
                    let cp_text = item.text.clone();
                    ph_box = ph_box.child(
                        row()
                            .key(format!("pm-ph-row-{}", item.id))
                            .w_full()
                            .py(4.0)
                            .center_y()
                            .justify_between()
                            .gap(8.0)
                            .child(
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .gap(1.0)
                                    .child(
                                        text(item.title.clone())
                                            .font(font(12.0, 600.0))
                                            .color(t.text)
                                            .truncate(),
                                    )
                                    .child(
                                        text(item.text.clone())
                                            .font(font(11.5, 420.0))
                                            .color(t.muted)
                                            .truncate()
                                            .w_full(),
                                    ),
                            )
                            .child(
                                icon_button(
                                    t,
                                    format!("pm-ph-btn-{}", item.id),
                                    "Copy transcript",
                                    &icons::COPY,
                                    t.muted,
                                    26.0,
                                )
                                .on_press(
                                    move |s: &mut AppState, tx: &mut Tx| {
                                        s.copy_text(cp_key.clone(), cp_text.clone(), tx);
                                    },
                                ),
                            ),
                    );
                }
            }
            paired_card = paired_card.child(ph_box);
        }

        // Peer MCP 15m Grant
        let mcp_port = rs.map_or(8767, |r| r.mcp_grant.port);
        let mcp_token = rs.and_then(|r| r.mcp_grant.host_token.clone());
        let mut mcp_left = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(
                text(format!(
                    "Peer MCP Session (Read-Only · 15 min · Port {mcp_port})"
                ))
                .font(font(12.5, 600.0))
                .color(t.text),
            )
            .child(
                text("Lets local assistants query paired host records without write or mic permissions.")
                    .font(font(11.5, 420.0))
                    .color(t.muted),
            );
        if mcp_active && let Some(tok) = mcp_token {
            let tok_cp = tok.clone();
            let shown = if s.mcp_token_revealed {
                tok
            } else {
                let tail: String = tok
                    .chars()
                    .rev()
                    .take(4)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                format!("••••••••••••{tail}")
            };
            mcp_left = mcp_left.child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        text(format!("Token: {shown}"))
                            .font(font(11.0, 500.0))
                            .color(t.accent_soft)
                            .truncate(),
                    )
                    .child(
                        pill_button(
                            t,
                            "pm-reveal-mcp-tok",
                            if s.mcp_token_revealed {
                                "Hide"
                            } else {
                                "Reveal"
                            },
                            None,
                            false,
                        )
                        .on_press(|s: &mut AppState| {
                            s.mcp_token_revealed = !s.mcp_token_revealed;
                        }),
                    )
                    .child(
                        pill_button(t, "pm-copy-mcp-tok", "Copy", Some(&icons::COPY), false)
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                s.copy_text("pm-mcp-token", tok_cp.clone(), tx);
                            }),
                    ),
            );
        }
        paired_card = paired_card
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .gap(8.0)
                    .child(mcp_left)
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(badge(
                                format_remaining_iso(
                                    rs.and_then(|r| r.mcp_grant.expires_at.as_deref()),
                                ),
                                if mcp_active { t.green_text } else { t.muted },
                                if mcp_active { t.green_wash } else { t.field },
                            ))
                            .child(if mcp_active {
                                pill_button(t, "pm-rev-mcp", "Revoke", None, false).on_press(
                                    |s: &mut AppState| {
                                        if let Some(b) = s.backend.clone() {
                                            b.revoke_remote_session("mcp".into());
                                        }
                                    },
                                )
                            } else {
                                pill_button(t, "pm-gr-mcp", "Grant 15m", None, true).on_press(
                                    move |s: &mut AppState| {
                                        s.confirm_dialog = Some(crate::state::ConfirmDialogState {
                                            title: "Grant 15-minute Peer MCP access?".into(),
                                            message: "Allows local MCP assistants on this computer to query records from your paired remote host (read-only) for 15 minutes.".into(),
                                            confirm_label: "Grant 15m".into(),
                                            danger: false,
                                            action: crate::state::ConfirmAction::GrantPeerMcpSession {
                                                peer_id: peer_for_mcp.clone(),
                                                minutes: 15,
                                            },
                                        });
                                    },
                                )
                            }),
                    ),
            )
            .child(divider(t))
            .child(record_transfer_widget(s, t, "pm-tx", host_name));

        stack = stack.child(paired_card);
    }

    // Active SAS challenge verification box (`confirm_remote_pair`)
    if let Some(ch) = &s.rem_deep.pair_challenge {
        let cancel_id = ch.request_id.clone();
        stack = stack.child(
            card(t)
                .key("pm-sas-challenge")
                .fill(t.tint)
                .border(1.0, t.accent)
                .gap(10.0)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon(&icons::SHIELD, 16.0).color(t.accent_soft))
                        .child(
                            text(format!("Waiting for {} to approve", ch.host_name))
                                .font(font(14.0, 650.0))
                                .color(t.text),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .center()
                        .py(8.0)
                        .radius(10.0)
                        .fill(t.surface)
                        .border(1.0, t.border)
                        .child(
                            text(format_sas_spaced(&ch.sas_code))
                                .font(font(30.0, 760.0))
                                .color(t.accent_soft)
                                .selectable(true),
                        ),
                )
                .child(
                    text(format!(
                        "On {}, choose Allow if these 6 digits match. Certificate fingerprint: {}",
                        ch.host_name,
                        format_short_fingerprint(&ch.fingerprint)
                    ))
                    .font(font(12.0, 440.0))
                    .color(t.body)
                    .wrap()
                    .w_full(),
                )
                .child(row().justify_end().child(
                    danger_button(t, "pm-sas-cancel", "Cancel Request", Some(&icons::X)).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.confirm_remote_pair(cancel_id.clone(), false);
                            } else {
                                s.rem_deep.pair_challenge = None;
                                s.rem_deep.pair_busy = false;
                            }
                        },
                    ),
                )),
        );
    } else if s.rem_deep.pair_busy {
        stack = stack.child(
            card(t).key("pm-pair-connecting").child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(icon(&icons::WIFI, 15.0).color(t.accent_soft))
                    .child(
                        text("Connecting to remote host…")
                            .font(font(13.0, 560.0))
                            .color(t.text),
                    ),
            ),
        );
    }

    if let Some(err) = &s.rem_deep.pair_error {
        stack = stack.child(
            text(err.clone())
                .font(font(12.0, 520.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    // Tailscale status & download strip
    let tn = s.rem_deep.tailnet.as_ref();
    let tn_running = tn.is_some_and(|x| x.state == "running" && x.address.is_some());
    stack = stack.child(
        row()
            .key("pm-tailnet-strip")
            .w_full()
            .padding(10.0)
            .radius(10.0)
            .fill(t.surface)
            .border(1.0, t.border)
            .center_y()
            .justify_between()
            .gap(8.0)
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(icon(&icons::GLOBE, 15.0).color(if tn_running {
                        t.green_text
                    } else {
                        t.muted
                    }))
                    .child(
                        text(match tn {
                            Some(x) if tn_running => format!(
                                "Tailscale online · {} ({})",
                                x.name,
                                x.address.as_deref().unwrap_or("")
                            ),
                            Some(x) => format!("Tailscale: {}", x.state),
                            None => "Tailscale lets you connect across networks.".into(),
                        })
                        .font(font(12.0, 500.0))
                        .color(t.body),
                    ),
            )
            .child(
                row()
                    .gap(6.0)
                    .child(
                        pill_button(t, "pm-ts-refresh", "Check", Some(&icons::REFRESH), false)
                            .on_press(|s: &mut AppState| {
                                s.rem_deep.tailnet_loading = true;
                                if let Some(b) = s.backend.clone() {
                                    b.get_remote_tailnet_status();
                                }
                            }),
                    )
                    .child(if !tn_running {
                        pill_button(
                            t,
                            "pm-ts-dl",
                            "Get Tailscale",
                            Some(&icons::EXTERNAL_LINK),
                            false,
                        )
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.open_tailscale_download();
                            }
                        })
                    } else {
                        el()
                    }),
            ),
    );

    // Nearby LAN & Tailscale Discovery
    let mut nearby_card = card(t).key("pm-nearby-card").gap(10.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "NEARBY COMPUTERS (LAN & TAILSCALE)"))
            .child(
                row()
                    .gap(6.0)
                    .child(
                        pill_button(t, "pm-scan-sweep", "Check Every Address", None, false)
                            .on_press(|s: &mut AppState| {
                                if s.remote_extra.scanning_hosts {
                                    return;
                                }
                                s.remote_extra.scanning_hosts = true;
                                if let Some(b) = s.backend.clone() {
                                    b.scan_remote_hosts_sweep(true);
                                }
                            }),
                    )
                    .child(
                        pill_button(
                            t,
                            "pm-scan-fast",
                            if s.remote_extra.scanning_hosts {
                                "Scanning…"
                            } else {
                                "Search Again"
                            },
                            Some(&icons::SEARCH),
                            false,
                        )
                        .on_press(|s: &mut AppState| {
                            if s.remote_extra.scanning_hosts {
                                return;
                            }
                            s.remote_extra.scanning_hosts = true;
                            if let Some(b) = s.backend.clone() {
                                b.scan_remote_hosts_sweep(false);
                            }
                        }),
                    ),
            ),
    );
    if let Some(msg) = &s.rem_deep.scan_message {
        nearby_card = nearby_card.child(text(msg.clone()).font(font(12.0, 440.0)).color(t.muted));
    }
    if s.remote_extra.nearby_hosts.is_empty() {
        nearby_card = nearby_card.child(
            text("Click Search Again to discover OpenWhisper computers on your local network or Tailscale.")
                .font(font(12.0, 420.0))
                .color(t.muted),
        );
    } else {
        for host in &s.remote_extra.nearby_hosts {
            let h_addr = host.address.clone();
            let h_name = host.name.clone();
            let h_ts = host.can_pair_without_code || host.via_tailscale;
            let direct_ok = host.approval || host.can_pair_without_code;
            let compatible = host.compatible;
            let pair_busy = s.rem_deep.pair_busy;
            nearby_card = nearby_card.child(
                row()
                    .key(format!("pm-host-{}", host.id))
                    .w_full()
                    .padding(10.0)
                    .radius(9.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .center_y()
                    .justify_between()
                    .gap(8.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                row()
                                    .gap(6.0)
                                    .center_y()
                                    .child(
                                        icon(
                                            if host.via_tailscale {
                                                &icons::GLOBE
                                            } else {
                                                &icons::WIFI
                                            },
                                            14.0,
                                        )
                                        .color(
                                            if host.via_tailscale {
                                                t.accent_soft
                                            } else {
                                                t.green_text
                                            },
                                        ),
                                    )
                                    .child(
                                        text(host.name.clone())
                                            .font(font(13.0, 620.0))
                                            .color(t.text),
                                    )
                                    .child(badge(
                                        format!(
                                            "{} · {}ms",
                                            if host.via_tailscale {
                                                "Tailscale"
                                            } else {
                                                "LAN"
                                            },
                                            host.latency_ms
                                        ),
                                        t.accent_soft,
                                        t.tint,
                                    ))
                                    .child(if !compatible {
                                        badge("Incompatible", t.red_text, t.red_wash)
                                    } else {
                                        el()
                                    }),
                            )
                            .child(
                                text(format!("{} · {}", host.address, host.engine_label))
                                    .font(font(11.5, 420.0))
                                    .color(t.muted)
                                    .truncate(),
                            ),
                    )
                    .child(
                        pill_button(
                            t,
                            format!("pm-conn-{}", host.id),
                            if direct_ok { "Connect" } else { "Use a code" },
                            Some(&icons::PLUG),
                            compatible && direct_ok,
                        )
                        .on_press(move |s: &mut AppState| {
                            if !compatible || pair_busy {
                                return;
                            }
                            if direct_ok {
                                s.rem_deep.pair_busy = true;
                                s.rem_deep.pair_error = None;
                                if let Some(b) = s.backend.clone() {
                                    b.request_remote_pair(
                                        h_addr.clone(),
                                        Some(h_name.clone()),
                                        None,
                                        Some(h_ts),
                                    );
                                }
                            } else {
                                s.remote_pair_host_input = TextEdit::new(&h_addr);
                                s.remote_pair_code_input = TextEdit::new("");
                            }
                        }),
                    ),
            );
        }
    }
    stack = stack.child(nearby_card);

    // Manual Address + Optional 6-Digit Code pairing
    if !s.rem_deep.pair_busy {
        stack = stack.child(
            card(t)
                .key("pm-manual-pair-card")
                .gap(8.0)
                .child(section_label(t, "MANUAL ADDRESS & 6-DIGIT CODE"))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(
                            single_line_input(
                                t,
                                "pm-manual-addr",
                                "192.168.1.42:47821 or host.ts.net",
                                &s.remote_pair_host_input,
                                |s| &mut s.remote_pair_host_input,
                            )
                            .grow(1.4),
                        )
                        .child(
                            single_line_input(
                                t,
                                "pm-manual-code",
                                "6-digit code (optional)",
                                &s.remote_pair_code_input,
                                |s| &mut s.remote_pair_code_input,
                            )
                            .grow(1.0),
                        )
                        .child(
                            pill_button(t, "pm-manual-go", "Pair", Some(&icons::PLUG), true)
                                .on_press(|s: &mut AppState, tx: &mut Tx| {
                                    let addr = s.remote_pair_host_input.text.trim().to_string();
                                    if addr.is_empty() {
                                        s.toast(
                                            "Enter a host address first",
                                            ToastTone::Warning,
                                            tx,
                                        );
                                        return;
                                    }
                                    let code_raw = s.remote_pair_code_input.text.trim().to_string();
                                    let code = (!code_raw.is_empty()).then_some(code_raw);
                                    let via_ts =
                                        addr.starts_with("100.") || addr.contains(".ts.net");
                                    s.rem_deep.pair_busy = true;
                                    s.rem_deep.pair_error = None;
                                    if let Some(b) = s.backend.clone() {
                                        b.request_remote_pair(addr, None, code, Some(via_ts));
                                    }
                                }),
                        ),
                ),
        );
    }

    // Paste invite link card inside RemotePairModal too!
    stack = stack.child(use_invite_card(s, t, "pm-use-invite"));

    stack
}

fn pair_modal_host_tab(s: &AppState, t: &Theme) -> El {
    let rs = s.remote_status.as_ref();
    let hosting = rs.is_some_and(|r| r.host_mode_enabled);
    let port = rs.map_or(47821, |r| r.host_bind_port);
    let fp = rs.and_then(|r| r.host_fingerprint.as_deref());
    let code = rs.and_then(|r| r.active_pairing_code.clone());
    let code_exp = rs.and_then(|r| r.active_pairing_code_expires_at.clone());
    let clients = rs.map(|r| r.connected_clients.as_slice()).unwrap_or(&[]);
    let approval = s
        .rem_deep
        .live_pending_approval
        .as_ref()
        .or_else(|| rs.and_then(|r| r.pending_approval.as_ref()));

    let mut stack = col().key("pm-host-stack").w_full().gap(12.0).child(
        card(t).gap(8.0).child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(format!("Enable Host Mode (Port {port})"))
                                .font(font(14.0, 650.0))
                                .color(t.text),
                        )
                        .child(
                            text(match fp {
                                Some(f) => format!("TLS Fingerprint: {f}"),
                                None => {
                                    "Share this computer's speech engine over LAN or Tailscale."
                                        .into()
                                }
                            })
                            .font(font(11.5, 440.0))
                            .color(t.muted)
                            .selectable(true),
                        ),
                )
                .child(switch(
                    t,
                    "pm-host-mode-sw",
                    "Enable Remote Host Mode",
                    hosting,
                    move |s, _| {
                        if let Some(b) = s.backend.clone() {
                            b.set_remote_host_mode(!hosting);
                        }
                    },
                )),
        ),
    );

    if hosting {
        // 6-digit code box
        let mut code_card = card(t).key("pm-host-code-card").gap(10.0).child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(section_label(t, "6-DIGIT PAIRING CODE"))
                .child(
                    row()
                        .gap(6.0)
                        .child(if code.is_some() {
                            pill_button(
                                t,
                                "pm-host-cancel-code",
                                "Cancel Code",
                                Some(&icons::X),
                                false,
                            )
                            .on_press(|s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.cancel_remote_pair_code();
                                }
                            })
                        } else {
                            el()
                        })
                        .child(
                            pill_button(
                                t,
                                "pm-host-gen-code",
                                "Generate Code",
                                Some(&icons::KEY),
                                true,
                            )
                            .on_press(|s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.generate_remote_pair_code();
                                }
                            }),
                        ),
                ),
        );
        if let Some(cval) = code {
            let cp = cval.clone();
            code_card = code_card.child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        text(format_sas_spaced(&cval))
                            .font(font(26.0, 750.0))
                            .color(t.accent_soft)
                            .selectable(true),
                    )
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(badge(
                                format_remaining_iso(code_exp.as_deref()),
                                t.amber_text,
                                t.amber_wash,
                            ))
                            .child(
                                pill_button(
                                    t,
                                    "pm-host-copy-code",
                                    "Copy",
                                    Some(&icons::COPY),
                                    false,
                                )
                                .on_press(
                                    move |s: &mut AppState, tx: &mut Tx| {
                                        s.copy_text("pm-host-code", cp.clone(), tx);
                                    },
                                ),
                            ),
                    ),
            );
        }
        stack = stack
            .child(code_card)
            .child(invite_card_body(s, t, "pm-host", hosting));

        if let Some(req) = approval {
            stack = stack.child(pending_approval_banner(
                t,
                "pm-host",
                req,
                s.rem_deep.host_busy,
            ));
        }
    }

    // Connected clients list
    let mut cl_card = card(t).key("pm-host-clients-card").gap(8.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "PAIRED CLIENTS"))
            .child(badge(format!("{}", clients.len()), t.muted, t.field)),
    );
    if clients.is_empty() {
        cl_card = cl_card.child(empty_state(
            t,
            &icons::MONITOR,
            "No paired computers yet",
            "Generate a 6-digit code or invite above to pair another device.",
        ));
    } else {
        for cl in clients {
            let cid = cl.id.clone();
            let cname = cl.name.clone();
            let cid_r = cl.id.clone();
            let cname_r = cl.name.clone();
            cl_card = cl_card.child(
                row()
                    .key(format!("pm-cl-{}", cl.id))
                    .w_full()
                    .padding(9.0)
                    .radius(9.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .center_y()
                    .justify_between()
                    .child(
                        col()
                            .gap(2.0)
                            .child(
                                row()
                                    .gap(6.0)
                                    .center_y()
                                    .child(
                                        text(cl.name.clone()).font(font(13.0, 620.0)).color(t.text),
                                    )
                                    .child(badge(
                                        if cl.online { "Connected" } else { "Offline" },
                                        if cl.online { t.green_text } else { t.muted },
                                        if cl.online { t.green_wash } else { t.surface },
                                    )),
                            )
                            .child(
                                text(cl.address.clone())
                                    .font(font(11.5, 420.0))
                                    .color(t.muted),
                            ),
                    )
                    .child(
                        row()
                            .gap(6.0)
                            .child(
                                pill_button(
                                    t,
                                    format!("pm-cl-ren-{}", cl.id),
                                    "Rename",
                                    Some(&icons::EDIT),
                                    false,
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        s.rem_deep.rename_input = TextEdit::new(&cname_r);
                                        s.rem_deep.rename_modal = Some(RenameModalState {
                                            client_id: Some(cid_r.clone()),
                                            original_name: cname_r.clone(),
                                            busy: false,
                                            error: None,
                                        });
                                    },
                                ),
                            )
                            .child(
                                danger_button(
                                    t,
                                    format!("pm-cl-rev-{}", cl.id),
                                    "Revoke",
                                    Some(&icons::TRASH),
                                )
                                .on_press(
                                    move |s: &mut AppState| {
                                        if let Some(b) = s.backend.clone() {
                                            b.revoke_remote_client(cid.clone(), cname.clone());
                                        }
                                    },
                                ),
                            ),
                    ),
            );
        }
    }
    stack.child(cl_card)
}

// ---------------------------------------------------------------------------
// Secondary Remote Modals (Approval, Invite Preview, Rename, Folder Editor,
// Recover Records, MCP Grant, Paired Meeting, Host Models & Confirm)
// ---------------------------------------------------------------------------

fn standalone_approval_modal(
    s: &AppState,
    t: &Theme,
    approval: &RemotePendingApproval,
    [w, h]: [f32; 2],
) -> El {
    let dw = (w - 48.0).min(500.0);
    let dh = (h - 48.0).min(300.0);
    let body = col()
        .w_full()
        .padding(18.0)
        .gap(10.0)
        .child(pending_approval_banner(
            t,
            "standalone-ap",
            approval,
            s.rem_deep.host_busy,
        ));
    modal_shell(
        t,
        "incoming-pair-approval-modal",
        "Incoming Pairing Request",
        (dw, dh),
        |s, _| {
            s.rem_deep.live_pending_approval = None;
        },
        body,
    )
}

fn invite_preview_modal(
    s: &AppState,
    t: &Theme,
    raw_link: &str,
    preview: &ow_app::controller_host::RemoteInvitePreview,
    [w, h]: [f32; 2],
) -> El {
    let dw = (w - 48.0).min(520.0);
    let dh = (h - 48.0).min(360.0);
    let busy = s.rem_deep.invite_accept_busy;
    let raw_owned = raw_link.to_string();
    let replaces = preview.replaces.is_some();
    let pending_save = s
        .remote_status
        .as_ref()
        .and_then(|r| r.pending_pairing_save.as_ref())
        .filter(|sv| sv.fingerprint == preview.fingerprint);

    let mut body = col().w_full().padding(20.0).gap(12.0);
    if let Some(save) = pending_save {
        body = body.child(pairing_recovery_card(
            s,
            t,
            "inv-prev-rec",
            save,
            preview.replaces.as_deref(),
        ));
    } else {
        body = body
            .child(
                text("Pair only with a computer you know. It can receive the audio and text you send it.")
                    .font(font(13.0, 440.0))
                    .color(t.body)
                    .wrap()
                    .w_full(),
            )
            .child(
                col()
                    .w_full()
                    .padding(12.0)
                    .radius(10.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .gap(4.0)
                    .child(
                        text(preview.host_name.clone())
                            .font(font(14.0, 650.0))
                            .color(t.text),
                    )
                    .child(
                        text(format!("Address: {}", preview.address))
                            .font(font(12.0, 480.0))
                            .color(t.muted),
                    )
                    .child(
                        text(format!("Fingerprint: {}", preview.fingerprint))
                            .font(font(12.0, 500.0))
                            .color(t.accent_soft)
                            .selectable(true),
                    ),
            );
        if let Some(old_name) = &preview.replaces {
            body = body.child(
                row()
                    .w_full()
                    .padding(10.0)
                    .radius(9.0)
                    .fill(t.amber_wash)
                    .border(1.0, t.amber.alpha(0.5))
                    .gap(8.0)
                    .center_y()
                    .child(icon(&icons::WARNING, 15.0).color(t.amber_text))
                    .child(
                        text(format!(
                            "This replaces {old_name}, your currently paired computer."
                        ))
                        .font(font(12.0, 540.0))
                        .color(t.amber_text)
                        .wrap()
                        .grow(1.0),
                    ),
            );
        }
        body = body.child(el().grow(1.0)).child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "inv-prev-cancel", "Cancel", None, false).on_press(
                        |s: &mut AppState| {
                            if !s.rem_deep.invite_accept_busy {
                                s.rem_deep.invite_preview = None;
                            }
                        },
                    ),
                )
                .child(
                    pill_button(
                        t,
                        "inv-prev-accept",
                        if busy {
                            "Pairing…"
                        } else if replaces {
                            "Replace and Pair"
                        } else {
                            "Pair Computer"
                        },
                        Some(&icons::CHECK),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        if s.rem_deep.invite_accept_busy {
                            return;
                        }
                        s.rem_deep.invite_accept_busy = true;
                        if let Some(b) = s.backend.clone() {
                            b.accept_remote_invite(raw_owned.clone(), replaces);
                        }
                    }),
                ),
        );
    }

    modal_shell(
        t,
        "invite-preview-modal",
        format!("Pair with {}?", preview.host_name),
        (dw, dh),
        |s, _| {
            if !s.rem_deep.invite_accept_busy {
                s.rem_deep.invite_preview = None;
            }
        },
        body,
    )
}

fn rename_computer_modal(
    s: &AppState,
    t: &Theme,
    modal: &RenameModalState,
    [w, h]: [f32; 2],
) -> El {
    let dw = (w - 48.0).min(460.0);
    let dh = (h - 48.0).min(270.0);
    let cid = modal.client_id.clone();
    let busy = modal.busy;
    let mut body = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(text("Computer name").font(font(12.5, 600.0)).color(t.muted))
        .child(single_line_input(
            t,
            "rename-comp-input",
            "Enter display name…",
            &s.rem_deep.rename_input,
            |s| &mut s.rem_deep.rename_input,
        ));
    if cid.is_none() {
        body = body.child(
            text("Leave blank to restore the host's original computer name.")
                .font(font(11.5, 420.0))
                .color(t.muted),
        );
    }
    if let Some(err) = &modal.error {
        body = body.child(text(err.clone()).font(font(12.0, 520.0)).color(t.red_text));
    }
    body = body.child(el().grow(1.0)).child(
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(
                pill_button(t, "rename-cancel", "Cancel", None, false).on_press(
                    |s: &mut AppState| {
                        s.rem_deep.rename_modal = None;
                    },
                ),
            )
            .child(
                pill_button(
                    t,
                    "rename-save",
                    if busy { "Saving…" } else { "Save Name" },
                    Some(&icons::CHECK),
                    true,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    let next = s.rem_deep.rename_input.text.trim().to_string();
                    if cid.is_some() && next.is_empty() {
                        s.toast("Client name cannot be empty", ToastTone::Warning, tx);
                        return;
                    }
                    if let Some(m) = &mut s.rem_deep.rename_modal {
                        m.busy = true;
                        m.error = None;
                    }
                    if let Some(b) = s.backend.clone() {
                        b.rename_remote_computer(cid.clone(), next);
                    }
                }),
            ),
    );

    modal_shell(
        t,
        "rename-remote-modal",
        format!("Rename {}", modal.original_name),
        (dw, dh),
        |s, _| s.rem_deep.rename_modal = None,
        body,
    )
}

fn host_folder_editor_modal(
    s: &AppState,
    t: &Theme,
    ed: &HostFolderEditorState,
    [w, h]: [f32; 2],
) -> El {
    let dw = (w - 48.0).min(560.0);
    let dh = (h - 48.0).min(340.0);
    let busy = ed.busy;
    let count = ed.affected_records;
    let dev_id_new = ed.device_id.clone();
    let dev_id_move = ed.device_id.clone();
    let is_reset = ed.reset;

    let mut body = col().w_full().padding(20.0).gap(12.0);
    if is_reset {
        body = body.child(
            text(format!(
                "Reset {} back to its default storage location?",
                ed.computer_name
            ))
            .font(font(13.5, 600.0))
            .color(t.text),
        );
    } else {
        body = body
            .child(
                text("Save folder path")
                    .font(font(12.0, 580.0))
                    .color(t.muted),
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        single_line_input(
                            t,
                            "host-folder-path-input",
                            "Enter a full folder path…",
                            &s.rem_deep.folder_path_input,
                            |s| &mut s.rem_deep.folder_path_input,
                        )
                        .grow(1.0),
                    )
                    .child(
                        pill_button(
                            t,
                            "host-folder-browse",
                            "Browse…",
                            Some(&icons::FOLDER),
                            false,
                        )
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.pick_host_folder();
                            }
                        }),
                    ),
            );
    }

    if ed.device_id.is_none() {
        body = body.child(
            text("Computers with a custom folder keep their current location.")
                .font(font(12.0, 420.0))
                .color(t.muted),
        );
    }
    if count > 0 {
        body = body.child(
            text(format!(
                "{count} saved record{} ({}). Choose \"New records only\" to leave existing files in place and keep them readable.",
                if count == 1 { "" } else { "s" },
                format_bytes(ed.affected_bytes)
            ))
            .font(font(12.0, 440.0))
            .color(t.body)
            .wrap()
            .w_full(),
        );
    }
    if let Some(err) = &ed.error {
        body = body.child(
            text(err.clone())
                .font(font(12.0, 520.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    let mut footer = row().w_full().justify_end().gap(8.0).child(
        pill_button(t, "hf-ed-cancel", "Cancel", None, false).on_press(move |s: &mut AppState| {
            if !busy {
                s.rem_deep.folder_editor = None;
            }
        }),
    );
    if count > 0 {
        footer = footer.child(
            pill_button(t, "hf-ed-new-only", "New records only", None, false).on_press(
                move |s: &mut AppState, tx: &mut Tx| {
                    let path = if is_reset {
                        String::new()
                    } else {
                        s.rem_deep.folder_path_input.text.trim().to_string()
                    };
                    if !is_reset && path.is_empty() {
                        s.toast(
                            "Choose or enter a folder path first",
                            ToastTone::Warning,
                            tx,
                        );
                        return;
                    }
                    if let Some(e) = &mut s.rem_deep.folder_editor {
                        e.busy = true;
                        e.error = None;
                    }
                    if let Some(b) = s.backend.clone() {
                        b.set_host_folder(HostFolderChange {
                            device_id: dev_id_new.clone(),
                            path,
                            move_existing: false,
                        });
                    }
                },
            ),
        );
    }
    footer = footer.child(
        pill_button(
            t,
            "hf-ed-save",
            if busy {
                "Updating…"
            } else if count > 0 {
                "Move existing records"
            } else {
                "Save Folder"
            },
            Some(&icons::CHECK),
            true,
        )
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            let path = if is_reset {
                String::new()
            } else {
                s.rem_deep.folder_path_input.text.trim().to_string()
            };
            if !is_reset && path.is_empty() {
                s.toast(
                    "Choose or enter a folder path first",
                    ToastTone::Warning,
                    tx,
                );
                return;
            }
            if let Some(e) = &mut s.rem_deep.folder_editor {
                e.busy = true;
                e.error = None;
            }
            if let Some(b) = s.backend.clone() {
                b.set_host_folder(HostFolderChange {
                    device_id: dev_id_move.clone(),
                    path,
                    move_existing: count > 0,
                });
            }
        }),
    );

    body = body.child(el().grow(1.0)).child(footer);

    modal_shell(
        t,
        "host-folder-editor-modal",
        if ed.device_id.is_some() {
            format!("Save folder for {}", ed.computer_name)
        } else {
            "Main host folder".into()
        },
        (dw, dh),
        |s, _| {
            if !s.rem_deep.folder_editor.as_ref().is_some_and(|e| e.busy) {
                s.rem_deep.folder_editor = None;
            }
        },
        body,
    )
}

fn recover_host_records_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let dw = (w - 48.0).min(580.0);
    let dh = (h - 48.0).min(460.0);
    let rm = &s.rem_deep.recover_modal;
    let computers = s
        .rem_deep
        .host_folders
        .as_ref()
        .map(|f| f.computers.as_slice())
        .unwrap_or(&[]);
    let former: Vec<&ComputerFolder> = computers
        .iter()
        .filter(|c| c.records > 0 && !c.paired && c.assigned_to.is_none())
        .collect();
    let paired: Vec<&ComputerFolder> = computers.iter().filter(|c| c.paired).collect();

    let mut content = col().w_full().padding(20.0).gap(12.0);
    if paired.is_empty() {
        content = content.child(empty_state(
            t,
            &icons::MONITOR,
            "No paired computers",
            "Pair the original computer again first, then assign its stored records here.",
        ));
    } else if former.is_empty() {
        content = content.child(empty_state(
            t,
            &icons::CHECK,
            "Nothing to recover",
            "No records from unpaired former computers are waiting for recovery.",
        ));
    } else {
        content = content.child(section_label(t, "1. STORED RECORDS FROM FORMER COMPUTER"));
        for f in &former {
            let selected = rm.owner_id.as_deref() == Some(f.device_id.as_str());
            let fid = f.device_id.clone();
            let short: String = f.device_id.chars().take(8).collect();
            content = content.child(
                row()
                    .key(format!("rec-src-{}", f.device_id))
                    .role("radio")
                    .checked(selected)
                    .focusable(true)
                    .w_full()
                    .padding(10.0)
                    .radius(9.0)
                    .fill(if selected { t.tint } else { t.field })
                    .border(1.0, if selected { t.accent } else { t.border })
                    .center_y()
                    .justify_between()
                    .on_press(move |s: &mut AppState| {
                        s.rem_deep.recover_modal.owner_id = Some(fid.clone());
                        s.rem_deep.recover_modal.error = None;
                    })
                    .child(
                        text(format!(
                            "{} · {short} ({} records · {})",
                            f.name,
                            f.records,
                            format_bytes(f.bytes)
                        ))
                        .font(font(12.5, 580.0))
                        .color(t.text),
                    )
                    .child(
                        icon(&icons::CHECK, 14.0)
                            .color(t.accent_soft)
                            .opacity(if selected { 1.0 } else { 0.0 }),
                    ),
            );
        }

        content = content.child(section_label(t, "2. ASSIGN ACCESS TO PAIRED COMPUTER"));
        for p in &paired {
            let selected = rm.device_id.as_deref() == Some(p.device_id.as_str());
            let pid = p.device_id.clone();
            let short: String = p.device_id.chars().take(8).collect();
            content = content.child(
                row()
                    .key(format!("rec-dst-{}", p.device_id))
                    .role("radio")
                    .checked(selected)
                    .focusable(true)
                    .w_full()
                    .padding(10.0)
                    .radius(9.0)
                    .fill(if selected { t.tint } else { t.field })
                    .border(1.0, if selected { t.accent } else { t.border })
                    .center_y()
                    .justify_between()
                    .on_press(move |s: &mut AppState| {
                        s.rem_deep.recover_modal.device_id = Some(pid.clone());
                        s.rem_deep.recover_modal.error = None;
                    })
                    .child(
                        text(format!("{} · {short}", p.name))
                            .font(font(12.5, 580.0))
                            .color(t.text),
                    )
                    .child(
                        icon(&icons::CHECK, 14.0)
                            .color(t.accent_soft)
                            .opacity(if selected { 1.0 } else { 0.0 }),
                    ),
            );
        }
    }

    if let Some(err) = &rm.error {
        content = content.child(
            text(err.clone())
                .font(font(12.0, 520.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    let can_go = rm.owner_id.is_some() && rm.device_id.is_some() && !rm.busy;
    let body = col()
        .w_full()
        .h_full()
        .child(scroll_area("recover-modal-scroll", content))
        .child(divider(t))
        .child(
            row()
                .w_full()
                .px(20.0)
                .py(12.0)
                .justify_end()
                .gap(8.0)
                .child(pill_button(t, "rec-close", "Close", None, false).on_press(
                    |s: &mut AppState| {
                        if !s.rem_deep.recover_modal.busy {
                            s.rem_deep.recover_modal.open = false;
                        }
                    },
                ))
                .child(if !former.is_empty() && !paired.is_empty() {
                    pill_button(
                        t,
                        "rec-submit",
                        if rm.busy {
                            "Recovering…"
                        } else {
                            "Recover Records"
                        },
                        Some(&icons::CHECK),
                        can_go,
                    )
                    .on_press(|s: &mut AppState| {
                        let (Some(o), Some(d)) = (
                            s.rem_deep.recover_modal.owner_id.clone(),
                            s.rem_deep.recover_modal.device_id.clone(),
                        ) else {
                            return;
                        };
                        s.rem_deep.recover_modal.busy = true;
                        s.rem_deep.recover_modal.error = None;
                        if let Some(b) = s.backend.clone() {
                            b.recover_host_records(o, d);
                        }
                    })
                } else {
                    el()
                }),
        );

    modal_shell(
        t,
        "recover-host-records-modal",
        "Recover Stored Host Records",
        (dw, dh),
        |s, _| {
            if !s.rem_deep.recover_modal.busy {
                s.rem_deep.recover_modal.open = false;
            }
        },
        body,
    )
}

fn mcp_grant_modal(s: &AppState, t: &Theme, selected_peer: &str, [w, h]: [f32; 2]) -> El {
    let dw = (w - 48.0).min(480.0);
    let dh = (h - 48.0).min(340.0);
    let clients = s
        .remote_status
        .as_ref()
        .map(|r| r.connected_clients.as_slice())
        .unwrap_or(&[]);
    let mins = s.rem_deep.session_duration_mins;
    let peer_owned = selected_peer.to_string();

    let mut list = col().w_full().padding(20.0).gap(10.0).child(
        text("Choose which paired computer may start a temporary read-only MCP session. Your access token stays on this computer.")
            .font(font(12.5, 430.0))
            .color(t.body)
            .wrap()
            .w_full(),
    );
    for cl in clients {
        let on = cl.id == selected_peer;
        let cid = cl.id.clone();
        list = list.child(
            row()
                .key(format!("mcp-gr-cl-{}", cl.id))
                .role("radio")
                .checked(on)
                .focusable(true)
                .w_full()
                .padding(10.0)
                .radius(9.0)
                .fill(if on { t.tint } else { t.field })
                .border(1.0, if on { t.accent } else { t.border })
                .center_y()
                .justify_between()
                .on_press(move |s: &mut AppState| {
                    s.rem_deep.mcp_grant_modal_peer = Some(cid.clone());
                })
                .child(text(cl.name.clone()).font(font(13.0, 600.0)).color(t.text))
                .child(
                    icon(&icons::CHECK, 14.0)
                        .color(t.accent_soft)
                        .opacity(if on { 1.0 } else { 0.0 }),
                ),
        );
    }

    let body = col()
        .w_full()
        .h_full()
        .child(scroll_area("mcp-grant-scroll", list))
        .child(divider(t))
        .child(
            row()
                .w_full()
                .px(20.0)
                .py(12.0)
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "mcp-gr-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.rem_deep.mcp_grant_modal_peer = None),
                )
                .child(
                    pill_button(
                        t,
                        "mcp-gr-go",
                        format!("Grant {mins} minutes"),
                        Some(&icons::KEY),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        let d = s.rem_deep.session_duration_mins;
                        if let Some(b) = s.backend.clone() {
                            b.grant_remote_session("mcp".into(), Some(peer_owned.clone()), Some(d));
                        }
                    }),
                ),
        );

    modal_shell(
        t,
        "mcp-grant-modal",
        "Grant Read-Only MCP Session",
        (dw, dh),
        |s, _| s.rem_deep.mcp_grant_modal_peer = None,
        body,
    )
}

fn paired_meeting_modal(
    s: &AppState,
    t: &Theme,
    meeting: &ow_app::controller_paired_records::PairedMeeting,
    [w, h]: [f32; 2],
) -> El {
    let dw = (w - 48.0).min(820.0);
    let dh = (h - 48.0).min(640.0);
    let detail = &meeting.detail;
    let scope = s
        .rem_deep
        .paired_records
        .as_ref()
        .map(|l| l.scope.clone())
        .unwrap_or_default();
    let play_scope = scope.clone();
    let play_id = detail.id.clone();

    let mut content = col().w_full().padding(20.0).gap(12.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(badge(
                        format!("{} words", detail.word_count),
                        t.accent_soft,
                        t.tint,
                    ))
                    .child(badge(
                        format!("{} speakers", detail.speaker_count),
                        t.muted,
                        t.field,
                    ))
                    .child(badge(
                        fmt_duration_ms(detail.duration_sec * 1000),
                        t.muted,
                        t.field,
                    )),
            )
            .child(if meeting.has_audio && !scope.is_empty() {
                pill_button(
                    t,
                    "pmtg-play",
                    "Play Meeting Audio",
                    Some(&icons::PLAY),
                    true,
                )
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.play_paired_record(
                            play_scope.clone(),
                            HostedKind::Meeting,
                            play_id.clone(),
                        );
                    }
                })
            } else {
                el()
            }),
    );

    if !detail.summary_markdown.trim().is_empty() {
        content = content.child(
            card(t).gap(6.0).child(section_label(t, "SUMMARY")).child(
                text(detail.summary_markdown.clone())
                    .font(font(12.5, 440.0).lh(18.0))
                    .color(t.body)
                    .wrap()
                    .w_full()
                    .selectable(true),
            ),
        );
    }

    if !detail.notes_markdown.trim().is_empty() {
        content = content.child(
            card(t).gap(6.0).child(section_label(t, "NOTES")).child(
                text(detail.notes_markdown.clone())
                    .font(font(12.5, 440.0).lh(18.0))
                    .color(t.body)
                    .wrap()
                    .w_full()
                    .selectable(true),
            ),
        );
    }

    content = content.child(section_label(t, "TRANSCRIPT"));
    for seg in detail.segments.iter().take(120) {
        content = content.child(
            row()
                .key(format!("pmtg-seg-{}", seg.id))
                .w_full()
                .padding(8.0)
                .radius(8.0)
                .fill(t.field)
                .gap(10.0)
                .child(
                    text(seg.speaker.clone())
                        .font(font(11.5, 650.0))
                        .color(t.accent_soft)
                        .w(110.0)
                        .truncate(),
                )
                .child(
                    text(seg.text.clone())
                        .font(font(12.5, 430.0).lh(17.5))
                        .color(t.text)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0)
                        .selectable(true),
                ),
        );
    }

    modal_shell(
        t,
        "paired-meeting-modal",
        format!("Paired Meeting — {}", detail.title),
        (dw, dh),
        |s, _| s.rem_deep.viewing_paired_meeting = None,
        scroll_area("paired-meeting-scroll", content),
    )
}

// ---------------------------------------------------------------------------
// Host Models & Runtimes Manager Modal (`HostModelsPage.tsx` parity)
// ---------------------------------------------------------------------------

fn host_models_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let dw = (w - 48.0).min(920.0);
    let dh = (h - 48.0).min(660.0);
    let catalog = s.rem_deep.model_catalog.as_ref();
    let busy = s.rem_deep.model_catalog_busy;
    let host_label = catalog
        .map(|c| c.host.clone())
        .or_else(|| {
            s.remote_status
                .as_ref()
                .and_then(|r| r.paired_host_name.clone())
        })
        .unwrap_or_else(|| "Paired Host".into());

    let summary_line = match catalog {
        Some(cat) if cat.engine_loading => format!("Loading engine on {}…", cat.host),
        Some(cat) => {
            let mut parts = vec![
                if cat.engine.available {
                    "Running".to_string()
                } else {
                    "Not ready".to_string()
                },
                if cat.engine.label.is_empty() {
                    "No engine".into()
                } else {
                    cat.engine.label.clone()
                },
            ];
            if !cat.engine.device.is_empty() {
                parts.push(device_display_name(&cat.engine.device));
            }
            if !cat.engine.gpu.is_empty() {
                parts.push(cat.engine.gpu.clone());
            }
            if cat.engine.memory_mib > 0 {
                parts.push(format!("{} MiB VRAM", cat.engine.memory_mib));
            }
            parts.join(" · ")
        }
        None => format!("Connecting to {host_label}…"),
    };

    let mut top = col().w_full().px(20.0).py(12.0).gap(10.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .gap(8.0)
            .child(
                text(summary_line)
                    .font(font(13.0, 600.0))
                    .color(t.text)
                    .truncate()
                    .grow(1.0),
            )
            .child(
                pill_button(
                    t,
                    "hm-refresh-btn",
                    if busy {
                        "Refreshing…"
                    } else {
                        "Refresh Catalog"
                    },
                    Some(&icons::REFRESH),
                    false,
                )
                .on_press(|s: &mut AppState| {
                    s.rem_deep.model_catalog_busy = true;
                    let scope = s.rem_deep.model_catalog.as_ref().map(|c| c.scope.clone());
                    if let Some(b) = s.backend.clone() {
                        b.remote_model_request(ModelRequest::ModelCatalog { scope });
                    }
                }),
            ),
    );

    if let Some(err) = &s.rem_deep.model_catalog_error {
        top = top.child(
            text(err.clone())
                .font(font(12.0, 520.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    if let Some(cat) = catalog {
        if let Some(job_el) = host_model_job_banner(t, "hm-dl-job", &cat.download) {
            top = top.child(job_el);
        }
        if let Some(job_el) = host_model_job_banner(t, "hm-inst-job", &cat.installation) {
            top = top.child(job_el);
        }
    }

    let mut body_col = col().w_full().padding(20.0).gap(10.0);
    if let Some(cat) = catalog {
        let group_by_engine = s.rem_deep.model_group_by_engine;
        let search_q = s.rem_deep.model_search.text.trim().to_ascii_lowercase();
        let status_filter = s.rem_deep.model_status_filter.as_str();
        let active_filter = s.rem_deep.model_filter.as_str();

        // Filter bar: Group mode + Status + Search
        let mut group_names: Vec<String> = Vec::new();
        for m in &cat.models {
            let g = if group_by_engine {
                engine_display_name(cat, m)
            } else {
                family_display_name(&m.family).to_string()
            };
            if !group_names.contains(&g) {
                group_names.push(g);
            }
        }

        let mut group_pills = row()
            .key("hm-group-pills")
            .w_full()
            .gap(6.0)
            .scroll(ScrollSpec::default())
            .child(
                pill_button(
                    t,
                    "hm-grp-all",
                    format!("All ({})", cat.models.len()),
                    None,
                    active_filter == "all",
                )
                .on_press(|s: &mut AppState| s.rem_deep.model_filter = "all".into()),
            )
            .child(
                pill_button(
                    t,
                    "hm-grp-inst",
                    format!(
                        "Downloaded ({})",
                        cat.models.iter().filter(|m| m.cached).count()
                    ),
                    None,
                    active_filter == "installed",
                )
                .on_press(|s: &mut AppState| s.rem_deep.model_filter = "installed".into()),
            );
        for g in &group_names {
            let g_clone = g.clone();
            let on = active_filter == g.as_str();
            group_pills = group_pills.child(
                pill_button(t, format!("hm-grp-{g}"), g.clone(), None, on).on_press(
                    move |s: &mut AppState| {
                        s.rem_deep.model_filter = g_clone.clone();
                    },
                ),
            );
        }

        body_col = body_col
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        single_line_input(
                            t,
                            "hm-search-input",
                            "Search host models…",
                            &s.rem_deep.model_search,
                            |s| &mut s.rem_deep.model_search,
                        )
                        .grow(1.0),
                    )
                    .child(
                        pill_button(t, "hm-by-model", "By Model", None, !group_by_engine).on_press(
                            |s: &mut AppState| {
                                s.rem_deep.model_group_by_engine = false;
                                s.rem_deep.model_filter = "all".into();
                            },
                        ),
                    )
                    .child(
                        pill_button(t, "hm-by-engine", "By Engine", None, group_by_engine)
                            .on_press(|s: &mut AppState| {
                                s.rem_deep.model_group_by_engine = true;
                                s.rem_deep.model_filter = "all".into();
                            }),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(
                        pill_button(t, "hm-st-all", "All", None, status_filter == "all").on_press(
                            |s: &mut AppState| s.rem_deep.model_status_filter = "all".into(),
                        ),
                    )
                    .child(
                        pill_button(
                            t,
                            "hm-st-dl",
                            "Downloaded",
                            None,
                            status_filter == "downloaded",
                        )
                        .on_press(|s: &mut AppState| {
                            s.rem_deep.model_status_filter = "downloaded".into()
                        }),
                    )
                    .child(
                        pill_button(
                            t,
                            "hm-st-miss",
                            "Not downloaded",
                            None,
                            status_filter == "missing",
                        )
                        .on_press(|s: &mut AppState| {
                            s.rem_deep.model_status_filter = "missing".into()
                        }),
                    ),
            )
            .child(group_pills);

        let mut shown = 0usize;
        for m in &cat.models {
            let group_name = if group_by_engine {
                engine_display_name(cat, m)
            } else {
                family_display_name(&m.family).to_string()
            };
            let matches_group = active_filter == "all"
                || (active_filter == "installed" && m.cached)
                || active_filter == group_name;
            let matches_status = status_filter == "all"
                || (status_filter == "downloaded" && m.cached)
                || (status_filter == "missing" && !m.cached);
            let matches_search = search_q.is_empty()
                || m.model.to_ascii_lowercase().contains(&search_q)
                || m.label.to_ascii_lowercase().contains(&search_q)
                || m.family.to_ascii_lowercase().contains(&search_q)
                || group_name.to_ascii_lowercase().contains(&search_q);
            if !matches_group || !matches_status || !matches_search {
                continue;
            }
            shown += 1;
            body_col = body_col.child(host_model_row(s, t, cat, m, busy));
        }

        if shown == 0 {
            body_col = body_col.child(empty_state(
                t,
                &icons::SEARCH,
                "No matching host models",
                "Try clearing your filter or search query.",
            ));
        }
    } else if !busy {
        body_col = body_col.child(empty_state(
            t,
            &icons::SERVER,
            "Host model catalog not loaded",
            "Click Refresh Catalog to inspect models available on the paired host.",
        ));
    }

    let modal_body = col()
        .w_full()
        .h_full()
        .child(top)
        .child(divider(t))
        .child(scroll_area("host-models-scroll", body_col));

    modal_shell(
        t,
        "host-models-modal",
        format!("Manage Host Models — {host_label}"),
        (dw, dh),
        |s, _| s.rem_deep.host_models_open = false,
        modal_body,
    )
}

fn host_model_job_banner(t: &Theme, key: &str, job: &HostModelJob) -> Option<El> {
    match job.state.as_str() {
        "failed" => Some(
            row()
                .key(key.to_string())
                .w_full()
                .padding(10.0)
                .radius(9.0)
                .fill(t.red_wash)
                .border(1.0, t.red.alpha(0.5))
                .child(
                    text(if job.error.is_empty() {
                        "The host could not complete the transfer.".into()
                    } else {
                        job.error.clone()
                    })
                    .font(font(12.0, 520.0))
                    .color(t.red_text),
                ),
        ),
        "restart_required" => Some(
            row()
                .key(key.to_string())
                .w_full()
                .padding(10.0)
                .radius(9.0)
                .fill(t.amber_wash)
                .border(1.0, t.amber.alpha(0.5))
                .child(
                    text(format!(
                        "Restart OpenWhisper on the host to activate {}.",
                        job.label
                    ))
                    .font(font(12.0, 520.0))
                    .color(t.amber_text),
                ),
        ),
        "downloading" | "installing" => {
            let frac = if job.total > 0 {
                (job.done as f32 / job.total as f32).clamp(0.0, 1.0)
            } else {
                0.35
            };
            let pct = (frac * 100.0).round() as u32;
            Some(
                col()
                    .key(key.to_string())
                    .w_full()
                    .padding(10.0)
                    .radius(9.0)
                    .fill(t.tint)
                    .border(1.0, t.accent.alpha(0.5))
                    .gap(6.0)
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .child(
                                text(format!(
                                    "{} {} on host…",
                                    if job.state == "installing" {
                                        "Installing"
                                    } else {
                                        "Downloading"
                                    },
                                    job.label
                                ))
                                .font(font(12.0, 600.0))
                                .color(t.text),
                            )
                            .child(
                                text(if job.total > 0 {
                                    format!("{pct}%")
                                } else {
                                    "Working…".into()
                                })
                                .font(font(12.0, 600.0))
                                .color(t.accent_soft),
                            ),
                    )
                    .child(progress_bar(t, &format!("{key}-bar"), frac, t.accent)),
            )
        }
        _ => None,
    }
}

fn host_model_row(s: &AppState, t: &Theme, cat: &ModelCatalog, m: &Model, busy: bool) -> El {
    let preferred = s
        .rem_deep
        .model_device_choice
        .get(&m.family)
        .map(String::as_str);
    let eval = evaluate_host_model(cat, m, preferred);
    let row_key = format!("{}::{}", m.family, m.model);
    let expanded = s.rem_deep.model_expanded.as_deref() == Some(row_key.as_str());
    let eng_label = engine_display_name(cat, m);

    let state_badge = if eval.active {
        badge("Active on host", t.green_text, t.green_wash)
    } else if m.cached {
        badge("Downloaded", t.accent_soft, t.tint)
    } else {
        badge("Not downloaded", t.muted, t.surface)
    };

    let primary_btn = if !m.cached {
        let scope = cat.scope.clone();
        let host = cat.host.clone();
        let fam = m.family.clone();
        let mid = m.model.clone();
        let lbl = m.label.clone();
        let sz = m.download_size.clone();
        let enabled = !busy && eval.can_download;
        pill_button(
            t,
            format!("hm-dl-{}-{}", m.family, m.model),
            "Download",
            Some(&icons::DOWNLOAD),
            enabled,
        )
        .on_press(move |s: &mut AppState| {
            if !enabled {
                return;
            }
            s.rem_deep.model_confirm = Some(HostModelConfirmAction {
                title: "Download on host?".into(),
                action_label: "Download".into(),
                detail: format!(
                    "Download {lbl} ({}) on {host}? This uses the host's network and disk space.",
                    if sz.is_empty() { "size unknown" } else { &sz }
                ),
                op: HostModelConfirmOp::DownloadModel {
                    scope: scope.clone(),
                    family: fam.clone(),
                    model: mid.clone(),
                },
            });
        })
    } else if !eval.ready {
        let rk = row_key.clone();
        pill_button(
            t,
            format!("hm-setup-{}-{}", m.family, m.model),
            if eval.dep.is_some_and(|d| d.update_required) {
                "Update Engine"
            } else {
                "Set Up Runtime"
            },
            Some(&icons::SLIDERS_HORIZONTAL),
            false,
        )
        .on_press(move |s: &mut AppState| {
            s.rem_deep.model_expanded = Some(rk.clone());
        })
    } else if !eval.active {
        let scope = cat.scope.clone();
        let host = cat.host.clone();
        let fam = m.family.clone();
        let mid = m.model.clone();
        let lbl = m.label.clone();
        let dev = if cat.can_install_runtime {
            eval.dep.map(|d| d.device.clone())
        } else {
            None
        };
        let enabled = !busy && eval.can_use;
        pill_button(
            t,
            format!("hm-use-{}-{}", m.family, m.model),
            "Use on Host",
            Some(&icons::CHECK),
            enabled,
        )
        .on_press(move |s: &mut AppState| {
            if !enabled {
                return;
            }
            let dev_note = dev
                .as_deref()
                .map(|d| format!(" using {}", device_display_name(d)))
                .unwrap_or_default();
            s.rem_deep.model_confirm = Some(HostModelConfirmAction {
                title: "Change the host's engine?".into(),
                action_label: "Use on Host".into(),
                detail: format!(
                    "Use {lbl} on {host}{dev_note}? This changes the active speech engine for the host and all connected clients."
                ),
                op: HostModelConfirmOp::SelectModel {
                    scope: scope.clone(),
                    family: fam.clone(),
                    model: mid.clone(),
                    device: dev.clone(),
                },
            });
        })
    } else {
        badge("Running", t.green_text, t.green_wash)
    };

    let toggle_key = row_key.clone();
    let mut card_el = col()
        .key(format!("hm-card-{row_key}"))
        .w_full()
        .padding(11.0)
        .gap(8.0)
        .radius(10.0)
        .fill(if eval.active { t.tint } else { t.field })
        .border(1.0, if eval.active { t.accent } else { t.border })
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(
                    row()
                        .role("button")
                        .focusable(true)
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(8.0)
                        .center_y()
                        .on_press(move |s: &mut AppState| {
                            if s.rem_deep.model_expanded.as_deref() == Some(toggle_key.as_str()) {
                                s.rem_deep.model_expanded = None;
                            } else {
                                s.rem_deep.model_expanded = Some(toggle_key.clone());
                            }
                        })
                        .child(
                            icon(
                                if expanded {
                                    &icons::CHEVRON_DOWN
                                } else {
                                    &icons::CHEVRON_RIGHT
                                },
                                14.0,
                            )
                            .color(t.muted),
                        )
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(3.0)
                                .child(
                                    row()
                                        .gap(6.0)
                                        .center_y()
                                        .child(
                                            text(m.label.clone())
                                                .font(font(13.0, 620.0))
                                                .color(t.text),
                                        )
                                        .child(if !m.download_size.is_empty() {
                                            text(m.download_size.clone())
                                                .font(font(11.5, 450.0))
                                                .color(t.muted)
                                        } else {
                                            el()
                                        }),
                                )
                                .child(row().gap(6.0).center_y().child(state_badge).child(badge(
                                    eng_label,
                                    t.purple_text,
                                    t.purple_wash,
                                ))),
                        ),
                )
                .child(primary_btn),
        );

    if expanded && !m.dependencies.is_empty() {
        let mut dev_pills = row().gap(6.0);
        for d in &m.dependencies {
            let sel = eval.dep.is_some_and(|cur| cur.device == d.device);
            let fam = m.family.clone();
            let dev_id = d.device.clone();
            dev_pills = dev_pills.child(
                pill_button(
                    t,
                    format!("hm-dep-{}-{}-{}", m.family, m.model, d.device),
                    format!(
                        "{} · {}",
                        device_display_name(&d.device),
                        dependency_state_label(d)
                    ),
                    None,
                    sel,
                )
                .on_press(move |s: &mut AppState| {
                    s.rem_deep
                        .model_device_choice
                        .insert(fam.clone(), dev_id.clone());
                }),
            );
        }

        let mut dep_box = col()
            .w_full()
            .padding(10.0)
            .radius(8.0)
            .fill(t.surface)
            .border(1.0, t.border)
            .gap(8.0)
            .child(
                text("Host Runtime & Compute Device")
                    .font(font(11.5, 600.0))
                    .color(t.muted),
            )
            .child(dev_pills);

        if let Some(d) = eval.dep {
            let mut info_str = d.label.clone();
            if !d.reason.is_empty() {
                info_str.push_str(&format!(" · {}", d.reason));
            }
            if d.download_bytes > 0 {
                info_str.push_str(&format!(" · {}", format_bytes(d.download_bytes)));
            }
            dep_box = dep_box.child(
                text(info_str)
                    .font(font(11.5, 420.0))
                    .color(t.muted)
                    .wrap()
                    .w_full(),
            );
            if d.update_available || !d.ready {
                let scope = cat.scope.clone();
                let host = cat.host.clone();
                let fam = m.family.clone();
                let mid = m.model.clone();
                let dev = d.device.clone();
                let dep_lbl = d.label.clone();
                let bytes = d.download_bytes;
                let is_upd = d.update_available;
                let can_inst = !busy && eval.can_install;
                dep_box = dep_box.child(
                    pill_button(
                        t,
                        format!("hm-inst-{}-{}-{}", m.family, m.model, d.device),
                        if is_upd {
                            "Update Engine on Host"
                        } else {
                            "Install Runtime on Host"
                        },
                        Some(&icons::DOWNLOAD),
                        can_inst,
                    )
                    .on_press(move |s: &mut AppState| {
                        if !can_inst {
                            return;
                        }
                        let act = if is_upd { "Update" } else { "Install" };
                        let sz = if bytes > 0 {
                            format!(" ({})", format_bytes(bytes))
                        } else {
                            String::new()
                        };
                        s.rem_deep.model_confirm = Some(HostModelConfirmAction {
                            title: format!("{act} runtime on host?"),
                            action_label: act.into(),
                            detail: format!(
                                "{act} {dep_lbl} on {host}{sz}? Downloads verified runtime files onto the host."
                            ),
                            op: HostModelConfirmOp::InstallRuntime {
                                scope: scope.clone(),
                                family: fam.clone(),
                                model: mid.clone(),
                                device: dev.clone(),
                            },
                        });
                    }),
                );
            }
        }
        card_el = card_el.child(dep_box);
    }

    card_el
}

fn host_model_confirm_modal(t: &Theme, confirm: &HostModelConfirmAction, [w, h]: [f32; 2]) -> El {
    let dw = (w - 48.0).min(480.0);
    let dh = (h - 48.0).min(240.0);
    let op_clone = confirm.op.clone();
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            text(confirm.detail.clone())
                .font(font(13.0, 440.0).lh(18.5))
                .color(t.body)
                .wrap()
                .w_full(),
        )
        .child(el().grow(1.0))
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "hm-conf-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.rem_deep.model_confirm = None),
                )
                .child(
                    pill_button(
                        t,
                        "hm-conf-go",
                        confirm.action_label.clone(),
                        Some(&icons::CHECK),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.rem_deep.model_confirm = None;
                        s.rem_deep.model_catalog_busy = true;
                        if let Some(b) = s.backend.clone() {
                            b.remote_model_request(op_clone.clone().into_request());
                        }
                    }),
                ),
        );

    modal_shell(
        t,
        "host-model-confirm-modal",
        confirm.title.clone(),
        (dw, dh),
        |s, _| s.rem_deep.model_confirm = None,
        body,
    )
}

/// Reusable helper for Host Dashboard service rows (kept here to share `host_service_label`).
#[must_use]
pub fn host_service_chip(t: &Theme, key: &str, count: u64) -> El {
    row()
        .key(format!("svc-chip-{key}"))
        .px(10.0)
        .py(6.0)
        .gap(6.0)
        .radius(8.0)
        .fill(t.field)
        .border(1.0, t.border)
        .center_y()
        .child(
            text(host_service_label(key))
                .font(font(11.5, 560.0))
                .color(t.body),
        )
        .child(badge(fmt_thousands(count as i64), t.accent_soft, t.tint))
}
