//! BackendBridge extensions and live event hooks for Remote Engine, Pairing, Invites,
//! Tailscale, Remote Routes & Jobs, Paired Engine Controls, Host Models, Paired Records,
//! Record Transfer, Host Save Folders, Host Storage, and Host Stats.
//!
//! Zero UI-thread blocking: every command dispatches through `self.run_blocking` or
//! `self.run_async`.

use crate::bridge::BackendBridge;
use crate::state::{AppState, ToastTone};
use crate::state_remote::{
    HostActivityTone, PairModalTab, RemoteHostPrefs, RemoteHostPrefsPatch, TransferCandidateRow,
    merge_remote_jobs,
};
use ow_app::controller::UiHistoryQuery;
use ow_app::phase8_dtos::{
    RemotePairingSave, RemotePendingApproval, RemoteStatusSummary, RemoteTailnetStatus,
};
use ow_core::host_jobs::{HostJob, RouteChange};
use ow_core::host_records::HostedKind;
use ow_remote::backend::RemoteActivity;
use ow_remote::controls::ControlRequest;
use ow_remote::host_folders::HostFolderChange;
use ow_remote::invite::{InviteInbox, InviteLink};
use ow_remote::models::ModelRequest;
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

fn startup_invite_inbox() -> &'static InviteInbox {
    static INBOX: OnceLock<InviteInbox> = OnceLock::new();
    INBOX.get_or_init(|| {
        let inbox = InviteInbox::default();
        let args: Vec<String> = std::env::args().collect();
        if let Ok(Some(invite)) = InviteLink::from_args(&args) {
            inbox.push(invite);
        }
        inbox
    })
}

/// Queue a validated invite received from an OS URL handler or single-instance handoff.
#[must_use]
pub fn push_startup_invite(invite: InviteLink) -> bool {
    startup_invite_inbox().push(invite)
}

/// Handles live `AppController` remote events on Rune's UI thread.
pub fn on_event(s: &mut AppState, event_name: &str, payload: &Value, tx: &mut rune::Tx) {
    match event_name {
        "remote:status_changed" => {
            if let Ok(next) = serde_json::from_value::<RemoteStatusSummary>(payload.clone()) {
                let prev_fp = s
                    .remote_status
                    .as_ref()
                    .and_then(|r| r.paired_fingerprint.clone());
                let next_fp = next.paired_fingerprint.clone();
                s.rem_deep.live_pending_approval = next.pending_approval.clone();
                s.rem_deep.link_activity = next.link_activity;
                s.rem_deep.link_pulse_phase = (s.rem_deep.link_pulse_phase + 0.35) % 1.0;
                s.remote_status = Some(next);
                if prev_fp != next_fp {
                    s.rem_deep.clear_paired_host_caches();
                    if next_fp.is_some()
                        && let Some(b) = s.backend.clone()
                    {
                        b.get_remote_jobs();
                    }
                }
                tx.wake_after(Duration::ZERO);
            }
        }
        "remote:pair_approval_request" => {
            let request_id = payload
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if !request_id.is_empty() {
                let client_name = payload
                    .get("clientName")
                    .or_else(|| payload.get("deviceName"))
                    .and_then(Value::as_str)
                    .filter(|v| !v.is_empty())
                    .unwrap_or("Remote Computer")
                    .to_string();
                let client_address = payload
                    .get("clientAddress")
                    .or_else(|| payload.get("host"))
                    .and_then(Value::as_str)
                    .filter(|v| !v.is_empty())
                    .unwrap_or("Unknown host")
                    .to_string();
                let sas_code = payload
                    .get("sasCode")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let expires_at = payload
                    .get("expiresAt")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .unwrap_or_else(|| {
                        (chrono::Utc::now() + chrono::Duration::seconds(90)).to_rfc3339()
                    });
                s.rem_deep.push_host_event(
                    HostActivityTone::Purple,
                    format!("Incoming pair request from {client_name} ({sas_code})"),
                );
                s.rem_deep.live_pending_approval = Some(RemotePendingApproval {
                    request_id,
                    client_name: client_name.clone(),
                    client_address,
                    sas_code: sas_code.clone(),
                    expires_at,
                });
                s.rem_deep.pair_modal_tab = PairModalTab::Host;
                s.toast(
                    format!("Incoming pair request from {client_name} — SAS {sas_code}"),
                    ToastTone::Warning,
                    tx,
                );
                tx.wake_after(Duration::ZERO);
            }
        }
        "remote:invite" => {
            if let Some(raw) = payload
                .as_str()
                .or_else(|| payload.get("link").and_then(Value::as_str))
                && let Ok(invite) = InviteLink::parse(raw)
            {
                let _ = push_startup_invite(invite);
            }
            if let Some(b) = s.backend.clone() {
                b.take_startup_invite();
            }
            tx.wake_after(Duration::ZERO);
        }
        "remote:activity" => {
            if let Ok(activity) = serde_json::from_value::<RemoteActivity>(payload.clone()) {
                s.rem_deep.link_activity = activity;
                s.rem_deep.link_pulse_phase = (s.rem_deep.link_pulse_phase + 0.18) % 1.0;
                if let Some(rs) = &mut s.remote_status {
                    rs.link_activity = activity;
                }
                tx.wake_after(Duration::ZERO);
            }
        }
        _ => {}
    }
}

fn prefs_from_core(r: &ow_core::settings::RemoteSettings) -> RemoteHostPrefs {
    RemoteHostPrefs {
        loaded: true,
        model_management: r.remote_host_model_management,
        text_cleanup: r.remote_host_text_cleanup,
        fast_judgments: r.remote_host_fast_judgments,
        walkthrough_writeup: r.remote_host_walkthrough_writeup,
        meeting_ai: r.remote_host_meeting_ai,
        agent_ask: r.remote_host_agent_ask,
        keep_records: r.remote_host_keep_records,
        tailscale_trust: r.remote_host_tailscale_trust,
        hide_stats_names: r.remote_host_hide_stats_names,
        host_port: r.remote_host_port,
        max_storage_gb: r.remote_host_max_storage_gb,
        max_client_storage_gb: r.remote_host_max_client_storage_gb,
    }
}

impl BackendBridge {
    // -------------------------------------------------------------------------
    // 1. Pairing & Security
    // -------------------------------------------------------------------------

    pub fn request_remote_pair(
        self: &Arc<Self>,
        address: String,
        host_name: Option<String>,
        pair_code: Option<String>,
        via_tailscale: Option<bool>,
    ) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                ctrl.request_remote_pair(address, host_name, pair_code, via_tailscale)
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(challenge) => {
                    s.rem_deep.pair_error = None;
                    if challenge.status == "awaiting_sas" {
                        let req_id = challenge.request_id.clone();
                        s.rem_deep.pair_challenge = Some(challenge);
                        s.rem_deep.pair_busy = true;
                        // Automatically wait for host approval while showing the 6-digit SAS code
                        // and keeping the Cancel button wired to `confirm_remote_pair(id, false)`.
                        if let Some(b) = s.backend.clone() {
                            b.confirm_remote_pair(req_id, true);
                        }
                    } else {
                        let paired_name = challenge.host_name.clone();
                        s.rem_deep.pair_busy = false;
                        s.rem_deep.pair_challenge = None;
                        s.remote_pair_code_input = rune::TextEdit::new("");
                        s.toast(format!("Paired with {paired_name}"), ToastTone::Success, tx);
                        if let Some(b) = s.backend.clone() {
                            b.refresh_remote_status_async();
                            b.refresh_settings_async();
                            b.get_remote_jobs();
                        }
                    }
                }
                Err(err) => {
                    s.rem_deep.pair_busy = false;
                    s.rem_deep.pair_challenge = None;
                    s.rem_deep.pair_error = Some(err.clone());
                    s.toast(format!("Pairing failed: {err}"), ToastTone::Danger, tx);
                    if let Some(b) = s.backend.clone() {
                        b.refresh_remote_status_async();
                    }
                }
            },
        );
    }

    pub fn confirm_remote_pair(self: &Arc<Self>, request_id: String, approve: bool) {
        self.run_blocking(
            move |ctrl| {
                ctrl.confirm_remote_pair(&request_id, approve)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                s.rem_deep.pair_busy = false;
                s.rem_deep.pair_challenge = None;
                match res {
                    Ok(status) => {
                        let host_name = status.paired_host_name.clone();
                        s.remote_status = Some(status);
                        s.rem_deep.pair_error = None;
                        if approve {
                            s.remote_pair_code_input = rune::TextEdit::new("");
                            if let Some(name) = host_name {
                                s.toast(format!("Paired with {name}"), ToastTone::Success, tx);
                            }
                            if let Some(b) = s.backend.clone() {
                                b.refresh_settings_async();
                                b.get_remote_jobs();
                            }
                        } else {
                            s.toast("Pairing request canceled", ToastTone::Info, tx);
                        }
                    }
                    Err(err) => {
                        if approve {
                            s.rem_deep.pair_error = Some(err.clone());
                            s.toast(format!("Pairing failed: {err}"), ToastTone::Danger, tx);
                        }
                        if let Some(b) = s.backend.clone() {
                            b.refresh_remote_status_async();
                        }
                    }
                }
            },
        );
    }

    pub fn cancel_remote_pair_code(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.cancel_remote_pair_code(),
            |s, tx, status| {
                s.remote_status = Some(status);
                s.rem_deep.invite = None;
                s.rem_deep
                    .push_host_event(HostActivityTone::Muted, "Closed active pairing code");
                s.toast("Pairing code closed", ToastTone::Info, tx);
            },
        );
    }

    pub fn respond_remote_pair_approval(self: &Arc<Self>, request_id: String, approve: bool) {
        self.run_blocking(
            move |ctrl| {
                ctrl.respond_remote_pair_approval(&request_id, approve)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                s.rem_deep.host_busy = false;
                match res {
                    Ok(status) => {
                        let peer = s
                            .rem_deep
                            .live_pending_approval
                            .as_ref()
                            .map(|p| p.client_name.clone())
                            .unwrap_or_else(|| "computer".into());
                        s.rem_deep.live_pending_approval = status.pending_approval.clone();
                        s.remote_status = Some(status);
                        s.rem_deep.push_host_event(
                            if approve {
                                HostActivityTone::Success
                            } else {
                                HostActivityTone::Muted
                            },
                            if approve {
                                format!("Approved pairing from {peer}")
                            } else {
                                format!("Declined pairing from {peer}")
                            },
                        );
                        s.toast(
                            if approve {
                                format!("Approved pairing from {peer}")
                            } else {
                                format!("Declined pairing from {peer}")
                            },
                            if approve {
                                ToastTone::Success
                            } else {
                                ToastTone::Info
                            },
                            tx,
                        );
                        if let Some(b) = s.backend.clone() {
                            b.get_host_folders();
                        }
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn forget_remote_host(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.forget_remote_host().map_err(|e| e.to_string()),
            |s, tx, res| {
                s.rem_deep.jobs_busy = false;
                s.rem_deep.forget_host_confirm = false;
                match res {
                    Ok(status) => {
                        s.remote_status = Some(status);
                        s.rem_deep.clear_paired_host_caches();
                        if let Some(b) = s.backend.clone() {
                            b.refresh_settings_async();
                            b.refresh_models_and_runtime();
                        }
                        s.toast("Forgot paired remote host", ToastTone::Info, tx);
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn revoke_remote_client(self: &Arc<Self>, client_id: String, client_name: String) {
        self.run_blocking(
            move |ctrl| ctrl.revoke_remote_client(&client_id),
            move |s, tx, status| {
                s.rem_deep.host_busy = false;
                s.rem_deep.revoke_client_confirm = None;
                s.remote_status = Some(status);
                s.rem_deep
                    .push_host_event(HostActivityTone::Muted, format!("Revoked {client_name}"));
                s.toast(
                    format!("Revoked access for {client_name}"),
                    ToastTone::Info,
                    tx,
                );
                if let Some(b) = s.backend.clone() {
                    b.get_host_folders();
                }
            },
        );
    }

    pub fn rename_remote_computer(self: &Arc<Self>, client_id: Option<String>, name: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.rename_remote_computer(client_id.as_deref(), &name)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(status) => {
                    s.remote_status = Some(status);
                    s.rem_deep.rename_modal = None;
                    s.toast("Computer renamed", ToastTone::Success, tx);
                    if let Some(b) = s.backend.clone() {
                        b.get_host_folders();
                        b.refresh_settings_async();
                    }
                }
                Err(err) => {
                    if let Some(modal) = &mut s.rem_deep.rename_modal {
                        modal.busy = false;
                        modal.error = Some(err.clone());
                    }
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn resolve_pairing_save(self: &Arc<Self>, save: RemotePairingSave, retry: bool) {
        let save_id = save.id;
        self.run_blocking(
            move |ctrl| {
                ctrl.resolve_pairing_save(save_id, retry)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                s.rem_deep.pair_save_busy = false;
                match res {
                    Ok(status) => {
                        let name = status.paired_host_name.clone();
                        s.remote_status = Some(status);
                        s.rem_deep.pair_save_error = None;
                        s.rem_deep.invite_preview = None;
                        if retry {
                            s.toast(
                                format!(
                                    "Saved pairing key for {}",
                                    name.unwrap_or_else(|| "remote host".into())
                                ),
                                ToastTone::Success,
                                tx,
                            );
                            if let Some(b) = s.backend.clone() {
                                b.refresh_settings_async();
                                b.get_remote_jobs();
                            }
                        } else {
                            s.toast("Discarded pending pairing key", ToastTone::Info, tx);
                        }
                    }
                    Err(err) => {
                        s.rem_deep.pair_save_error = Some(err.clone());
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    pub fn grant_remote_session(
        self: &Arc<Self>,
        kind: String,
        peer_id: Option<String>,
        duration_minutes: Option<u32>,
    ) {
        let kind_ui = kind.clone();
        self.run_blocking(
            move |ctrl| {
                ctrl.grant_remote_session(&kind, peer_id, duration_minutes)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                s.rem_deep.host_busy = false;
                s.rem_deep.mcp_grant_modal_peer = None;
                match res {
                    Ok(status) => {
                        let history_active = status.history_grant.active;
                        s.remote_status = Some(status);
                        let mins = duration_minutes.unwrap_or(15);
                        let label = if kind_ui == "history" {
                            format!("Granted {mins}-minute read-only peer history session")
                        } else {
                            format!("Granted {mins}-minute read-only peer MCP session")
                        };
                        s.rem_deep
                            .push_host_event(HostActivityTone::Accent, label.clone());
                        s.toast(label, ToastTone::Success, tx);
                        if kind_ui == "history"
                            && history_active
                            && let Some(b) = s.backend.clone()
                        {
                            s.rem_deep.peer_history_loading = true;
                            b.list_peer_history(Some(20));
                        }
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn revoke_remote_session(self: &Arc<Self>, kind: String) {
        let kind_ui = kind.clone();
        self.run_blocking(
            move |ctrl| ctrl.revoke_remote_session(&kind).map_err(|e| e.to_string()),
            move |s, tx, res| {
                s.rem_deep.host_busy = false;
                match res {
                    Ok(status) => {
                        s.remote_status = Some(status);
                        if kind_ui == "history" {
                            s.rem_deep.peer_history.clear();
                        }
                        let msg = if kind_ui == "history" {
                            "Revoked peer history session"
                        } else {
                            "Revoked peer MCP session"
                        };
                        s.rem_deep.push_host_event(HostActivityTone::Muted, msg);
                        s.toast(msg, ToastTone::Info, tx);
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    // -------------------------------------------------------------------------
    // 2. Invites & Tailscale
    // -------------------------------------------------------------------------

    pub fn open_remote_invite(self: &Arc<Self>) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                let invite = ctrl.open_remote_invite().await.map_err(|e| e.to_string())?;
                let status = ctrl.get_remote_status();
                Ok::<_, String>((invite, status))
            },
            |s, tx, res| {
                s.rem_deep.invite_busy = false;
                match res {
                    Ok((invite, status)) => {
                        s.rem_deep.push_host_event(
                            HostActivityTone::Purple,
                            format!("Opened invite page (code {})", invite.code),
                        );
                        s.rem_deep.invite = Some(invite);
                        s.remote_status = Some(status);
                        s.toast(
                            "Invite link & QR code ready (15 min)",
                            ToastTone::Success,
                            tx,
                        );
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn get_remote_invite(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.get_remote_invite(),
            |s, _, invite| {
                s.rem_deep.invite = invite;
            },
        );
    }

    pub fn close_remote_invite(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                ctrl.close_remote_invite();
                ctrl.get_remote_status()
            },
            |s, tx, status| {
                s.rem_deep.invite = None;
                s.rem_deep.invite_busy = false;
                s.remote_status = Some(status);
                s.rem_deep
                    .push_host_event(HostActivityTone::Muted, "Ended active invite");
                s.toast("Ended active invite", ToastTone::Info, tx);
            },
        );
    }

    pub fn read_remote_invite(self: &Arc<Self>, text: String) {
        let raw = text.clone();
        self.run_blocking(
            move |ctrl| ctrl.read_remote_invite(&text).map_err(|e| e.to_string()),
            move |s, tx, res| match res {
                Ok(preview) => {
                    s.rem_deep.invite_preview = Some((raw, preview));
                    s.rem_deep.invite_accept_busy = false;
                }
                Err(err) => {
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn accept_remote_invite(self: &Arc<Self>, text: String, replace: bool) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                ctrl.accept_remote_invite(&text, replace)
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.rem_deep.invite_accept_busy = false;
                match res {
                    Ok(status) => {
                        let name = status
                            .paired_host_name
                            .clone()
                            .unwrap_or_else(|| "remote host".into());
                        s.remote_status = Some(status);
                        s.rem_deep.invite_preview = None;
                        s.rem_deep.invite_paste_input = rune::TextEdit::new("");
                        s.toast(format!("Paired with {name}"), ToastTone::Success, tx);
                        if let Some(b) = s.backend.clone() {
                            b.refresh_settings_async();
                            b.get_remote_jobs();
                        }
                    }
                    Err(err) => {
                        s.toast(err, ToastTone::Danger, tx);
                        // Refresh status so any pending credential-store recovery shows up.
                        if let Some(b) = s.backend.clone() {
                            b.refresh_remote_status_async();
                        }
                    }
                }
            },
        );
    }

    /// Pull one queued startup or OS-opened invite from `InviteInbox`, validate it with
    /// `AppController::read_remote_invite`, and open the invite acceptance confirmation modal.
    pub fn take_startup_invite(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                let Some(invite) = startup_invite_inbox().take() else {
                    return Ok::<_, String>(None);
                };
                let link = invite.link();
                let preview = ctrl.read_remote_invite(&link).map_err(|e| e.to_string())?;
                Ok(Some((link, preview)))
            },
            |s, tx, res| match res {
                Ok(Some((link, preview))) => {
                    let host_name = preview.host_name.clone();
                    s.switch_window_mode(crate::app_models::WindowMode::Normal);
                    s.rem_deep.invite_paste_input = rune::TextEdit::new(&link);
                    s.rem_deep.invite_preview = Some((link, preview));
                    s.rem_deep.invite_accept_busy = false;
                    s.toast(
                        format!("Invite ready to pair with {host_name}"),
                        ToastTone::Info,
                        tx,
                    );
                }
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn get_remote_tailnet_status(self: &Arc<Self>) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                let status = ctrl.servers().tailnet.status(false).await;
                RemoteTailnetStatus {
                    state: status.state.clone(),
                    name: status.self_name.clone(),
                    address: status.address().map(str::to_owned),
                    owner: status.pairing_owner().map(str::to_owned),
                }
            },
            |s, _, status| {
                s.rem_deep.tailnet_loading = false;
                s.rem_deep.tailnet = Some(status);
            },
        );
    }

    pub fn open_tailscale_download(self: &Arc<Self>) {
        self.run_blocking(
            |_ctrl| ow_platform::launch::open_action_link("https://tailscale.com/download"),
            |s, tx, res| match res {
                Ok(()) => s.toast("Opened Tailscale download page", ToastTone::Info, tx),
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    // -------------------------------------------------------------------------
    // 3. Remote Controls, Host Models & Routing
    // -------------------------------------------------------------------------

    pub fn remote_engine_request(self: &Arc<Self>, request: ControlRequest) {
        let is_write = !matches!(request, ControlRequest::Inspect);
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                let res = ctrl
                    .remote_engine_request(request)
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(controls) = res {
                    Ok::<_, String>(controls)
                } else {
                    ctrl.remote_engine_request(ControlRequest::Inspect)
                        .await
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| "Host did not return updated engine controls.".into())
                }
            },
            move |s, tx, res| {
                s.rem_deep.engine_controls_busy = false;
                match res {
                    Ok(controls) => {
                        s.rem_deep.engine_controls_error = None;
                        s.rem_deep.engine_controls = Some(controls);
                        if is_write {
                            s.toast("Updated paired host engine", ToastTone::Success, tx);
                            if let Some(b) = s.backend.clone() {
                                b.refresh_remote_status_async();
                                b.refresh_models_and_runtime();
                            }
                        }
                    }
                    Err(err) => {
                        s.rem_deep.engine_controls_error = Some(err.clone());
                        if is_write {
                            s.toast(err, ToastTone::Danger, tx);
                        }
                    }
                }
            },
        );
    }

    pub fn remote_model_request(self: &Arc<Self>, request: ModelRequest) {
        let action_label = match &request {
            ModelRequest::ModelCatalog { .. } => None,
            ModelRequest::DownloadModel { model, .. } => {
                Some(format!("Started downloading {model} on host"))
            }
            ModelRequest::InstallRuntime { device, .. } => {
                Some(format!("Started installing {device} runtime on host"))
            }
            ModelRequest::SelectModel { model, .. } => {
                Some(format!("Switched host engine to {model}"))
            }
        };
        let scope_hint = match &request {
            ModelRequest::ModelCatalog { scope } => scope.clone(),
            ModelRequest::DownloadModel { scope, .. }
            | ModelRequest::InstallRuntime { scope, .. }
            | ModelRequest::SelectModel { scope, .. } => Some(scope.clone()),
        };
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                let res = ctrl
                    .remote_model_request(request)
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(cat) = res {
                    Ok::<_, String>(cat)
                } else {
                    ctrl.remote_model_request(ModelRequest::ModelCatalog { scope: scope_hint })
                        .await
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| "Host did not return updated model catalog.".into())
                }
            },
            move |s, tx, res| {
                s.rem_deep.model_catalog_busy = false;
                match res {
                    Ok(cat) => {
                        s.rem_deep.model_catalog_error = None;
                        s.rem_deep.model_catalog = Some(cat);
                        if let Some(msg) = action_label {
                            s.toast(msg, ToastTone::Success, tx);
                            if let Some(b) = s.backend.clone() {
                                b.refresh_remote_status_async();
                                b.remote_engine_request(ControlRequest::Inspect);
                            }
                        }
                    }
                    Err(err) => {
                        s.rem_deep.model_catalog_error = Some(err.clone());
                        if action_label.is_some() {
                            s.toast(err, ToastTone::Danger, tx);
                        }
                    }
                }
            },
        );
    }

    pub fn get_remote_jobs(self: &Arc<Self>) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(async move { ctrl.get_remote_jobs().await }, |s, _, next| {
            s.rem_deep.jobs_checking = false;
            s.rem_deep.jobs_error = next.problem.clone();
            let prev = s.rem_deep.remote_jobs.take();
            s.rem_deep.remote_jobs = Some(merge_remote_jobs(prev, next));
        });
    }

    pub fn move_remote_job(self: &Arc<Self>, job: HostJob, to_host: bool, fingerprint: String) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                let info = ctrl
                    .move_remote_job(job, to_host, fingerprint)
                    .await
                    .map_err(|e| e.to_string())?;
                let status = ctrl.get_remote_status();
                Ok::<_, String>((info, status))
            },
            |s, tx, res| {
                s.rem_deep.jobs_busy = false;
                match res {
                    Ok((next, status)) => {
                        s.rem_deep.jobs_error = next.problem.clone();
                        let prev = s.rem_deep.remote_jobs.take();
                        s.rem_deep.remote_jobs = Some(merge_remote_jobs(prev, next));
                        s.remote_status = Some(status);
                        if let Some(b) = s.backend.clone() {
                            b.refresh_settings_async();
                        }
                    }
                    Err(err) => {
                        s.rem_deep.jobs_error = Some(err.clone());
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    pub fn move_remote_routes(self: &Arc<Self>, change: RouteChange) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                let info = ctrl
                    .move_remote_routes(change)
                    .await
                    .map_err(|e| e.to_string())?;
                let status = ctrl.get_remote_status();
                Ok::<_, String>((info, status))
            },
            |s, tx, res| {
                s.rem_deep.jobs_busy = false;
                match res {
                    Ok((next, status)) => {
                        s.rem_deep.jobs_error = next.problem.clone();
                        let prev = s.rem_deep.remote_jobs.take();
                        s.rem_deep.remote_jobs = Some(merge_remote_jobs(prev, next));
                        s.remote_status = Some(status);
                        if let Some(b) = s.backend.clone() {
                            b.refresh_settings_async();
                            b.refresh_models_and_runtime();
                        }
                        s.toast("Updated remote job routing", ToastTone::Success, tx);
                    }
                    Err(err) => {
                        s.rem_deep.jobs_error = Some(err.clone());
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    // -------------------------------------------------------------------------
    // 4. Paired Records, Transfers & Host Storage/Stats
    // -------------------------------------------------------------------------

    pub fn list_peer_history(self: &Arc<Self>, limit: Option<usize>) {
        self.run_blocking(
            move |ctrl| ctrl.list_peer_history(limit).map_err(|e| e.to_string()),
            |s, tx, res| {
                s.rem_deep.peer_history_loading = false;
                match res {
                    Ok(items) => s.rem_deep.peer_history = items,
                    Err(err) => s.toast(err, ToastTone::Warning, tx),
                }
            },
        );
    }

    pub fn list_paired_records(self: &Arc<Self>, kind: HostedKind, query: String, limit: usize) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                ctrl.list_paired_records(kind, &query, limit)
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, _, res| {
                s.rem_deep.paired_records_loading = false;
                match res {
                    Ok(list) => {
                        s.rem_deep.paired_records_error = None;
                        s.rem_deep.paired_records = list;
                    }
                    Err(err) => {
                        s.rem_deep.paired_records_error = Some(err);
                    }
                }
            },
        );
    }

    pub fn get_paired_meeting(self: &Arc<Self>, scope: String, id: String) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                ctrl.get_paired_meeting(&scope, &id)
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.rem_deep.paired_meeting_loading = false;
                match res {
                    Ok(meeting) => {
                        s.rem_deep.viewing_paired_meeting = Some(meeting);
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn play_paired_record(self: &Arc<Self>, scope: String, kind: HostedKind, id: String) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                let audio = ctrl
                    .paired_audio(&scope, kind, &id)
                    .await
                    .map_err(|e| e.to_string())?;
                let play_ctrl = Arc::clone(&ctrl);
                let audio_keep = Arc::clone(&audio);
                let state = tokio::task::spawn_blocking(move || {
                    play_ctrl
                        .audio_playback_play(&audio.to_string_lossy(), 0)
                        .map_err(|e| e.to_string())
                })
                .await
                .map_err(|e| e.to_string())??;
                Ok::<_, String>((state, audio_keep))
            },
            |s, tx, res| match res {
                Ok((p, audio_keep)) => {
                    s.rem_deep.active_paired_audio = Some(audio_keep);
                    s.playback = ow_app::controller::AudioPlaybackState {
                        playing: p.playing,
                        path: Some(p.path),
                        position_ms: p.position_ms,
                        duration_ms: p.duration_ms,
                    };
                    s.toast("Playing paired recording", ToastTone::Info, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn delete_paired_record(self: &Arc<Self>, scope: String, kind: HostedKind, id: String) {
        let id_ui = id.clone();
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                ctrl.delete_paired_record(&scope, kind, &id)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| match res {
                Ok(deleted) => {
                    if deleted {
                        if let Some(list) = &mut s.rem_deep.paired_records {
                            match kind {
                                HostedKind::Dictation => {
                                    list.dictations.retain(|d| d.id != id_ui);
                                    list.recordings.retain(|r| r != &id_ui);
                                }
                                HostedKind::Meeting => {
                                    list.meetings.retain(|m| m.id != id_ui);
                                }
                            }
                        }
                        if s.rem_deep
                            .viewing_paired_meeting
                            .as_ref()
                            .is_some_and(|m| m.detail.id == id_ui)
                        {
                            s.rem_deep.viewing_paired_meeting = None;
                        }
                        s.toast("Deleted paired record from host", ToastTone::Info, tx);
                    } else {
                        s.toast("Record was already deleted", ToastTone::Info, tx);
                    }
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn transfer_remote_records(
        self: &Arc<Self>,
        record_ids: Vec<String>,
        kind: String,
        include_audio: bool,
    ) {
        let expected = record_ids.len();
        self.run_blocking(
            move |ctrl| {
                ctrl.transfer_remote_records(record_ids, &kind, include_audio)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                s.rem_deep.transfer_busy = false;
                match res {
                    Ok(out) => {
                        s.rem_deep.transfer_message = Some(out.message.clone());
                        if out.transferred == expected {
                            s.rem_deep.transfer_open_kind = None;
                            s.rem_deep.transfer_selected.clear();
                            s.rem_deep.transfer_candidates = None;
                        }
                        s.toast(
                            out.message,
                            if out.transferred > 0 {
                                ToastTone::Success
                            } else {
                                ToastTone::Warning
                            },
                            tx,
                        );
                    }
                    Err(err) => {
                        let msg = format!("Transfer failed: {err}");
                        s.rem_deep.transfer_message = Some(msg.clone());
                        s.toast(msg, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    pub fn bring_back_remote_dictations(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                ctrl.bring_back_remote_dictations()
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.rem_deep.transfer_busy = false;
                match res {
                    Ok(out) => {
                        s.rem_deep.transfer_message = Some(out.message.clone());
                        s.toast(
                            out.message,
                            if out.returned > 0 {
                                ToastTone::Success
                            } else {
                                ToastTone::Info
                            },
                            tx,
                        );
                        if out.returned > 0
                            && let Some(b) = s.backend.clone()
                        {
                            let q = s.history_query.text.clone();
                            b.query_history(
                                q,
                                s.history_starred_only,
                                s.history_source_filter.clone(),
                            );
                        }
                    }
                    Err(err) => {
                        let msg = format!("Could not bring back dictations: {err}");
                        s.rem_deep.transfer_message = Some(msg.clone());
                        s.toast(msg, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    pub fn recover_host_records(self: &Arc<Self>, owner_id: String, device_id: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.recover_host_records(&owner_id, &device_id)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.rem_deep.recover_modal.busy = false;
                match res {
                    Ok(folders) => {
                        s.rem_deep.host_folders = Some(folders);
                        s.rem_deep.recover_modal.open = false;
                        s.rem_deep.recover_modal.error = None;
                        s.rem_deep.recover_modal.owner_id = None;
                        s.rem_deep.recover_modal.device_id = None;
                        s.rem_deep.recover_modal.notice = Some(
                            "Access granted. Refresh history on the paired computer to see these records."
                                .into(),
                        );
                        s.toast("Recovered stored host records", ToastTone::Success, tx);
                    }
                    Err(err) => {
                        s.rem_deep.recover_modal.error = Some(err.clone());
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    pub fn get_host_folders(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.host_folders(),
            |s, _, folders| {
                s.rem_deep.host_folders_loading = false;
                s.rem_deep.host_folders = Some(folders);
            },
        );
    }

    pub fn set_host_folder(self: &Arc<Self>, change: HostFolderChange) {
        self.run_blocking(
            move |ctrl| {
                let folders = ctrl.set_host_folder(change).map_err(|e| e.to_string())?;
                let storage = ctrl.host_storage();
                Ok::<_, String>((folders, storage))
            },
            |s, tx, res| match res {
                Ok((folders, storage)) => {
                    let moved = folders.moved;
                    s.rem_deep.host_folders = Some(folders);
                    s.rem_deep.host_storage = Some(storage);
                    s.rem_deep.folder_editor = None;
                    let msg = if moved > 0 {
                        format!(
                            "Host folder updated. Moved {moved} record{}.",
                            if moved == 1 { "" } else { "s" }
                        )
                    } else {
                        "Host folder updated.".into()
                    };
                    s.toast(msg, ToastTone::Success, tx);
                }
                Err(err) => {
                    if let Some(ed) = &mut s.rem_deep.folder_editor {
                        ed.busy = false;
                        ed.error = Some(err.clone());
                    }
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn get_host_storage(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.host_storage(),
            |s, _, items| {
                s.rem_deep.host_storage_loading = false;
                s.rem_deep.host_storage_error = None;
                s.rem_deep.host_storage = Some(items);
            },
        );
    }

    pub fn delete_host_storage(self: &Arc<Self>, device_id: String) {
        self.run_blocking(
            move |ctrl| {
                let storage = ctrl
                    .delete_host_storage(&device_id)
                    .map_err(|e| e.to_string())?;
                let folders = ctrl.host_folders();
                Ok::<_, String>((storage, folders))
            },
            |s, tx, res| {
                s.rem_deep.delete_storage_confirm = None;
                match res {
                    Ok((storage, folders)) => {
                        s.rem_deep.host_storage = Some(storage);
                        s.rem_deep.host_folders = Some(folders);
                        s.rem_deep.push_host_event(
                            HostActivityTone::Muted,
                            "Deleted stored client records",
                        );
                        s.toast("Deleted stored records", ToastTone::Info, tx);
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn get_host_stats(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.get_host_stats().map_err(|e| e.to_string()),
            |s, _, res| {
                s.rem_deep.host_stats_loading = false;
                s.set_deep.stats_loading = false;
                match res {
                    Ok(stats) => {
                        s.set_deep.host_stats = Some(stats.summary.clone());
                        s.set_deep.stats_error = None;
                        s.rem_deep.host_stats = Some(stats);
                    }
                    Err(err) => {
                        s.set_deep.stats_error = Some(err);
                    }
                }
            },
        );
    }

    pub fn get_paired_host_stats(self: &Arc<Self>) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                ctrl.get_paired_host_stats()
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.rem_deep.paired_host_stats_loading = false;
                s.set_deep.stats_loading = false;
                match res {
                    Ok(summary) => {
                        s.rem_deep.paired_host_stats_error = None;
                        s.set_deep.stats_error = None;
                        s.set_deep.paired_host_stats = Some(summary.clone());
                        s.rem_deep.paired_host_stats = Some(summary);
                    }
                    Err(err) => {
                        s.rem_deep.paired_host_stats_error = Some(err.clone());
                        s.set_deep.stats_error = Some(err.clone());
                        s.toast(err, ToastTone::Warning, tx);
                    }
                }
            },
        );
    }

    pub fn reset_host_stats(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.reset_host_stats().map_err(|e| e.to_string()),
            |s, tx, res| {
                s.rem_deep.reset_host_stats_confirm = false;
                s.set_deep.stats_confirm_reset = false;
                match res {
                    Ok(stats) => {
                        s.set_deep.host_stats = Some(stats.summary.clone());
                        s.rem_deep.host_stats = Some(stats);
                        s.rem_deep
                            .push_host_event(HostActivityTone::Muted, "Reset host statistics");
                        s.toast("Host statistics reset", ToastTone::Info, tx);
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    // -------------------------------------------------------------------------
    // 5. Supporting Off-UI-Thread Helpers
    // -------------------------------------------------------------------------

    pub fn scan_remote_hosts_sweep(self: &Arc<Self>, sweep: bool) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move { ctrl.scan_remote_hosts(sweep).await },
            move |s, tx, hosts| {
                s.remote_extra.scanning_hosts = false;
                let count = hosts.len();
                s.remote_extra.nearby_hosts = hosts;
                s.rem_deep.scan_message = Some(if count == 0 {
                    if sweep {
                        "No RustyWhisper hosts found across subnet sweep or Tailscale.".into()
                    } else {
                        "No nearby RustyWhisper hosts answered. Try Check Every Address or enter an IP."
                            .into()
                    }
                } else {
                    format!(
                        "Found {count} RustyWhisper computer{}.",
                        if count == 1 { "" } else { "s" }
                    )
                });
                s.toast(
                    format!("Found {count} nearby RustyWhisper host(s)"),
                    ToastTone::Info,
                    tx,
                );
            },
        );
    }

    pub fn load_remote_host_prefs(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| prefs_from_core(&ctrl.core_settings_snapshot().remote),
            |s, _, prefs| {
                s.rem_deep.host_prefs = prefs;
                s.rem_deep.sync_host_prefs_inputs();
            },
        );
    }

    pub fn patch_remote_host_prefs(self: &Arc<Self>, patch: RemoteHostPrefsPatch) {
        self.run_blocking(
            move |ctrl| {
                ctrl.commit_core_settings(|cur| {
                    let mut next = cur.clone();
                    let r = &mut next.remote;
                    if let Some(v) = patch.model_management {
                        r.remote_host_model_management = v;
                    }
                    if let Some(v) = patch.text_cleanup {
                        r.remote_host_text_cleanup = v;
                    }
                    if let Some(v) = patch.fast_judgments {
                        r.remote_host_fast_judgments = v;
                    }
                    if let Some(v) = patch.walkthrough_writeup {
                        r.remote_host_walkthrough_writeup = v;
                    }
                    if let Some(v) = patch.meeting_ai {
                        r.remote_host_meeting_ai = v;
                    }
                    if let Some(v) = patch.agent_ask {
                        r.remote_host_agent_ask = v;
                    }
                    if let Some(v) = patch.keep_records {
                        r.remote_host_keep_records = v;
                    }
                    if let Some(v) = patch.tailscale_trust {
                        r.remote_host_tailscale_trust = v;
                    }
                    if let Some(v) = patch.hide_stats_names {
                        r.remote_host_hide_stats_names = v;
                    }
                    if let Some(v) = patch.host_port {
                        r.remote_host_port = v;
                    }
                    if let Some(v) = patch.max_storage_gb {
                        r.remote_host_max_storage_gb = v;
                    }
                    if let Some(v) = patch.max_client_storage_gb {
                        r.remote_host_max_client_storage_gb = v;
                    }
                    Ok(next)
                })
                .map(|()| prefs_from_core(&ctrl.core_settings_snapshot().remote))
                .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(prefs) => {
                    s.rem_deep.host_prefs = prefs;
                    s.rem_deep.sync_host_prefs_inputs();
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn load_transfer_candidates(self: &Arc<Self>, kind: String, offset: usize) {
        const PAGE_SIZE: usize = 25;
        self.run_blocking(
            move |ctrl| -> Result<Vec<TransferCandidateRow>, String> {
                match kind.as_str() {
                    "walkthrough" => {
                        let guides = ctrl.list_walkthroughs();
                        Ok(guides
                            .into_iter()
                            .filter(|g| g.status == "ready")
                            .skip(offset)
                            .take(PAGE_SIZE + 1)
                            .map(|g| TransferCandidateRow {
                                id: g.id,
                                title: g.title,
                                detail: format!(
                                    "{} screenshot{}",
                                    g.shot_count,
                                    if g.shot_count == 1 { "" } else { "s" }
                                ),
                                date: g.created_at,
                            })
                            .collect())
                    }
                    "meeting" => {
                        let meetings = ctrl.meeting_cards(true, 500).map_err(|e| e.to_string())?;
                        Ok(meetings
                            .into_iter()
                            .filter(|m| m.origin_device_name.is_none() && m.status == "completed")
                            .skip(offset)
                            .take(PAGE_SIZE + 1)
                            .map(|m| TransferCandidateRow {
                                id: m.id,
                                title: m.title,
                                detail: format!("{} words", m.word_count),
                                date: m.started_at,
                            })
                            .collect())
                    }
                    _ => {
                        let entries = ctrl
                            .query_history(UiHistoryQuery {
                                local_only: true,
                                limit: Some(PAGE_SIZE + 1),
                                offset: Some(offset),
                                ..Default::default()
                            })
                            .map_err(|e| e.to_string())?;
                        Ok(entries
                            .into_iter()
                            .map(|e| TransferCandidateRow {
                                id: e.id,
                                title: e.title,
                                detail: format!("{} words", e.word_count),
                                date: e.created_at,
                            })
                            .collect())
                    }
                }
            },
            |s, tx, res| match res {
                Ok(rows) => {
                    s.rem_deep.transfer_candidates = Some(rows);
                }
                Err(err) => {
                    s.rem_deep.transfer_candidates = Some(Vec::new());
                    s.rem_deep.transfer_message = Some(format!("Could not load records: {err}"));
                    s.toast(err, ToastTone::Warning, tx);
                }
            },
        );
    }

    pub fn pick_host_folder(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.pick_folder().map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(Some(path)) => {
                    s.rem_deep.folder_path_input = rune::TextEdit::new(&path);
                    if let Some(ed) = &mut s.rem_deep.folder_editor {
                        ed.error = None;
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    if let Some(ed) = &mut s.rem_deep.folder_editor {
                        ed.error = Some(err.clone());
                    }
                    s.toast(err, ToastTone::Warning, tx);
                }
            },
        );
    }

    pub fn refresh_host_telemetry(self: &Arc<Self>, include_storage: bool) {
        self.run_blocking(
            move |ctrl| ctrl.get_host_telemetry(include_storage),
            |s, _, telemetry| {
                s.rem_deep.host_telemetry = Some(telemetry);
            },
        );
    }

    pub fn clean_host_temporary_files(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| -> Result<ow_remote::records::RecordKindSummary, String> {
                if ctrl.client_only() {
                    return Err("Host cleanup is unavailable on Client Edition.".into());
                }
                let store = Arc::clone(ctrl.remote_host_record_store());
                store.clean_temporary().map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.rem_deep.host_clean_temp_busy = false;
                match res {
                    Ok(summary) => {
                        s.toast(
                            format!(
                                "Cleaned {} temporary host record(s) ({})",
                                summary.count,
                                crate::state_remote::format_bytes(summary.bytes)
                            ),
                            ToastTone::Success,
                            tx,
                        );
                        if let Some(b) = s.backend.clone() {
                            b.get_host_storage();
                            b.refresh_host_telemetry(true);
                        }
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn refresh_host_dashboard_bundle(self: &Arc<Self>) {
        self.refresh_remote_status_async();
        self.get_host_stats();
        self.get_host_storage();
        self.get_host_folders();
        self.refresh_host_telemetry(false);
        self.get_remote_invite();
        self.take_startup_invite();
        self.get_remote_tailnet_status();
        self.load_remote_host_prefs();
    }

    pub fn refresh_remote_settings_bundle(self: &Arc<Self>, paired: bool) {
        self.refresh_remote_status_async();
        self.get_remote_invite();
        self.take_startup_invite();
        self.get_remote_tailnet_status();
        self.get_host_folders();
        self.get_host_storage();
        self.load_remote_host_prefs();
        if paired {
            self.get_remote_jobs();
            self.remote_engine_request(ControlRequest::Inspect);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_invite_inbox_queues_and_takes_once() {
        let link = InviteLink::new(
            "192.168.1.42",
            47821,
            &"ab".repeat(32),
            "654321",
            "Studio Host",
            &[],
        )
        .expect("valid invite");
        assert!(push_startup_invite(link.clone()));
        assert!(!push_startup_invite(link.clone()));
        let popped = startup_invite_inbox().take().expect("queued invite");
        assert_eq!(popped.link(), link.link());
    }
}
